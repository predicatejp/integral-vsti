// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 初回の発振器作成時に全帯域の通常波形と位相変調用の原始関数を生成する。

use super::Waveform;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::sync::LazyLock;

#[path = "spectrum.rs"]
mod spectrum;

pub(super) const BANDS: usize = 27;

// floor(2^(k/2)), k=0..28 の重複する 1, 2 を除く。
const fn harmonic(i: usize) -> usize {
    if i == 0 {
        1
    } else {
        (1usize << (i + 2)).isqrt()
    }
}

const fn length(h: usize) -> usize {
    if h <= 512 { 4096 } else { 8 * h }
}

const fn primitive_cells(n: usize) -> usize {
    if n == 4096 { n + 1 } else { n / 2 + 1 }
}

// 端点セルも含める。鋸波は半周期、矩形波と三角波は各1/4周期を保存する。
const CELLS: (usize, usize) = {
    let mut raw = 0;
    let mut pm = primitive_cells(4096); // 正弦波
    let mut i = 0;
    while i < BANDS {
        let n = length(harmonic(i));
        raw += n + 3;
        pm += 3 * primitive_cells(n);
        i += 1;
    }
    (raw, pm)
};

#[derive(Clone, Copy)]
#[repr(align(32))]
pub(super) struct Cell(pub [f64; 4]);

// 帯域を選択する際に、各帯域の係数の参照と周期長を1キャッシュラインで読む。
#[repr(align(64))]
pub(super) struct Table {
    pub length: f64,
    pub harmonic: f64,
    pub scale: f64,
    pub samples: &'static [Cell],
    pub primitive: &'static [[f64; 6]],
}

pub(crate) struct Tables {
    pub sine: [f64; 1025],
    pub detune: [f64; 201],
    sine_pm: [Table; 1],
    saw: [Table; BANDS],
    square: [Table; BANDS],
    triangle: [Table; BANDS],
}

impl Tables {
    pub(super) fn bands(&self, wave: Waveform) -> &[Table] {
        match wave {
            Waveform::Sine => &self.sine_pm,
            Waveform::Sawtooth => &self.saw,
            Waveform::Square => &self.square,
            Waveform::Triangle => &self.triangle,
            Waveform::Noise => unreachable!("Noiseは波形テーブルを使用しない"),
        }
    }
}

pub(super) static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    // ゼロ初期化領域を使い、巨大な配列のスタックへのコピーを避ける。
    // ヒープに常駐させず、共有ライブラリのアンロードと同時に解放する。
    static mut RAW: [Cell; CELLS.0] = [Cell([0.; 4]); CELLS.0];
    static mut PM: [[f64; 6]; CELLS.1] = [[0.; 6]; CELLS.1];
    let (raw, pm) = (&raw mut RAW, &raw mut PM);
    // SAFETY: 両配列を参照するのはこのLazyLockの一度限りの初期化中だけ。
    // split_off_mutで互いに素な領域へ分割し、公開後は不変参照だけを保持する。
    let (mut raw, mut pm): (&mut [_], &mut [_]) = unsafe { (&mut *raw, &mut *pm) };

    let mut make = |wave, h| {
        let n = length(h);
        let keep = match wave {
            Waveform::Sine => 0,
            Waveform::Sawtooth => n / 2 + 1,
            _ => n / 4 + 1,
        };
        let samples = raw.split_off_mut(..keep).unwrap();
        let primitive = pm.split_off_mut(..primitive_cells(n)).unwrap();
        let cubic = coefficients(wave, h, n);
        for (cell, &c) in samples.iter_mut().zip(&cubic) {
            cell.0 = c;
        }
        integrate(&cubic, primitive);
        Table {
            length: n as f64,
            harmonic: h as f64,
            scale: (2 * n * n) as f64,
            samples,
            primitive,
        }
    };
    Tables {
        sine: std::array::from_fn(|i| (FRAC_PI_2 * i as f64 / 1024.).sin()),
        detune: std::array::from_fn(|i| 2.0_f64.powf((i as f64 - 100.) / 1200.)),
        sine_pm: [make(Waveform::Sine, 1)],
        saw: std::array::from_fn(|i| make(Waveform::Sawtooth, harmonic(i))),
        square: std::array::from_fn(|i| make(Waveform::Square, harmonic(i))),
        triangle: std::array::from_fn(|i| make(Waveform::Triangle, harmonic(i))),
    }
});

// 通常波形とADAAで同じ4点Lagrange補間を使う。正弦波以外は従来の丸めを維持する。
fn coefficients(wave: Waveform, h: usize, n: usize) -> Vec<[f64; 4]> {
    let round = |x: f64| {
        if wave == Waveform::Sine {
            x
        } else {
            x as f32 as f64
        }
    };
    let mut values = if wave == Waveform::Sine {
        (0..n).map(|i| (TAU * i as f64 / n as f64).sin()).collect()
    } else {
        spectrum::samples(wave, h, n)
    };
    // 各区間の前後を含め、最後の標本から順に n 個の4点窓を作る。
    values.rotate_right(1);
    values.extend_from_within(..3);
    values
        .windows(4)
        .map(|v| {
            let [a, b, c, d] = [v[0], v[1], v[2], v[3]].map(round);
            [
                b,
                (-2. * a - 3. * b + 6. * c - d) / 6.,
                (a - 2. * b + c) / 2.,
                (-a + 3. * b - 3. * c + d) / 6.,
            ]
            .map(round)
        })
        .collect()
}

// 長い周期の累積誤差が近接位相の差商で増幅しないようKahan加算する。
#[derive(Default)]
struct Sum {
    value: f64,
    correction: f64,
}

impl Sum {
    fn add(&mut self, x: f64) {
        let delta = x - self.correction;
        let next = self.value + delta;
        self.correction = (next - self.value) - delta;
        self.value = next;
    }
}

// 1周期の平均を引いてから区間ごとに2回積分し、周期境界での連続性を保つ。
fn integrate(cubic: &[[f64; 4]], output: &mut [[f64; 6]]) {
    let n = cubic.len();
    let step = 1. / n as f64;
    let mut area = Sum::default();
    for &[a, b, c, d] in cubic {
        area.add(a + b / 2. + c / 3. + d / 4.);
    }
    let dc = area.value * step;

    let mut first = Sum::default();
    let mut mean = Sum::default();
    for (i, &[a, b, c, d]) in cubic.iter().enumerate() {
        let [a, b, c, d] = [(a - dc) * step, b * step / 2., c * step / 3., d * step / 4.];
        let terms = [0., first.value, a / 2., b / 3., c / 4., d / 5.];
        if let Some(cell) = output.get_mut(i) {
            *cell = terms;
        }
        mean.add(first.value + terms[2] + terms[3] + terms[4] + terms[5]);
        first.add(a + b + c + d);
    }
    let offset = mean.value * step;
    let mut second = Sum::default();
    let mut mean = Sum::default();
    for cell in output.iter_mut().take(n) {
        cell[0] = second.value;
        cell[1] -= offset;
        for x in &mut cell[1..] {
            *x *= step;
        }
        let [a, b, c, d, e, f] = *cell;
        second.add(b + c + d + e + f);
        mean.add(a + b / 2. + c / 3. + d / 4. + e / 5. + f / 6.);
    }
    if n == 4096 {
        for cell in &mut output[..n] {
            cell[0] -= mean.value * step;
        }
        output[n] = output[0];
    } else {
        // 半周期で折り返す表は F2(0) = F2(1/2) = 0 になるよう一次成分を除く。
        let slope = output[n / 2][0] * 2.;
        for (i, cell) in output.iter_mut().enumerate() {
            cell[0] -= i as f64 * step * slope;
            cell[1] -= step * slope;
        }
    }
}
