// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! TPT SVFの3出力と、その外側での出力選択・直列接続。
//! 数式の参考: <https://www.cytomic.com/files/dsp/SvfLinearTrapOptimised2.pdf>

/// VST3処理設定と音源各部で共通のサンプルレート下限（Hz）。
pub const MIN_SAMPLE_RATE: f64 = 44_100.0;

/// 処理設定時の共通条件。必要な履歴バッファの上限は各エフェクトで検査する。
#[inline]
pub fn valid_sample_rate(sample_rate: f64) -> bool {
    sample_rate.is_finite() && sample_rate >= MIN_SAMPLE_RATE
}

/// SVFの外側で選ぶ応答と直列段数。各段に同じカットオフ・Qを適用する。
#[derive(Clone, Copy, Debug)]
pub enum FilterType {
    /// 入力をそのまま返し、両段の履歴を消去する。
    None,
    /// ローパス1段。高域の傾斜は-12 dB/oct。
    LowPass1,
    /// ローパス2段。高域の傾斜は-24 dB/oct。
    LowPass2,
    /// ハイパス1段。低域の傾斜は12 dB/oct。
    HighPass1,
    /// ハイパス2段。低域の傾斜は24 dB/oct。
    HighPass2,
    /// バンドパス1段。両側それぞれ6 dB/octで減衰する。
    BandPass1,
    /// バンドパス2段。両側それぞれ12 dB/octで減衰する。
    BandPass2,
}

/// 毎サンプル参照する設定。タイプ・ノート情報・積分器の履歴は含まない。
#[derive(Clone, Copy, PartialEq)]
pub struct FilterParameters {
    /// そのサンプルで要求する具体的な周波数（Hz）。有限値を受理する。
    /// BPFでは中心周波数。適正範囲へのクランプはSVF内部で行う。
    pub cutoff_hz: f64,
    /// そのサンプルで適用する各段のQ（0.5〜10）。BPFの中心利得もQとなる。
    pub resonance_q: f64,
}

impl FilterParameters {
    pub fn is_valid(&self) -> bool {
        self.cutoff_hz.is_finite() & (0.5..=10.0).contains(&self.resonance_q)
    }
}

/// 同一サンプル・同一の積分器状態から得た3種類の出力。
#[allow(dead_code)] // 単体SVFの入口で使用する。音源のFilterはステレオ出力を使う。
#[derive(Default)]
pub struct SvfOutput {
    /// 低域通過出力。
    pub low: f64,
    /// 帯域通過出力。中心利得を1に正規化しない。
    pub band: f64,
    /// 高域通過出力。
    pub high: f64,
}

/// 左右の独立した積分器から同時に得た3種類の出力。
struct StereoSvfOutput {
    /// 左右の低域通過出力。
    low: [f64; 2],
    /// 左右の帯域通過出力。
    band: [f64; 2],
    /// 左右の高域通過出力。
    high: [f64; 2],
}

/// 同じHz・Q・レートで共用できる係数。積分器の状態は含まない。
#[derive(Clone, Copy)]
struct SvfCoefficients {
    /// プリワープ後の積分係数。
    g: f64,
    /// HP式の積分器側の倍率（1/Q + g）。
    damping_plus_g: f64,
    /// HP式の分母（1 + g * (g + 1/Q)）の逆数。左右・両段で共用する。
    inverse_denominator: f64,
}

/// 1段の台形積分器の履歴。係数cacheは含まない。
#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
struct SvfStageState {
    /// [帯域通過側, 低域通過側]。設定変更時も保持する。
    integrators: [f64; 2],
}

/// 係数を受け取り、積分器を更新してlow・band・highを生成する。
#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
struct SvfStage {
    /// この段の積分器履歴。
    state: SvfStageState,
}

/// 同じ段の左右積分器を各2laneにまとめた履歴。
#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
struct StereoSvfStageState {
    /// [帯域通過側の左右, 低域通過側の左右]。左右間で履歴を混合しない。
    integrators: [[f64; 2]; 2],
}

/// 左右の積分器を同じ係数で処理し、3種類のステレオ出力を生成する。
#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
struct StereoSvfStage {
    /// この段の左右積分器履歴。
    state: StereoSvfStageState,
}

/// 同じHz・Q・レートで共用する最後の係数。
#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
struct SvfCoefficientCacheState {
    /// 検証済み正レートのbitを非ゼロ整数で保持し、Noneの判別領域を共有する。
    coefficients: Option<(FilterParameters, std::num::NonZeroU64, SvfCoefficients)>,
}

/// パラメーターとレートを照合して必要な場合だけ係数を再計算する。
#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
struct SvfCoefficientCache {
    /// 最後の要求と計算済み係数。
    state: SvfCoefficientCacheState,
}

/// 単体SVF用の積分器と係数cache。
#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub struct SvfState {
    /// 3出力を生成する1段の積分器。
    stage: SvfStage,
    /// 単体APIでも未変更の係数を再計算しない。
    cache: SvfCoefficientCache,
}

/// 単体SVFの入力検証、係数準備と積分器処理を担当する。
#[derive(Default)]
#[cfg_attr(test, derive(Clone))]
pub struct Svf {
    /// 単体処理用の積分器と係数。
    state: SvfState,
}

impl Svf {
    /// 3出力を生成してから次サンプル用の状態を更新する。確保・ロック・I/Oは行わない。
    /// 不正入力では状態を保持して無音、演算オーバーフローでは状態を消去して無音を返す。
    #[allow(dead_code)] // 単体SVFの入口。多段FilterはStageと係数cacheを直接所有する。
    #[inline]
    pub fn process_sample(
        &mut self,
        sample: f64,
        parameters: &FilterParameters,
        sample_rate: f64,
    ) -> SvfOutput {
        if !(sample.is_finite() & valid_settings(parameters, sample_rate)) {
            return SvfOutput::default();
        }
        // 厳密に無入力・無履歴のときだけ省略する。微小な通常数の残響は打ち切らない。
        if sample == 0.0 && self.state.stage.state.integrators == [0.0; 2] {
            return SvfOutput::default();
        }
        let coefficients = self
            .state
            .cache
            .prepare_coefficients(parameters, sample_rate);
        self.state
            .stage
            .process_prepared_sample(sample, coefficients)
    }
}

impl SvfCoefficientCache {
    #[inline]
    fn prepare_coefficients(
        &mut self,
        parameters: &FilterParameters,
        sample_rate: f64,
    ) -> SvfCoefficients {
        if let Some((previous, rate, cached)) = self.state.coefficients
            && previous == *parameters
            && rate.get() == sample_rate.to_bits()
        {
            return cached;
        }
        // 入力設定を書き換えず、係数計算時だけ20〜20,000 Hzへクランプする。
        // レートは44.1 kHz以上なので、20 kHzは常にNyquist未満となる。
        let cutoff_hz = parameters.cutoff_hz.clamp(20.0, 20_000.0);
        // 要求Hzが変わっても、クランプ後のHzが同じならプリワープを再利用する。
        // Qも同じなら全係数を再利用し、次回の高速判定用に要求値だけ更新する。
        let g = match self.state.coefficients {
            Some((previous, rate, cached))
                if previous.cutoff_hz.clamp(20.0, 20_000.0) == cutoff_hz
                    && rate.get() == sample_rate.to_bits() =>
            {
                if previous.resonance_q == parameters.resonance_q {
                    self.state.coefficients = Some((
                        *parameters,
                        std::num::NonZeroU64::new(sample_rate.to_bits()).unwrap(),
                        cached,
                    ));
                    return cached;
                }
                cached.g
            }
            _ => (std::f64::consts::PI * (cutoff_hz / sample_rate)).tan(),
        };
        let damping = 1.0 / parameters.resonance_q;
        let coefficients = SvfCoefficients {
            g,
            damping_plus_g: damping + g,
            inverse_denominator: 1.0 / (1.0 + g * (g + damping)),
        };
        self.state.coefficients = Some((
            *parameters,
            std::num::NonZeroU64::new(sample_rate.to_bits()).unwrap(),
            coefficients,
        ));
        coefficients
    }
}

impl SvfStage {
    // 呼び出し側で検証済みの入力・係数を使い、この段の積分器だけを更新する。
    #[inline]
    fn process_prepared_sample(&mut self, sample: f64, coefficients: SvfCoefficients) -> SvfOutput {
        // 呼び出し元で全体の無入力・無履歴を判定済み。段ごとの重複判定はしない。
        let g = coefficients.g;
        let [s1, s2] = self.state.integrators;
        // HP = input - damping * BP - LPと2つの台形積分器を連立して解く。
        let high =
            (sample - coefficients.damping_plus_g * s1 - s2) * coefficients.inverse_denominator;
        let band = s1 + g * high;
        let low = s2 + g * band;
        let next = [2.0 * band - s1, 2.0 * low - s2];
        // 出力の非有限値もnextへ伝播するため、2つの積分器でまとめて検出する。
        if !(next[0].is_finite() & next[1].is_finite()) {
            self.state.integrators = [0.0; 2];
            return SvfOutput::default();
        }
        self.state.integrators = next;
        SvfOutput { low, band, high }
    }
}

impl StereoSvfStage {
    /// 左右独立の履歴へ同じ係数を適用し、3種類のステレオ出力を返す。
    #[inline(always)]
    fn process_prepared_sample<const SILENT_INPUT: bool>(
        &mut self,
        samples: [f64; 2],
        coefficients: SvfCoefficients,
    ) -> StereoSvfOutput {
        // SAFETY: 製品必須のx86_64・FMAを使う。読み書きは各2要素配列の範囲内。
        unsafe {
            use std::arch::x86_64::*;
            let s1 = _mm_loadu_pd(self.state.integrators[0].as_ptr());
            let s2 = _mm_loadu_pd(self.state.integrators[1].as_ptr());
            let sample = _mm_loadu_pd(samples.as_ptr());
            let g = _mm_set1_pd(coefficients.g);
            let damping = _mm_set1_pd(coefficients.damping_plus_g);
            let scale = _mm_set1_pd(coefficients.inverse_denominator);
            let (high, band, low) = if SILENT_INPUT {
                // 残響では積分器へ加算する前に微小な積がFTZでゼロになる丸めを保つ。
                let residual = _mm_sub_pd(sample, _mm_mul_pd(damping, s1));
                let high = _mm_mul_pd(_mm_sub_pd(residual, s2), scale);
                let band = _mm_add_pd(s1, _mm_mul_pd(g, high));
                (high, band, _mm_add_pd(s2, _mm_mul_pd(g, band)))
            } else {
                let residual = _mm_fnmadd_pd(damping, s1, sample);
                let high = _mm_mul_pd(_mm_sub_pd(residual, s2), scale);
                let band = _mm_fmadd_pd(g, high, s1);
                (high, band, _mm_fmadd_pd(g, band, s2))
            };
            let two = _mm_set1_pd(2.0);
            let a = _mm_sub_pd(_mm_mul_pd(two, band), s1);
            let b = _mm_sub_pd(_mm_mul_pd(two, low), s2);
            let sign = _mm_set1_pd(-0.0);
            let max = _mm_set1_pd(f64::MAX);
            let finite = _mm_and_pd(
                _mm_cmple_pd(_mm_andnot_pd(sign, a), max),
                _mm_cmple_pd(_mm_andnot_pd(sign, b), max),
            );
            let a = _mm_and_pd(a, finite);
            let b = _mm_and_pd(b, finite);
            _mm_storeu_pd(self.state.integrators[0].as_mut_ptr(), a);
            _mm_storeu_pd(self.state.integrators[1].as_mut_ptr(), b);
            let mut output = StereoSvfOutput {
                low: [0.0; 2],
                band: [0.0; 2],
                high: [0.0; 2],
            };
            _mm_storeu_pd(output.low.as_mut_ptr(), _mm_and_pd(low, finite));
            _mm_storeu_pd(output.band.as_mut_ptr(), _mm_and_pd(band, finite));
            _mm_storeu_pd(output.high.as_mut_ptr(), _mm_and_pd(high, finite));
            output
        }
    }
}

fn valid_settings(parameters: &FilterParameters, sample_rate: f64) -> bool {
    // 音声処理中は短絡せず、フィルタ設定・有限性・下限の順で判定する。
    parameters.is_valid() & sample_rate.is_finite() & (sample_rate >= MIN_SAMPLE_RATE)
}

/// SVFの外側で出力を選択し、必要な段数だけ直列接続するコンポーネント。
#[cfg_attr(test, derive(Clone))]
pub struct FilterState {
    /// 2段のステレオSVF。左右の履歴を独立させ、未使用の段は消去する。
    stages: [StereoSvfStage; 2],
    /// 全段・左右で共用する係数cache。
    cache: SvfCoefficientCache,
}

/// 先頭サンプルと同じフィルタ設定が続く間だけ使う。
pub(super) struct PreparedFilter {
    coefficients: SvfCoefficients,
    count: usize,
    output_index: usize,
}

/// Filterの処理を担当し、専用のStateを所有するコンポーネント。
#[cfg_attr(test, derive(Clone))]
pub struct Filter {
    /// このコンポーネントの内部状態。
    state: FilterState,
}

impl Filter {
    pub fn new() -> Self {
        Self {
            state: FilterState {
                stages: std::array::from_fn(|_| StereoSvfStage::default()),
                cache: SvfCoefficientCache::default(),
            },
        }
    }

    /// 処理停止・再初期化用。残響を即座に消去する。
    pub fn reset(&mut self) {
        for stage in &mut self.state.stages {
            stage.state.integrators = [[0.0; 2]; 2];
        }
    }

    /// 入力がゼロで係数が一定の区間に、両段の残響を出力する。
    pub(super) fn process_tail_samples(
        &mut self,
        output: &mut [[f64; 2]],
        filter_type: FilterType,
        parameters: &FilterParameters,
        sample_rate: f64,
    ) {
        let Some((first, rest)) = output.split_first_mut() else {
            return;
        };
        let history = |filter: &Self| {
            filter
                .state
                .stages
                .each_ref()
                .map(|stage| stage.state.integrators.map(|pair| pair.map(f64::to_bits)))
        };
        let previous = history(self);
        *first = self.process_sample([0.0; 2], filter_type, parameters, sample_rate);
        // FTZ下では微小な非ゼロの履歴で更新が止まることもある。その出力を保つ。
        if history(self) == previous {
            rest.fill(*first);
        } else {
            for sample in rest {
                *sample = self.process_sample([0.0; 2], filter_type, parameters, sample_rate);
            }
        }
    }

    /// 区間の先頭を通常処理した後、同じ設定で続くサンプルの係数と段数を確定する。
    pub(super) fn prepare_fixed(
        &mut self,
        filter_type: FilterType,
        parameters: &FilterParameters,
        sample_rate: f64,
    ) -> Option<PreparedFilter> {
        if matches!(filter_type, FilterType::None) || !valid_settings(parameters, sample_rate) {
            return None;
        }
        // 先頭が無音かつ履歴ゼロなら、まだ現在の係数を準備していない。
        let coefficients = self
            .state
            .cache
            .prepare_coefficients(parameters, sample_rate);
        let kind = filter_type as usize - 1;
        Some(PreparedFilter {
            coefficients,
            count: 1 + (kind & 1),
            output_index: kind / 2,
        })
    }

    #[inline(always)]
    pub(super) fn process_prepared_sample(
        &mut self,
        samples: [f64; 2],
        prepared: &PreparedFilter,
    ) -> [f64; 2] {
        if !(samples[0].is_finite() & samples[1].is_finite()) {
            return [0.0; 2];
        }
        self.process_stages_sample(
            samples,
            prepared.coefficients,
            prepared.count,
            prepared.output_index,
        )
    }

    #[inline(always)]
    pub fn process_sample(
        &mut self,
        samples: [f64; 2],
        filter_type: FilterType,
        parameters: &FilterParameters,
        sample_rate: f64,
    ) -> [f64; 2] {
        if matches!(filter_type, FilterType::None) {
            // 履歴を進める前には必ず共用cacheで係数を準備する。
            // 初回バイパスで両方を消去すれば、以降のゼロ書込みは不要。
            if self.state.cache.state.coefficients.is_some() {
                self.reset();
                self.state.cache.state.coefficients = None;
            }
            return samples;
        }
        if !(valid_settings(parameters, sample_rate)
            & samples[0].is_finite()
            & samples[1].is_finite())
        {
            return [0.0; 2];
        }
        let kind = filter_type as usize - 1;
        let count = 1 + (kind & 1);
        let output_index = kind / 2;
        let keep_second = 0_u64.wrapping_sub((count - 1) as u64);
        for integrators in &mut self.state.stages[1].state.integrators {
            for value in integrators {
                *value = f64::from_bits(value.to_bits() & keep_second);
            }
        }
        if samples == [0.0; 2]
            && self.state.stages[..count]
                .iter()
                .all(|s| s.state.integrators == [[0.0; 2]; 2])
        {
            return [0.0; 2];
        }
        // 左右・両段で係数を共用し、積分器の履歴だけ独立させる。
        let coefficients = self
            .state
            .cache
            .prepare_coefficients(parameters, sample_rate);
        self.process_stages_sample(samples, coefficients, count, output_index)
    }

    #[inline(always)]
    fn process_stages_sample(
        &mut self,
        samples: [f64; 2],
        coefficients: SvfCoefficients,
        count: usize,
        output_index: usize,
    ) -> [f64; 2] {
        // 第2段には第1段の残響が入るため、両段とも元の入力で判定する。
        if samples == [0.0; 2] {
            self.process_response_sample::<true>(samples, coefficients, count, output_index)
        } else {
            self.process_response_sample::<false>(samples, coefficients, count, output_index)
        }
    }

    #[inline]
    fn process_response_sample<const SILENT_INPUT: bool>(
        &mut self,
        samples: [f64; 2],
        coefficients: SvfCoefficients,
        count: usize,
        output_index: usize,
    ) -> [f64; 2] {
        match output_index {
            0 => self.process_selected_sample::<0, SILENT_INPUT>(samples, coefficients, count),
            1 => self.process_selected_sample::<1, SILENT_INPUT>(samples, coefficients, count),
            _ => self.process_selected_sample::<2, SILENT_INPUT>(samples, coefficients, count),
        }
    }

    #[inline(always)]
    fn process_selected_sample<const OUTPUT: usize, const SILENT_INPUT: bool>(
        &mut self,
        samples: [f64; 2],
        coefficients: SvfCoefficients,
        count: usize,
    ) -> [f64; 2] {
        let mut output = samples;
        for stage in &mut self.state.stages[..count] {
            let result = stage.process_prepared_sample::<SILENT_INPUT>(output, coefficients);
            output = [result.low, result.high, result.band][OUTPUT];
        }
        output
    }
}

#[cfg(test)]
#[path = "filter/tests.rs"]
mod tests;
