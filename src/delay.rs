// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! テンポ同期のステレオDelay。音価・テンポ変更は50 msのクロスフェード。

use crate::filter::{MIN_SAMPLE_RATE, valid_sample_rate};

/// ホストが有効なテンポを通知するまでのBPM。
pub const DEFAULT_TEMPO: f64 = 120.0;

pub const DIVISIONS: [f64; 14] = [
    0.125,
    1.0 / 6.0,
    0.25,
    1.0 / 3.0,
    0.375,
    0.5,
    2.0 / 3.0,
    0.75,
    1.0,
    4.0 / 3.0,
    1.5,
    2.0,
    3.0,
    4.0,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StereoMode {
    Stereo,
    Cross,
    PingPongLeft,
    PingPongRight,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DelayParameters {
    /// 四分音符を1とするDIVISIONSの選択番号。
    pub division: usize,
    /// 再帰入力倍率。0〜1。
    pub feedback: f64,
    /// Wet混合率。0〜1。
    pub mix: f64,
    /// Wet入力の配置と帰還先。Dryの左右配置は変えない。
    pub stereo: StereoMode,
}

#[derive(Clone)]
pub struct DelayState {
    /// 8秒分以上を確保した2の冪長リング。setup時だけ再確保する。
    buffer: Vec<[f64; 2]>,
    /// 次の書込位置。
    write: usize,
    /// 有効な過去フレーム数。resetはバッファを走査せず、この値を0にする。
    valid: usize,
    /// 入力レート。時間とサンプル数の換算に使用。
    sample_rate: f64,
    /// 最後に受信した有効BPM。取得前の既定は120。
    tempo: f64,
    /// 音価・帰還倍率・Wet混合率・ステレオ方式。
    parameters: DelayParameters,
    /// クロスフェード元・先と、後続変更の最新目標（サンプル単位）。
    from: f64,
    to: f64,
    requested: f64,
    /// 0なら定常。1..=fade_lengthならクロスフェード中。
    fade: usize,
    /// 50 msに対応するサンプル数。
    fade_length: usize,
}

#[derive(Clone)]
pub struct Delay {
    /// このコンポーネントの履歴と設定。
    state: DelayState,
}

impl Delay {
    pub fn new(parameters: DelayParameters) -> Self {
        Self {
            state: DelayState {
                buffer: Vec::new(),
                write: 0,
                valid: 0,
                sample_rate: MIN_SAMPLE_RATE,
                tempo: DEFAULT_TEMPO,
                parameters,
                from: 11025.0,
                to: 11025.0,
                requested: 11025.0,
                fade: 0,
                fade_length: 2205,
            },
        }
    }

    pub fn prepared_for(&self, sample_rate: f64) -> bool {
        !self.state.buffer.is_empty() && self.state.sample_rate == sample_rate
    }

    /// 音声処理開始前だけ呼ぶ。1スロットのリングの資源上限は64 MiB。
    pub fn prepare(&mut self, sample_rate: f64) -> bool {
        let required = (sample_rate * 8.0).ceil() + 2.0;
        if !valid_sample_rate(sample_rate) || required > (1 << 22) as f64 {
            return false;
        }
        let size = (required as usize).next_power_of_two();
        if size != self.state.buffer.len() {
            let mut buffer = Vec::new();
            if buffer.try_reserve_exact(size).is_err() {
                return false;
            }
            buffer.resize(size, [0.0; 2]);
            self.state.buffer = buffer;
        }
        self.state.sample_rate = sample_rate;
        self.state.fade_length = (sample_rate * 0.05).round() as usize;
        self.reset();
        true
    }

    pub fn set_parameters(&mut self, parameters: DelayParameters) {
        if self.state.parameters == parameters {
            return;
        }
        let time_changed = self.state.parameters.division != parameters.division;
        self.state.parameters = parameters;
        if time_changed {
            self.update_time();
        }
    }

    pub fn set_feedback(&mut self, feedback: f64) {
        self.state.parameters.feedback = feedback;
    }

    /// 有効フラグを確認したホストBPMを受け取る。欠測・不正値は保持する。
    pub fn set_tempo(&mut self, tempo: f64) {
        if tempo.is_finite() && tempo > 0.0 && tempo != self.state.tempo {
            self.state.tempo = tempo;
            self.update_time();
        }
    }

    pub fn reset(&mut self) {
        self.state.write = 0;
        self.state.valid = 0;
        self.state.fade = 0;
        self.update_time();
    }

    fn update_time(&mut self) {
        let seconds = 60.0 * DIVISIONS[self.state.parameters.division] / self.state.tempo;
        self.state.requested =
            (seconds * self.state.sample_rate).clamp(1.0, 8.0 * self.state.sample_rate);
        if self.state.valid == 0 {
            self.state.from = self.state.requested;
            self.state.to = self.state.requested;
            self.state.fade = 0;
        } else if self.state.fade == 0 && self.state.requested != self.state.to {
            self.state.from = self.state.to;
            self.state.to = self.state.requested;
            self.state.fade = 1;
        }
    }

    fn read_sample(&self, delay: f64) -> [f64; 2] {
        // prepareで履歴を2^22 frames以下に制限済み。u64相当のusizeとの変換を避ける。
        let whole = delay as u32;
        let frac = delay - f64::from(whole);
        let whole = whole as usize;
        let mask = self.state.buffer.len() - 1;
        let index = self.state.write.wrapping_sub(whole) & mask;
        let a = if whole <= self.state.valid {
            self.state.buffer[index]
        } else {
            [0.0; 2]
        };
        let b = if whole < self.state.valid {
            self.state.buffer[index.wrapping_sub(1) & mask]
        } else {
            [0.0; 2]
        };
        std::array::from_fn(|ch| a[ch] + frac * (b[ch] - a[ch]))
    }

    pub fn process_sample(&mut self, input: [f64; 2]) -> [f64; 2] {
        debug_assert!(!self.state.buffer.is_empty(), "prepare before processing");
        let mut wet = self.read_sample(self.state.to);
        if self.state.fade != 0 {
            let old = self.read_sample(self.state.from);
            let weight = (self.state.fade - 1) as f64 / (self.state.fade_length - 1) as f64;
            wet = std::array::from_fn(|ch| old[ch] + weight * (wet[ch] - old[ch]));
            self.state.fade += 1;
            if self.state.fade > self.state.fade_length {
                self.state.fade = 0;
                self.update_time();
            }
        }
        let p = self.state.parameters;
        let (source, returned) = match p.stereo {
            StereoMode::Stereo => (input, wet),
            StereoMode::Cross => (input, [wet[1], wet[0]]),
            StereoMode::PingPongLeft => ([(input[0] + input[1]) * 0.5, 0.0], [wet[1], wet[0]]),
            StereoMode::PingPongRight => ([0.0, (input[0] + input[1]) * 0.5], [wet[1], wet[0]]),
        };
        self.state.buffer[self.state.write] =
            std::array::from_fn(|ch| source[ch] + p.feedback * returned[ch]);
        self.state.write = (self.state.write + 1) & (self.state.buffer.len() - 1);
        self.state.valid = (self.state.valid + 1).min(self.state.buffer.len() - 1);
        std::array::from_fn(|ch| input[ch] + p.mix * (wet[ch] - input[ch]))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn make(rate: f64, division: usize, feedback: f64, mix: f64, tempo: f64) -> Delay {
        let mut delay = Delay::new(DelayParameters {
            division,
            feedback,
            mix,
            stereo: StereoMode::Stereo,
        });
        assert!(delay.prepare(rate));
        delay.set_tempo(tempo);
        delay
    }

    #[test]
    fn divisions_tempo_and_fractional_stereo_impulses() {
        for rate in [44100.0, 48000.0, 96000.0] {
            for (division, beats) in DIVISIONS.into_iter().enumerate() {
                let mut delay = make(rate, division, 0.0, 1.0, 137.0);
                let samples = 60.0 * beats * rate / 137.0;
                let whole = samples.floor() as usize;
                let fraction = samples.fract();
                for n in 0..=whole + 2 {
                    let input = if n == 0 { [1.0, -0.25] } else { [0.0; 2] };
                    let weight = if n == whole {
                        1.0 - fraction
                    } else if n == whole + 1 {
                        fraction
                    } else {
                        0.0
                    };
                    let actual = delay.process_sample(input);
                    assert!((actual[0] - weight).abs() < 1e-10);
                    assert!((actual[1] + 0.25 * weight).abs() < 1e-10);
                }
            }
        }
    }

    #[test]
    fn feedback_update_preserves_time_fades_and_reset_history() {
        for rate in [44100.0, 48000.0, 96000.0] {
            let mut full = make(rate, 0, 0.5, 0.5, 120.0);
            let mut direct = full.clone();
            for n in 0..24000 {
                if n % 193 == 0 {
                    let feedback = (n % 101) as f64 * 0.01;
                    full.set_parameters(DelayParameters {
                        feedback,
                        ..full.state.parameters
                    });
                    direct.set_feedback(feedback);
                }
                if n == 8000 {
                    full.set_tempo(137.0);
                    direct.set_tempo(137.0);
                }
                if n == 16000 {
                    full.reset();
                    direct.reset();
                }
                let input = [(n as f64 * 0.13).sin(), (n as f64 * 0.37).cos()];
                assert_eq!(full.process_sample(input), direct.process_sample(input));
            }
        }
    }

    #[test]
    fn full_feedback_repeats_without_decay_and_mix_leaves_dry_untouched() {
        let mut delay = make(48000.0, 0, 1.0, 1.0, 120.0); // 3000 samples
        for n in 0..=530000 {
            let input = if n == 0 { [0.75, -0.25] } else { [0.0; 2] };
            let expected = if n > 0 && n % 3000 == 0 {
                [0.75, -0.25]
            } else {
                [0.0; 2]
            };
            assert_eq!(delay.process_sample(input), expected);
        }
        delay.set_parameters(DelayParameters {
            mix: 0.0,
            ..delay.state.parameters
        });
        for n in 0..6000 {
            let input = [(n as f64 * 0.1).sin(), (n as f64 * 0.13).cos()];
            assert_eq!(delay.process_sample(input), input);
        }
        delay.reset();
        delay.set_parameters(DelayParameters {
            mix: 1.0,
            ..delay.state.parameters
        });
        for _ in 0..6000 {
            assert_eq!(delay.process_sample([0.0; 2]), [0.0; 2]);
        }
    }

    #[test]
    fn stereo_routes_echoes_and_keeps_dry_stereo() {
        for mode in [
            StereoMode::Stereo,
            StereoMode::Cross,
            StereoMode::PingPongLeft,
            StereoMode::PingPongRight,
        ] {
            for feedback in [0.0_f64, 0.5, 1.0] {
                for mix in [0.0, 0.25, 1.0] {
                    let mut delay = make(48000.0, 0, feedback, mix, 120.0);
                    delay.set_parameters(DelayParameters {
                        stereo: mode,
                        ..delay.state.parameters
                    });
                    for n in 0..=18000 {
                        let input = if n == 0 { [0.75, -0.25] } else { [0.0; 2] };
                        let mut wet = [0.0; 2];
                        if n > 0 && n % 3000 == 0 {
                            let repeat = n / 3000;
                            wet = match mode {
                                StereoMode::Stereo => [0.75, -0.25],
                                StereoMode::Cross if repeat % 2 == 0 => [-0.25, 0.75],
                                StereoMode::Cross => [0.75, -0.25],
                                StereoMode::PingPongLeft if repeat % 2 == 1 => [0.25, 0.0],
                                StereoMode::PingPongRight if repeat % 2 == 0 => [0.25, 0.0],
                                _ => [0.0, 0.25],
                            }
                            .map(|x| x * feedback.powi(repeat - 1));
                        }
                        let expected =
                            std::array::from_fn(|ch| input[ch] * (1.0 - mix) + wet[ch] * mix);
                        assert_eq!(
                            delay.process_sample(input),
                            expected,
                            "{mode:?}, {feedback}, {mix}, {n}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn stereo_change_preserves_pending_echo_and_changes_feedback_route() {
        let mut delay = make(48000.0, 0, 1.0, 1.0, 120.0);
        for n in 0..=9000 {
            if n == 1500 {
                delay.set_parameters(DelayParameters {
                    stereo: StereoMode::PingPongRight,
                    ..delay.state.parameters
                });
            }
            let expected = match n {
                3000 | 9000 => [0.75, -0.25],
                6000 => [-0.25, 0.75],
                _ => [0.0; 2],
            };
            assert_eq!(
                delay.process_sample(if n == 0 { [0.75, -0.25] } else { [0.0; 2] }),
                expected
            );
        }
    }

    #[test]
    fn invalid_tempo_holds_and_valid_tempo_clamps_to_buffer_bounds() {
        let mut delay = make(48000.0, 0, 0.0, 1.0, 120.0);
        delay.set_tempo(150.0);
        for invalid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            delay.set_tempo(invalid);
            assert_eq!(delay.state.to, 2400.0);
        }
        delay.set_tempo(f64::MIN_POSITIVE);
        assert_eq!(delay.state.to, 384000.0);
        delay.set_tempo(f64::MAX);
        assert_eq!(delay.state.to, 1.0);
        assert!(!delay.prepare(1e10));
        assert_eq!(delay.state.sample_rate, 48000.0);
        assert!(!delay.prepare(44099.0));
    }

    #[test]
    fn tempo_changes_crossfade_for_fifty_ms_and_finish_at_latest_request() {
        let mut delay = make(48000.0, 0, 0.0, 1.0, 120.0);
        for n in 0..8000 {
            delay.process_sample([n as f64; 2]);
        }
        delay.set_tempo(150.0); // old=3000, new=2400
        for n in 0..2400 {
            if n == 100 {
                delay.set_tempo(100.0);
            } // queue latest=3600
            let old = (8000 + n - 3000) as f64;
            let new = (8000 + n - 2400) as f64;
            let expected = old + (new - old) * n as f64 / 2399.0;
            assert!((delay.process_sample([(8000 + n) as f64; 2])[0] - expected).abs() < 1e-10);
        }
        for n in 0..2400 {
            delay.process_sample([(10400 + n) as f64; 2]);
        }
        assert_eq!(delay.state.fade, 0);
        assert_eq!(delay.state.to, 3600.0);
        assert_eq!(delay.process_sample([12800.0; 2]), [9200.0; 2]);
    }
}
