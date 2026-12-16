// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! パラメーターの変更位置をビットマスクで表し、再計算の対象を判定する。

use super::{COUNT, HOST_COUNT, automation};

/// 1回の比較で得た変更位置を、Synthと各エフェクトへ共有する。
pub(crate) struct ParameterChanges([u64; COUNT.div_ceil(64)]);

impl ParameterChanges {
    /// ホストの変更キューには、音色設定に加えて Program と Pitch Bend が入る。
    #[inline]
    pub(crate) fn automation_affects_voices(mask: automation::AutomationMask) -> bool {
        let changes = Self(mask);
        changes.affects_voices() || changes.any(COUNT, HOST_COUNT)
    }

    /// Master Volume（13）と FX・EQ・Limiter（31〜129）だけなら Voice の入力は変わらない。
    #[inline]
    pub fn affects_voices(&self) -> bool {
        self.any(0, 13) || self.any(14, 31) || self.any(130, COUNT)
    }

    #[inline]
    pub fn new(values: &[f64; COUNT], previous: &[f64; COUNT]) -> Self {
        use std::arch::x86_64::*;
        let mut words = [0; COUNT.div_ceil(64)];
        for (word, output) in words.iter_mut().enumerate().take(COUNT / 64) {
            for group in 0..4 {
                let offset = word * 64 + group * 16;
                // 対応するx86_64ではSSE2を常備する。offset..offset+16は両配列内。
                // !=比較はNaNを変更、+0/-0を同値とし、符号付きpackは-1/0を保持する。
                let bits = unsafe {
                    let pairs = std::array::from_fn::<_, 8, _>(|pair| {
                        _mm_cmpneq_pd(
                            _mm_loadu_pd(values.as_ptr().add(offset + pair * 2)),
                            _mm_loadu_pd(previous.as_ptr().add(offset + pair * 2)),
                        )
                    });
                    let quarters = std::array::from_fn::<_, 4, _>(|i| {
                        _mm_castps_si128(_mm_shuffle_ps::<0x88>(
                            _mm_castpd_ps(pairs[2 * i]),
                            _mm_castpd_ps(pairs[2 * i + 1]),
                        ))
                    });
                    _mm_movemask_epi8(_mm_packs_epi16(
                        _mm_packs_epi32(quarters[0], quarters[1]),
                        _mm_packs_epi32(quarters[2], quarters[3]),
                    ))
                };
                *output |= (bits as u64) << (group * 16);
            }
        }
        for index in COUNT / 64 * 64..COUNT {
            words[index / 64] |= u64::from(values[index] != previous[index]) << (index % 64);
        }
        Self(words)
    }

    /// 呼出し元が更新した候補だけ比較する。候補外の値は既存値と同じであること。
    #[inline]
    pub fn from_candidates(
        values: &[f64; COUNT],
        previous: &[f64; COUNT],
        candidates: [u64; COUNT.div_ceil(64)],
    ) -> Self {
        let mut words = [0; COUNT.div_ceil(64)];
        for (word, mut pending) in candidates.into_iter().enumerate() {
            while pending != 0 {
                let bit = pending.trailing_zeros() as usize;
                let index = word * 64 + bit;
                pending &= pending - 1;
                words[word] |= u64::from(values[index] != previous[index]) << bit;
            }
        }
        Self(words)
    }

    /// DSPの保存値を更新するための、64項目ずつの数値変更mask。
    #[inline]
    pub fn words(&self) -> [u64; COUNT.div_ceil(64)] {
        self.0
    }

    #[inline]
    pub fn contains(&self, index: usize) -> bool {
        self.0[index / 64] & (1 << (index % 64)) != 0
    }

    #[inline]
    pub fn any(&self, first: usize, end: usize) -> bool {
        let first_word = first / 64;
        let last_word = (end - 1) / 64;
        let low = u64::MAX << (first % 64);
        let high = u64::MAX >> (63 - (end - 1) % 64);
        if first_word == last_word {
            self.0[first_word] & low & high != 0
        } else {
            (self.0[first_word] & low | self.0[last_word] & high) != 0
                || self.0[first_word + 1..last_word]
                    .iter()
                    .any(|word| *word != 0)
        }
    }
}
