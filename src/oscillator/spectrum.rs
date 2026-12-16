// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 帯域ごとの正弦級数を初期化時に一周期分まとめて評価する。

use super::super::Waveform;
use std::f64::consts::{PI, TAU};

type Complex = [f64; 2];

fn unit(angle: f64) -> Complex {
    let (sin, cos) = angle.sin_cos();
    [cos, sin]
}

fn multiply([a, b]: Complex, [c, d]: Complex) -> Complex {
    [a * c - b * d, a * d + b * c]
}

// 各段の回転因子を連続配置する。偶数番は前段の値、奇数番だけ1ステップ回す。
fn roots(n: usize) -> Vec<Complex> {
    let mut roots = vec![[1.0, 0.0]; n];
    for level in 2..=n.trailing_zeros() {
        let width = 1 << level;
        let step = unit(TAU / width as f64);
        for i in width / 4..width / 2 {
            roots[2 * i] = roots[i];
            roots[2 * i + 1] = multiply(roots[i], step);
        }
    }
    roots
}

// 正の指数を使う、正規化なしの基数2 FFT。
fn fft(values: &mut [Complex], roots: &[Complex]) {
    let n = values.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            values.swap(i, j);
        }
    }
    for level in 1..=bits {
        let width = 1 << level;
        for block in values.chunks_exact_mut(width) {
            let (lo, hi) = block.split_at_mut(width / 2);
            for ((a, b), &root) in lo.iter_mut().zip(hi).zip(&roots[width / 2..width]) {
                let [x, y] = multiply(*b, root);
                *b = [a[0] - x, a[1] - y];
                *a = [a[0] + x, a[1] + y];
            }
        }
    }
}

pub(super) fn samples(wave: Waveform, harmonic: usize, length: usize) -> Vec<f64> {
    let amplitude = |k: usize| {
        let x = PI * k as f64;
        match wave {
            Waveform::Sawtooth => -2.0 / x,
            Waveform::Square if k % 2 == 1 => 4.0 / x,
            Waveform::Triangle if k % 2 == 1 => (if k % 4 == 1 { 8.0 } else { -8.0 }) / (x * x),
            _ => 0.0,
        }
    };
    let half = length / 2;
    // 奇数倍音だけの波形は四半周期、鋸波は半周期で残りを復元できる。
    let end = if wave == Waveform::Sawtooth {
        half
    } else {
        half / 2 + 1
    };
    let n = if length.is_power_of_two() {
        length
    } else {
        (end + harmonic).next_power_of_two()
    };
    let roots = roots(n);
    let mut values = vec![[0.0; 2]; n];
    let mut output = Vec::with_capacity(length + 3);
    output.resize(length, 0.);
    if length.is_power_of_two() {
        for (k, x) in values.iter_mut().enumerate().take(harmonic + 1).skip(1) {
            x[0] = amplitude(k);
        }
        fft(&mut values, &roots);
        for i in 1..end {
            output[i] = values[i][1];
        }
    } else {
        // Bluestein法の 2ki = k² + i² - (k-i)² により任意の周期長を畳み込みで扱う。
        // 必要な差 i-k は -harmonic..end。角度は整数で剰余を取ってから変換する。
        let chirp: Vec<_> = (0..end)
            .map(|i| unit(PI * (i * i % (2 * length)) as f64 / length as f64))
            .collect();
        let mut kernel = vec![[0.0; 2]; n];
        for (i, &[c, s]) in chirp.iter().enumerate() {
            kernel[i] = [c, -s];
        }
        for k in 1..=harmonic {
            values[k] = chirp[k].map(|x| amplitude(k) * x);
            kernel[n - k] = kernel[k];
        }
        fft(&mut values, &roots);
        fft(&mut kernel, &roots);
        // 共役を介して同じFFTで逆変換する。
        for (x, y) in values.iter_mut().zip(kernel) {
            let [re, im] = multiply(*x, y);
            *x = [re, -im];
        }
        fft(&mut values, &roots);
        for i in 1..end {
            let [re, im] = values[i];
            output[i] = multiply([re, -im], chirp[i])[1] / n as f64;
        }
    }
    for i in end..half {
        output[i] = output[half - i];
    }
    for i in 1..half {
        output[length - i] = -output[i];
    }
    output
}

#[cfg(test)]
mod tests {
    use super::super::super::reference;
    use super::*;

    #[test]
    #[cfg_attr(miri, ignore)]
    fn both_transform_lengths_match_fourier_series() {
        for wave in [Waveform::Sawtooth, Waveform::Square, Waveform::Triangle] {
            for h in [512, 724, 11585] {
                let n = h * 8;
                let values = samples(wave, h, n);
                assert_eq!(values.len(), n);
                assert_eq!(values[0], 0.0);
                assert_eq!(values[n / 2], 0.0);
                for i in [1, n / 7, n / 4, n / 2 - 1, n - 3] {
                    let expected =
                        reference::audio_sample(wave, i as f64 / n as f64, 0.4 / h as f64);
                    assert!((values[i] - expected).abs() < 1e-10, "{wave:?} {h} {i}");
                }
            }
        }
    }
}
