// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 単位に依存せず、0〜1の正規化値を操作する線形AHDSR。

const RESET: u8 = 1;
const TRIGGER: u8 = 2;
const RELEASE: u8 = 4;
const GATE: u8 = 8;

/// エンベロープの時間と正規化値をまとめたパラメーター。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnvelopeParameters {
    /// 開始値からピーク値へ移行する時間（0..=10000 ms）。
    pub attack_ms: f64,
    /// 最大値1を維持する時間（0..=10000 ms）。
    pub hold_ms: f64,
    /// 最大値1からsustainへ下がる時間（0..=10000 ms）。
    pub decay_ms: f64,
    /// 減衰後に維持する値（0..=1）。最大値に対する倍率。
    pub sustain: f64,
    /// 値が0へ下がる時間（0..=10000 ms）。
    pub release_ms: f64,
}

/// 音源で使用する初期設定。時間はms、sustainはピークに対する倍率。
pub const DEFAULT_ENVELOPE: EnvelopeParameters = EnvelopeParameters {
    attack_ms: 10.0,
    hold_ms: 0.0,
    decay_ms: 100.0,
    sustain: 0.7,
    release_ms: 100.0,
};

impl EnvelopeParameters {
    /// 範囲外、NaN、無限大を拒否する。
    pub fn is_valid(&self) -> bool {
        (0.0..=10000.0).contains(&self.attack_ms)
            & (0.0..=10000.0).contains(&self.hold_ms)
            & (0.0..=10000.0).contains(&self.decay_ms)
            & (0.0..=1.0).contains(&self.sustain)
            & (0.0..=10000.0).contains(&self.release_ms)
    }
}

/// ノートオンからelapsed_ms経過した時点の値（0..=1）を返す。
/// start_valueはノートオン時の値、peak_valueは新しいピーク値。
/// attackは開始値に関わらずattack_ms全体を使う。sustainはピークに対する倍率。
/// note_off_msもノートオンからの経過時間。Noneならsustainを維持する。
/// 指定されたノートオフ時刻より前は通常の立ち上がり・減衰を計算し、
/// その時刻以降はノートオフ時の値からrelease_msかけて0へ線形に下げる。
/// パラメーター不正、負の時刻、NaN、無限大では0を返す。
/// 内部状態を持たず、毎回渡されたパラメーターから計算する。
#[allow(dead_code)] // 時刻指定の単体入口。Envelope内部は検証済みの設定を再利用する。
pub fn value(
    parameters: &EnvelopeParameters,
    elapsed_ms: f64,
    note_off_ms: Option<f64>,
    start_value: f64,
    peak_value: f64,
) -> f64 {
    let off = note_off_ms.unwrap_or(0.0);
    if !((0.0..=1.0).contains(&start_value)
        & (0.0..=1.0).contains(&peak_value)
        & parameters.is_valid()
        & (0.0..=f64::MAX).contains(&elapsed_ms)
        & (0.0..=f64::MAX).contains(&off))
    {
        return 0.0;
    }
    value_validated(parameters, elapsed_ms, note_off_ms, start_value, peak_value)
}

/// 検証済みの設定を使い、各段階を0〜1の線形ランプの積で合成する。
fn value_validated(
    parameters: &EnvelopeParameters,
    elapsed_ms: f64,
    note_off_ms: Option<f64>,
    start: f64,
    peak: f64,
) -> f64 {
    let off = note_off_ms.unwrap_or(f64::INFINITY);
    let held = elapsed_ms.min(off);
    let attack = ramp(held, parameters.attack_ms);
    let decay = ramp(
        held - parameters.attack_ms - parameters.hold_ms,
        parameters.decay_ms,
    );
    let release = ramp(elapsed_ms - off, parameters.release_ms);
    (start * (1.0 - attack) + peak * attack)
        * ((1.0 - decay) + parameters.sustain * decay)
        * (1.0 - release)
}

/// 0ms段階は時刻0で即時完了する。0/0のNaNもmin(1)で1へ変換する。
#[allow(clippy::manual_clamp)] // clampはNaNを保持するため、0msの境界の意味が異なる。
fn ramp(time: f64, duration: f64) -> f64 {
    (time / duration.abs()).min(1.0).max(0.0)
}

/// 次の段境界まで適用する線形区間。HoldとSustainはConstantにまとめる。
#[derive(Clone, Copy, PartialEq)]
enum Segment {
    Constant,
    Attack,
    Decay,
    Release,
}

/// エンベロープの独立した時間・再トリガー履歴。データだけを保持する。
#[derive(Clone, Copy)]
struct EnvelopeState {
    /// 次サンプル時点の正規化値。再ノートオンの開始値に使う。
    current_value: f64,
    /// 現在の区間。線形区間の値は前回値へ加算せず、絶対時刻から求める。
    segment: Segment,
    /// Decayのピーク、またはRelease開始時の値。元式と同じ演算順で保持する。
    segment_value: f64,
    /// ノートオフ位置を現在のレートで換算したms。設定変更時に再計算する。
    release_start_ms: f64,
    /// 次の段境界までのサンプル数。設定変更時の0は次回生成での再計算を表す。
    remaining: u64,
    /// 検証・値計算に使用した設定、レート、ピーク。変更時だけ再検証する。
    input: Option<(EnvelopeParameters, f64, f64)>,
    /// 直近のノートオン時の値。attack中は固定する。
    start_value: f64,
    /// 直近のノートオンから次サンプルまでのサンプル数。
    elapsed_samples: u64,
    /// ノートオフ位置。ノートオンからのサンプル数で保持する。
    note_off_sample: Option<u64>,
    /// releaseが完了するまでtrue。値0のattack中も進行する。
    active: bool,
    /// 次の生成時へ遅延するノート変更。Reset/Trigger/Release/Gateをビットで保持する。
    pending: u8,
}

/// 音量・カットオフで共用するAHDSR。時間管理も各インスタンスで独立する。
#[derive(Clone, Copy)]
pub struct Envelope {
    /// このエンベロープ専用の内部状態。
    state: EnvelopeState,
}

impl Envelope {
    pub fn new() -> Self {
        Self {
            state: EnvelopeState {
                current_value: 0.0,
                segment: Segment::Constant,
                segment_value: 0.0,
                release_start_ms: 0.0,
                remaining: 0,
                input: None,
                start_value: 0.0,
                elapsed_samples: 0,
                note_off_sample: None,
                active: false,
                pending: 0,
            },
        }
    }

    /// 設定・レート・ピークを変更時に反映する。不正値では生成を止め、時間履歴を保つ。
    /// 値の再計算は次回生成へ遅らせ、同位置のNote Onは直前の音量から開始する。
    pub fn set_input(
        &mut self,
        parameters: &EnvelopeParameters,
        sample_rate: f64,
        peak: f64,
    ) -> bool {
        let input = (*parameters, sample_rate, peak);
        if self.state.input == Some(input) {
            return true;
        }
        self.state.remaining = 0;
        if !(parameters.is_valid()
            & (0.0..=1.0).contains(&peak)
            & sample_rate.is_finite()
            & (sample_rate > 0.0))
        {
            self.state.input = None;
            return false;
        }
        self.state.input = Some(input);
        true
    }

    /// 次サンプルで現在値からattackを開始する。同位置の複数通知は1回へまとめる。
    pub fn note_on(&mut self) {
        self.state.pending |= TRIGGER | GATE;
    }

    /// 次サンプルでreleaseを開始する。
    pub fn note_off(&mut self) {
        self.state.pending = (self.state.pending | RELEASE) & !GATE;
    }

    /// 次サンプルで即時消音する。同位置で後続するNote Onは0から開始する。
    pub fn stop(&mut self) {
        self.state.pending = (self.state.pending | RESET) & !GATE;
    }

    /// 設定済み入力から現在サンプルの正規化値を生成する。
    #[inline(always)]
    pub fn generate_sample(&mut self) -> f64 {
        if self.state.input.is_none() {
            return 0.0;
        }
        if self.state.pending != 0 {
            self.apply_note_change();
        } else if self.state.remaining == 0 {
            self.refresh_value();
        }
        self.state.current_value
    }

    #[cold]
    fn apply_note_change(&mut self) {
        let pending = std::mem::take(&mut self.state.pending);
        let reset = pending & RESET != 0;
        let gate = pending & GATE != 0;
        if reset {
            self.state.active = false;
            self.state.current_value = 0.0;
        }
        let triggered = pending & TRIGGER != 0 && (gate || !reset);
        if triggered {
            self.state.start_value = self.state.current_value;
            self.state.elapsed_samples = 0;
            self.state.note_off_sample = None;
            self.state.active = true;
        }
        let released = !gate && self.state.active && self.state.note_off_sample.is_none();
        if released {
            self.state.note_off_sample = Some(self.state.elapsed_samples);
        }
        if reset || triggered || released || self.state.remaining == 0 {
            self.refresh_value();
        }
    }

    /// 設定済み入力を使って次サンプルへ進める。
    #[cfg_attr(not(windows), inline(always))]
    pub fn update_sample(&mut self) {
        if self.state.active && self.state.input.is_some() {
            self.state.elapsed_samples = self.state.elapsed_samples.saturating_add(1);
            if self.state.remaining > 1 {
                self.state.remaining -= 1;
                self.update_segment_sample();
            } else {
                self.refresh_value();
            }
        }
    }

    /// 次の区間がHold・Sustain・停止中のいずれかに収まる場合に、その値を返す。
    pub(super) fn constant_value(&self, count: usize) -> Option<f64> {
        (self.state.pending == 0
            && self.state.remaining > count as u64
            && (!self.state.active || self.state.segment == Segment::Constant))
            .then_some(self.state.current_value)
    }

    /// 途中の値を使わない区間を進める。同じ段の中なら区間直後の値だけを求める。
    pub(super) fn advance_samples(&mut self, count: usize) {
        if count == 0 || self.state.input.is_none() {
            return;
        }
        let count = count as u64;
        if self.state.pending != 0 || self.state.remaining <= count {
            for _ in 0..count {
                self.generate_sample();
                self.update_sample();
            }
        } else if self.state.active {
            self.state.elapsed_samples = self.state.elapsed_samples.saturating_add(count);
            self.state.remaining -= count;
            self.update_segment_sample();
        }
    }

    /// 元のvalue_validatedと同じ演算順で、現在段の1つのランプだけを求める。
    #[inline]
    fn update_segment_sample(&mut self) {
        if self.state.segment == Segment::Constant {
            return;
        }
        let Some((parameters, sample_rate, peak)) = self.state.input else {
            return;
        };
        let time = self.state.elapsed_samples as f64 / sample_rate * 1000.0;
        self.state.current_value = match self.state.segment {
            Segment::Attack => {
                let attack = ramp(time, parameters.attack_ms);
                self.state.start_value * (1.0 - attack) + peak * attack
            }
            Segment::Decay => {
                let decay = ramp(
                    time - parameters.attack_ms - parameters.hold_ms,
                    parameters.decay_ms,
                );
                self.state.segment_value * ((1.0 - decay) + parameters.sustain * decay)
            }
            Segment::Release => {
                self.state.segment_value
                    * (1.0 - ramp(time - self.state.release_start_ms, parameters.release_ms))
            }
            Segment::Constant => self.state.current_value,
        };
    }

    pub fn is_active(&self) -> bool {
        self.state.active
    }

    fn refresh_value(&mut self) {
        let Some((parameters, sample_rate, peak)) = self.state.input else {
            return;
        };
        self.state.active &= !self.state.note_off_sample.is_some_and(|off| {
            (self.state.elapsed_samples - off) as f64
                >= (parameters.release_ms * sample_rate / 1000.0).ceil()
        });
        self.state.current_value = if self.state.active {
            value_validated(
                &parameters,
                self.state.elapsed_samples as f64 / sample_rate * 1000.0,
                self.state
                    .note_off_sample
                    .map(|off| off as f64 / sample_rate * 1000.0),
                self.state.start_value,
                peak,
            )
        } else {
            0.0
        };
        if !self.state.active {
            self.state.remaining = u64::MAX;
            return;
        }
        let time = self.state.elapsed_samples as f64 / sample_rate * 1000.0;
        let decay_start = parameters.attack_ms + parameters.hold_ms;
        let decay_end = decay_start + parameters.decay_ms;
        let sample_at = |ms: f64| (ms * sample_rate / 1000.0).ceil() as u64;
        let (segment, value, boundary) = if let Some(off) = self.state.note_off_sample {
            let off_ms = off as f64 / sample_rate * 1000.0;
            let start = value_validated(&parameters, off_ms, None, self.state.start_value, peak);
            self.state.release_start_ms = off_ms;
            (
                Segment::Release,
                start,
                off.saturating_add(sample_at(parameters.release_ms)),
            )
        } else if time < parameters.attack_ms {
            (Segment::Attack, 0.0, sample_at(parameters.attack_ms))
        } else if time < decay_start {
            (Segment::Constant, 0.0, sample_at(decay_start))
        } else if time < decay_end {
            (
                Segment::Decay,
                self.state.start_value * 0.0 + peak,
                sample_at(decay_end),
            )
        } else {
            // 正の極小Decayが終了時刻の加算で消えても、境界サンプルのピークを保持し続けない。
            let boundary = if self.state.current_value == peak * parameters.sustain {
                u64::MAX
            } else {
                self.state.elapsed_samples.saturating_add(1)
            };
            (Segment::Constant, 0.0, boundary)
        };
        self.state.segment = segment;
        self.state.segment_value = value;
        // ms→sampleとsample→msの丸めが境界の両側へ分かれる場合も、
        // 境界直前から元式で判定し、0ms段階の切替を遅らせない。
        self.state.remaining = boundary
            .saturating_sub(1)
            .saturating_sub(self.state.elapsed_samples);
    }
}

#[cfg(test)]
#[path = "envelope/tests.rs"]
mod tests;
