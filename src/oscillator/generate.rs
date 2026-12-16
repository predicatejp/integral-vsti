// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 初回の音源作成時に波形と位相変調用の原始関数を固定長の共有領域へ生成する。

use super::Waveform;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::sync::Once;

#[path = "spectrum.rs"]
mod spectrum;

pub(super) const BANDS: usize = 27;
pub(super) const MIN_PERIOD: usize = 4096;

/// 各帯域の最高倍音と1周期の区間数。通常波形と位相変調で同じ値を使う。
pub(super) const fn band(i: usize) -> (usize, usize) {
    // floor(2^(k/2)), k=0..28 の重複する 1, 2 を除く。
    let harmonic = if i == 0 {
        1
    } else {
        (1usize << (i + 2)).isqrt()
    };
    let length = if 8 * harmonic < MIN_PERIOD {
        MIN_PERIOD
    } else {
        8 * harmonic
    };
    (harmonic, length)
}

// 読出し側が定める最後の帯域の終端までを確保する。
const RAW_BYTES: usize = super::wavetable::BYTES;
const PM_ELEMENTS: usize = super::adaa::ELEMENTS;

// 先頭の通常波形を32バイト境界に置き、各セルがキャッシュラインをまたがないようにする。
#[repr(C, align(32))]
pub(super) struct Data {
    pub samples: [u8; RAW_BYTES],
    pub sine: [f64; 1025],
    pub detune: [f64; 201],
    pub primitive: [f64; PM_ELEMENTS],
}

// ゼロ初期化領域を使い、スタックへのコピーを避ける。モジュールの解放時に破棄される。
static mut DATA: Data = Data {
    sine: [0.; 1025],
    detune: [0.; 201],
    samples: [0; RAW_BYTES],
    primitive: [0.; PM_ELEMENTS],
};

/// 生成完了後にだけ取得できる。サイズはゼロで、表の参照に同期処理を必要としない。
#[derive(Clone, Copy)]
pub(crate) struct Tables(());

impl Tables {
    pub fn shared() -> Self {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let data = &raw mut DATA;
            // SAFETY: DATA を書き換えるのはこの一度だけ。完了までは Tables を取得できない。
            unsafe { (*data).generate() };
        });
        Self(())
    }

    #[inline]
    pub(super) fn data(self) -> &'static Data {
        let data = &raw const DATA;
        // SAFETY: Tables の構築には上の Once の完了が必要で、以降 DATA は読み取り専用。
        unsafe { &*data }
    }
}

impl Data {
    fn generate(&mut self) {
        self.sine = std::array::from_fn(|i| (FRAC_PI_2 * i as f64 / 1024.).sin());
        self.detune = std::array::from_fn(|i| 2.0_f64.powf((i as f64 - 100.) / 1200.));
        integrate(
            &coefficients(Waveform::Sine, 0),
            &mut self.primitive[super::adaa::range(Waveform::Sine, 0)],
        );
        for wave in [Waveform::Sawtooth, Waveform::Square, Waveform::Triangle] {
            for i in 0..BANDS {
                let cubic = coefficients(wave, i);
                let samples = super::wavetable::range(wave, i);
                let (cells, remainder) = self.samples[samples].as_chunks_mut::<32>();
                debug_assert!(remainder.is_empty());
                for (cell, &c) in cells.iter_mut().zip(&cubic) {
                    cell.copy_from_slice(c.map(f64::to_le_bytes).as_flattened());
                }
                integrate(&cubic, &mut self.primitive[super::adaa::range(wave, i)]);
            }
        }
    }
}

// 通常波形とADAAで同じ4点Lagrange補間を使う。正弦波以外は従来の丸めを維持する。
fn coefficients(wave: Waveform, i: usize) -> Vec<[f64; 4]> {
    let (h, n) = band(i);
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
fn integrate(cubic: &[[f64; 4]], output: &mut [f64]) {
    let (output, remainder) = output.as_chunks_mut::<6>();
    debug_assert!(remainder.is_empty());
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
    if n == MIN_PERIOD {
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
