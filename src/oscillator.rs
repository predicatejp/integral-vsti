// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 発振器回路の定常入力と内部状態を分離した単一のオシレータ。

use crate::random::Random;
#[path = "oscillator/adaa.rs"]
mod adaa;

#[path = "oscillator/generate.rs"]
mod generate;
#[cfg(test)]
#[path = "oscillator/reference.rs"]
pub(crate) mod reference;
pub(crate) use generate::Tables;
#[path = "oscillator/wavetable.rs"]
mod wavetable;

/// 等間隔テーブルの隣接点を線形補間する。
/// SAFETY: positionは有限の0〜1024。tableは2〜1025要素で、positionは最終位置以下。
unsafe fn interpolate(position: f64, table: &[f64]) -> f64 {
    debug_assert!((2..=1025).contains(&table.len()));
    debug_assert!((0.0..=(table.len() - 1) as f64).contains(&position));
    // SAFETY: 呼び出し元が保証する有限の0〜1024は、小数部を切り捨てるとi32に収まる。
    let index = unsafe { position.to_int_unchecked::<i32>() } as u32;
    let index = index.min((table.len() - 2) as u32);
    let at = index as usize;
    table[at] + (table[at + 1] - table[at]) * (position - f64::from(index))
}

/// ユニゾン7音分の左右倍率。Synthesizerが1組を保持し、各Voiceへ借用で渡す。
pub type PanningGains = [[f64; 2]; 7];

impl Tables {
    /// 実発音数・Width・Panから共通の定位係数を作る純粋計算。不正値には無音係数を返す。
    /// 中央・端点以外は既存の四半周期表でequal-powerのsin/cosを線形補間する。
    pub fn panning_gains(self, count: usize, width: f64, pan: f64) -> PanningGains {
        if !((1..=7).contains(&count) & (0.0..=1.0).contains(&width) & (-1.0..=1.0).contains(&pan))
        {
            return [[0.0; 2]; 7];
        }
        let mut result = [[1.0; 2]; 7];
        for (k, gains) in result[..count].iter_mut().enumerate() {
            let spread = if count == 1 {
                0.0
            } else {
                2.0 * k as f64 / (count - 1) as f64 - 1.0
            };
            let position = (pan + (1.0 - pan.abs()) * width * spread).clamp(-1.0, 1.0);
            *gains = match position {
                -1.0 => [std::f64::consts::SQRT_2, 0.0],
                0.0 => [1.0; 2],
                1.0 => [0.0, std::f64::consts::SQRT_2],
                _ => {
                    let x = (position + 1.0) * 512.0;
                    // SAFETY: 有限のpositionを[-1,1]へ制限済み。両位置は0〜1024、表は1025要素。
                    let (left, right) = unsafe {
                        (
                            interpolate(1024.0 - x, &self.data().sine),
                            interpolate(x, &self.data().sine),
                        )
                    };
                    [
                        left * std::f64::consts::SQRT_2,
                        right * std::f64::consts::SQRT_2,
                    ]
                }
            };
        }
        result
    }

    /// −100〜100 centの倍率。ホストの連続値やユニゾン配置の小数centも保持する。
    fn detune_ratio(self, cents: f64) -> f64 {
        // SAFETY: 検証済みのDetuneとユニゾン配置からcentsは有限の−100〜100。表は201要素。
        unsafe { interpolate(cents + 100.0, &self.data().detune) }
    }

    /// 1/4周期1024区間と対称性による正弦波。入力位相は[0, 1)。実効値補正は行わない。
    fn sine_sample(self, phase: f64) -> f64 {
        let position = phase * 4.0;
        // SAFETY: 検証済みの保持位相は有限の[0,1]で、positionは[0,4]。
        let quadrant = unsafe { position.to_int_unchecked::<i32>() };
        let fraction = position - f64::from(quadrant);
        // 偶数象限はfraction、奇数象限は1-fractionへ折り返す。
        let folded = (f64::from(quadrant & 1) - fraction).abs();
        // SAFETY: 位相は有限の0〜1（更新時の丸めによる1も含む）。折り返し位置は0〜1024。
        let value = unsafe { interpolate(folded * 1024.0, &self.data().sine) };
        value * (1.0 - f64::from(quadrant & 2))
    }
}

/// 周期波4種と一様分布のホワイトノイズ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waveform {
    /// 位相0から正方向に立ち上がるサイン波。
    Sine,
    /// 位相0で0、1/4で正のピーク、3/4で負のピークとなる三角波。
    Triangle,
    /// 前半周期が正、後半周期が負の50%デューティ矩形波。
    Square,
    /// 上昇するノコギリ波。帯域制限により周期境界の不連続点は0を通る。
    Sawtooth,
    /// 毎サンプル別の一様乱数を使うホワイトノイズ。
    Noise,
}

/// Note On境界で各ユニゾン位相へ適用する動作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseMode {
    /// 直前の位相を保持する。
    Keep,
    /// すべての位相を0にする。
    Zero,
    /// 各位相を独立した疑似乱数で[0, 1)へ設定する。
    Random,
}

/// イベントではなく、サンプルごとに参照する発振器回路の定常入力。
/// 音量AHDSRはVoiceが管理し、activeはその発音期間を示す。
#[derive(Clone, Copy)]
pub struct OscillatorInput {
    /// 生成する波形。変更しても内部の位相を初期化しない。
    pub waveform: Waveform,
    /// 次のNote Onで適用する位相モード。
    pub phase_mode: PhaseMode,
    /// 同じノートを鳴らすユニゾンのボイス数（1..=7）。
    pub unison_voices: u32,
    /// 中心音程から両端までの幅（0..=100 cent）。1ボイス時には適用しない。
    pub detune_cents: f64,
    /// 目標周波数（Hz、非負の有限値）。入力を変更しても位相は初期化しない。
    pub frequency_hz: f64,
    /// 波形を読む位置への位相変調（周期単位）。有限のi32範囲を受け取り、保持位相には累積しない。
    pub phase_modulation: f64,
    /// 位相変調を有効にし、周期波には2階ADAAを適用する。falseでは保持位相を直接読む。
    pub phase_modulated: bool,
    /// 音量AHDSRの発音期間。release中もtrue、終了・停止後はfalse。
    pub active: bool,
    /// Note Onごとに増える世代番号。同音高の再トリガーでも位相モードを適用する。
    pub note_generation: u64,
}

impl OscillatorInput {
    pub fn rendered_voices(&self) -> usize {
        1 + (self.unison_voices as usize - 1) * usize::from(self.detune_cents != 0.0)
    }

    fn frequency_ratio(&self, k: usize, tables: Tables) -> f64 {
        let intervals = self.unison_voices - 1;
        // N=1では分母を1、中心からの差を0として、同じ式で倍率1を得る。
        let cents = self.detune_cents
            * (2.0 * k as f64 / f64::from(intervals.max(1)) - f64::from(intervals.min(1)));
        tables.detune_ratio(cents)
    }

    pub fn is_valid(&self) -> bool {
        (0.0..=f64::MAX).contains(&self.frequency_hz)
            & (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&self.phase_modulation)
            & (1..=7).contains(&self.unison_voices)
            & (0.0..=100.0).contains(&self.detune_cents)
    }
}

/// 発振器回路の内部状態。イベント処理からは書き換えない。
#[derive(Clone, Copy)]
pub struct OscillatorState {
    tables: Tables,
    /// 次に生成するサンプルの位相（周期単位、0以上1未満。境界の丸めで1となる場合もある）。
    /// 初期値は0。Note On時はphase_modeに従い、release完了後と処理停止中は進めない。
    phases: [f64; 7],
    /// 同じ位相原点で表した直前2点の変調後位相。
    history: [[f64; 2]; 7],
    /// 現在の周波数に対応する原始関数テーブル。
    bank: [adaa::Bank; 7],
    /// 履歴を連続使用できるか。ノート・波形・発音数変更時に破棄する。
    valid: bool,
    /// 定常入力から求めた実ユニゾン数。未使用スロットの再利用も検出する。
    rendered_count: usize,
    /// Note On時だけ進める位相用乱数。ノイズ用とは独立した状態を持つ。
    random: Random,
    /// ノイズ専用xoshiro256+の状態。各ユニゾンに連続する別の値を割り当てる。
    noise: Random,
    /// サンプル処理へ反映済みのNote On世代番号。
    note_generation: u64,
    /// 周波数倍率の計算に使った（ユニゾン数, Detune）。初期値の0音は未計算を表す。
    unison_input: (u32, f64),
    /// 位相増分・帯域選択を準備した（基音Hz, レート, 波形, 位相変調の有無）。初期レート0は未計算。
    frequency_input: (f64, f64, Waveform, u8),
    /// 各ユニゾンの帯域とクロスフェード係数。
    bands: [wavetable::Selection; 7],
    /// 各ユニゾンの基音に対する周波数倍率。入力の音程幅が変わったときだけ更新する。
    frequency_ratios: [f64; 7],
    /// 各ユニゾンの1サンプル当たりの位相増分。周波数・レート変更時も更新する。
    phase_increments: [f64; 7],
}

/// 同じサンプル時刻の、音量・定位適用前のユニゾン波形。
#[allow(dead_code)] // 入力検証付きの単体入口。音源は出力配列を直接渡す。
pub struct OscillatorSample {
    /// 理想波形のピーク振幅1を基準とする生波形。帯域制限のオーバーシュートを含み、未使用要素は0。
    pub values: [f64; 7],
    /// 発音中の要素数（0〜7）。変調源のOsc2/3は最大1。
    pub count: usize,
}

/// Oscillatorの処理を担当し、専用のStateを所有するコンポーネント。
#[cfg_attr(test, derive(Clone))]
pub struct Oscillator {
    /// このコンポーネントの内部状態。
    state: OscillatorState,
}

impl Default for Oscillator {
    fn default() -> Self {
        Self::new(Tables::shared())
    }
}

impl Oscillator {
    pub fn new(tables: Tables) -> Self {
        Self {
            state: OscillatorState {
                tables,
                phases: [0.0; 7],
                history: [[0.; 2]; 7],
                bank: [adaa::Bank::new(tables, Waveform::Sine, 0.); 7],
                valid: false,
                rendered_count: 0,
                random: Random::new(),
                noise: Random::new(),
                note_generation: 0,
                unison_input: (0, 0.0),
                frequency_input: (0.0, 0.0, Waveform::Sine, 0),
                bands: [wavetable::Selection::empty(tables); 7],
                frequency_ratios: [1.0; 7],
                phase_increments: [0.0; 7],
            },
        }
    }

    /// 位相・ADAA履歴・乱数列を初期化する。メモリ確保やシード取得は行わない。
    pub fn reset(&mut self) {
        self.state.phases = [0.0; 7];
        self.state.history = [[0.0; 2]; 7];
        self.state.valid = false;
        self.state.rendered_count = 0;
        self.state.unison_input = (0, 0.0);
        self.state.note_generation = 0;
        self.state.frequency_input.1 = 0.0;
        self.state.random.reset();
        self.state.noise.reset();
    }

    /// 現在の入力・状態でサンプルを生成し、その後で次のサンプルに向けて状態を更新する。
    /// sample_rateは処理環境のサンプルレート（Hz）。不正な入力・レートでは無音を返し、状態を保持する。
    #[allow(dead_code)] // 単体ベンチマークが使う、入力検証付きの入口。
    #[inline]
    pub fn generate_sample(
        &mut self,
        input: &OscillatorInput,
        sample_rate: f64,
    ) -> OscillatorSample {
        self.generate_optional_sample::<true>(input, sample_rate)
    }

    /// 音声・変調のどちらにも使わないサンプルの状態だけを更新する。
    #[cfg(test)]
    #[inline]
    pub fn advance_sample(&mut self, input: &OscillatorInput, sample_rate: f64) {
        self.generate_optional_sample::<false>(input, sample_rate);
    }

    #[inline]
    fn generate_optional_sample<const OUTPUT: bool>(
        &mut self,
        input: &OscillatorInput,
        sample_rate: f64,
    ) -> OscillatorSample {
        if !(input.is_valid() & (sample_rate <= f64::MAX) & (sample_rate > 0.0)) {
            return OscillatorSample {
                values: [0.0; 7],
                count: 0,
            };
        }
        // SAFETY: 上の検証で入力とレートの全条件を満たすことを確認した。
        unsafe {
            self.prepare_sample(input, sample_rate);
            let mut values = [0.0; 7];
            let count = self.generate_prepared_sample::<OUTPUT, false, false>(input, &mut values);
            OscillatorSample { values, count }
        }
    }

    /// 検証済みの定常入力とレートから、ノート境界・位相・周波数を反映する。
    ///
    /// # Safety
    /// input.is_valid()がtrue、sample_rateが有限の正数であること。
    /// 後段の高速整数変換と固定長配列の処理はこの範囲を前提とする。
    #[inline(never)]
    pub(super) unsafe fn prepare_sample(&mut self, input: &OscillatorInput, sample_rate: f64) {
        debug_assert!(input.is_valid() && sample_rate.is_finite() && sample_rate > 0.0);
        // ノートの切替時だけ、位相モードとADAAの履歴初期化を反映する。
        if input.note_generation != self.state.note_generation && input.active {
            self.state.valid = false;
            match input.phase_mode {
                PhaseMode::Keep => {}
                PhaseMode::Zero => self.state.phases.fill(0.0),
                PhaseMode::Random => {
                    for k in 0..self.state.phases.len() {
                        self.state.phases[k] = self.state.random.next_f64();
                    }
                }
            }
        }
        self.state.note_generation = input.note_generation;
        if input.active {
            self.refresh_frequency(input, sample_rate);
        }
    }

    /// 反映済みの定常入力から1サンプルをvaluesへ生成し、有効な先頭要素数を返す。
    /// 呼出し元は返された要素数だけを使用する。OUTPUT=falseでは状態だけを更新する。
    ///
    /// # Safety
    /// 直前のprepare_sampleとwaveform・frequency_hz・unison_voices・
    /// detune_cents・note_generation・phase_mode・phase_modulatedが同じこと。
    /// activeがfalseからtrueへ変わる場合は、改めてprepare_sampleで準備すること。
    /// phase_modulationは変化してよいが、有限のi32範囲内であること。
    /// SINGLE=trueでは発音中の実発音数が1であること。
    /// UNMODULATED=trueでは発音中かつ位相変調が無効であること。
    #[inline(always)]
    pub(super) unsafe fn generate_prepared_sample<
        const OUTPUT: bool,
        const SINGLE: bool,
        const UNMODULATED: bool,
    >(
        &mut self,
        input: &OscillatorInput,
        values: &mut [f64; 7],
    ) -> usize {
        debug_assert!(input.is_valid());
        debug_assert!(
            !UNMODULATED
                || (input.active && !input.phase_modulated && input.phase_modulation == 0.0)
        );
        if !UNMODULATED && !input.active {
            self.state.valid = false;
            return 0;
        }
        debug_assert!(!SINGLE || self.state.rendered_count == 1);
        self.generate_waveform_sample::<OUTPUT, SINGLE, UNMODULATED>(input, values);
        self.update_sample::<SINGLE>();
        if SINGLE { 1 } else { self.state.rendered_count }
    }

    /// 位相変調は読出し位置だけへ適用する。Noiseはユニゾンごとに乱数を一つ進める。
    #[inline(always)]
    fn generate_waveform_sample<const OUTPUT: bool, const SINGLE: bool, const UNMODULATED: bool>(
        &mut self,
        input: &OscillatorInput,
        values: &mut [f64; 7],
    ) {
        match input.waveform {
            Waveform::Noise => {
                self.state.valid = false;
                let count = if SINGLE { 1 } else { self.state.rendered_count };
                for value in &mut values[..count] {
                    let noise = self.state.noise.next_f64();
                    if OUTPUT {
                        *value = 2.0 * noise - 1.0;
                    }
                }
            }
            Waveform::Sine => {
                self.generate_periodic_sample::<false, OUTPUT, SINGLE, UNMODULATED>(input, values)
            }
            _ => self.generate_bandlimited_sample::<OUTPUT, SINGLE, UNMODULATED>(input, values),
        }
    }

    // 帯域別のループを分離してSine/Noiseを小さく保ち、ユニゾンごとの関数呼出しを省く。
    #[inline(never)]
    fn generate_bandlimited_sample<
        const OUTPUT: bool,
        const SINGLE: bool,
        const UNMODULATED: bool,
    >(
        &mut self,
        input: &OscillatorInput,
        values: &mut [f64; 7],
    ) {
        self.generate_periodic_sample::<true, OUTPUT, SINGLE, UNMODULATED>(input, values)
    }

    /// 波形別に展開する周期波の読出し。位相変調の処理は両経路で共通にする。
    #[inline(always)]
    fn generate_periodic_sample<
        const BANDED: bool,
        const OUTPUT: bool,
        const SINGLE: bool,
        const UNMODULATED: bool,
    >(
        &mut self,
        input: &OscillatorInput,
        values: &mut [f64; 7],
    ) {
        let count = if SINGLE { 1 } else { self.state.rendered_count };
        if !UNMODULATED && input.phase_modulated {
            self.generate_antialiased_sample::<OUTPUT, SINGLE>(input, values);
            return;
        }
        self.state.valid = false;
        if !OUTPUT {
            return;
        }
        if BANDED {
            let pairs = count / 2;
            for pair in 0..pairs {
                let k = pair * 2;
                let sample = wavetable::Selection::generate_pair_sample(
                    &self.state.bands[k],
                    &self.state.bands[k + 1],
                    input.waveform,
                    [self.state.phases[k], self.state.phases[k + 1]],
                );
                values[k..k + 2].copy_from_slice(&sample);
            }
            if count % 2 != 0 {
                let k = count - 1;
                values[k] =
                    self.state.bands[k].generate_sample(input.waveform, self.state.phases[k]);
            }
        } else {
            for (value, &phase) in values[..count].iter_mut().zip(&self.state.phases) {
                *value = self.state.tables.sine_sample(phase);
            }
        }
    }

    #[inline(never)]
    fn generate_antialiased_sample<const OUTPUT: bool, const SINGLE: bool>(
        &mut self,
        input: &OscillatorInput,
        values: &mut [f64; 7],
    ) {
        let count = if SINGLE { 1 } else { self.state.rendered_count };
        for (k, value) in values[..count].iter_mut().enumerate() {
            let phase = self.state.phases[k];
            let q = phase + input.phase_modulation;
            let inc = self.state.phase_increments[k];
            let [b, c] = if self.state.valid {
                self.state.history[k]
            } else {
                [q - inc, q - 2. * inc]
            };
            if OUTPUT {
                *value = self.state.bank[k].generate_sample(q, b, c);
            }
            // 次サンプルで保持位相が巻き戻る量を履歴にも適用する。
            // 変調量は折り返さず、周期を跨ぐ差商の距離を保持する。
            let wrap = f64::from((phase + inc >= 1.) as u8);
            self.state.history[k] = [q - wrap, b - wrap];
        }
        self.state.valid = true;
    }

    #[cfg(test)]
    fn read_sample(&self, wave: Waveform, phase: f64, k: usize) -> f64 {
        match wave {
            Waveform::Sine => self.state.tables.sine_sample(phase),
            Waveform::Noise => 2.0 * phase - 1.0,
            _ => self.state.bands[k].generate_sample(wave, phase),
        }
    }

    /// 定常入力が変わったサンプルでだけ周波数倍率・位相増分を再計算する。
    #[inline]
    fn refresh_frequency(&mut self, input: &OscillatorInput, sample_rate: f64) {
        let unison = (input.unison_voices, input.detune_cents);
        let changed = self.state.unison_input != unison;
        if changed {
            let count = input.rendered_voices();
            if self.state.rendered_count != count {
                self.state.valid = false;
                self.state.rendered_count = count;
            }
            for (k, ratio) in self.state.frequency_ratios[..count].iter_mut().enumerate() {
                *ratio = input.frequency_ratio(k, self.state.tables);
            }
            self.state.unison_input = unison;
        }
        let count = self.state.rendered_count;
        let frequency = (
            input.frequency_hz,
            sample_rate,
            input.waveform,
            u8::from(input.phase_modulated),
        );
        if changed || self.state.frequency_input != frequency {
            if self.state.frequency_input.2 != input.waveform {
                self.state.valid = false;
            }
            for (k, (increment, ratio)) in self.state.phase_increments[..count]
                .iter_mut()
                .zip(&self.state.frequency_ratios[..count])
                .enumerate()
            {
                let hz = (input.frequency_hz * ratio).min(f64::MAX);
                // 変調の切替もfrequencyの比較に含むため、次に読む帯域だけを準備する。
                if input.phase_modulated {
                    self.state.bank[k] = adaa::Bank::new(
                        self.state.tables,
                        input.waveform,
                        (hz / sample_rate).min(1.0),
                    );
                } else if !matches!(input.waveform, Waveform::Sine | Waveform::Noise) {
                    self.state.bands[k] = wavetable::Selection::new(
                        self.state.tables,
                        input.waveform,
                        if hz < sample_rate {
                            hz / sample_rate
                        } else {
                            1.0
                        },
                    );
                }
                // 通常音程では剰余を省く。高周波では除算のオーバーフローを防ぐ。
                *increment = if hz < sample_rate {
                    hz
                } else {
                    hz % sample_rate
                } / sample_rate;
            }
            self.state.frequency_input = frequency;
        }
    }

    /// 発音中のサンプル生成後に、定常入力を用いて内部状態を1サンプル分進める。
    fn update_sample<const SINGLE: bool>(&mut self) {
        // generate_prepared_sampleが発音中であることを確認してから呼ぶ。
        let count = if SINGLE { 1 } else { self.state.rendered_count };
        // 1発振器では不要なlaneとmaskを構築せず、同じ式を直接評価する。
        if count == 1 {
            let next = self.state.phases[0] + self.state.phase_increments[0];
            self.state.phases[0] = next - f64::from((next >= 1.0) as u8);
            return;
        }
        for (phase, increment) in self.state.phases[..count]
            .iter_mut()
            .zip(&self.state.phase_increments)
        {
            // 増分は[0, 1)、和は[0, 2)。周期境界を1回だけ補正する。
            let next = *phase + increment;
            *phase = next - if next >= 1.0 { 1.0 } else { 0.0 };
        }
    }
}

#[cfg(test)]
#[path = "oscillator/tests.rs"]
mod tests;
