// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! 正規化された音色パラメーターから各 DSP の設定を組み立てる。

use super::{CLIPPER_TYPES, COUNT, DELAY_STEREO_MODES, EFFECT_SLOTS, plain_for, to_plain};
use crate::distortion::DistortionParameters;
use crate::envelope::EnvelopeParameters;

pub fn eq(values: &[f64; COUNT]) -> crate::eq::EqParameters {
    crate::eq::EqParameters {
        enabled: to_plain(34, values[34]) != 0.0,
        frequencies_hz: [35, 37, 40].map(|i| to_plain(i, values[i])),
        gains_db: [36, 38, 41].map(|i| to_plain(i, values[i])),
        mid_q: to_plain(39, values[39]),
    }
}

pub fn distortion(values: &[f64; COUNT], slot: usize) -> DistortionParameters {
    let [_, clipper, gain, mix, ..] = EFFECT_SLOTS[slot];
    DistortionParameters {
        clipper: CLIPPER_TYPES[plain_for::<31>(values[clipper]) as usize],
        gain: 10.0_f64.powf(plain_for::<32>(values[gain]) / 20.0),
        mix: values[mix],
    }
}

pub fn delay(values: &[f64; COUNT], slot: usize) -> crate::delay::DelayParameters {
    let [_, _, _, _, beat, feedback, mix, stereo, ..] = EFFECT_SLOTS[slot];
    crate::delay::DelayParameters {
        division: plain_for::<51>(values[beat]) as usize,
        stereo: DELAY_STEREO_MODES[plain_for::<60>(values[stereo]) as usize],
        feedback: values[feedback],
        mix: values[mix],
    }
}

pub fn reverb(values: &[f64; COUNT], slot: usize) -> crate::reverb::ReverbParameters {
    let [_, _, _, _, _, _, _, _, decay, damping, size, mix, ..] = EFFECT_SLOTS[slot];
    crate::reverb::ReverbParameters {
        decay_seconds: plain_for::<63>(values[decay]),
        damping_hz: plain_for::<64>(values[damping]),
        size: plain_for::<65>(values[size]) / 100.0,
        mix: values[mix],
    }
}

pub fn chorus(values: &[f64; COUNT], slot: usize) -> crate::chorus::ChorusParameters {
    let [time, depth, rate, detune, feedback, mix] =
        [12, 13, 14, 15, 16, 17].map(|i| EFFECT_SLOTS[slot][i]);
    crate::chorus::ChorusParameters {
        time_ms: plain_for::<75>(values[time]),
        depth_ms: plain_for::<76>(values[depth]),
        rate_hz: plain_for::<77>(values[rate]),
        detune: plain_for::<78>(values[detune]),
        feedback: plain_for::<79>(values[feedback]) / 100.0,
        mix: values[mix],
    }
}

pub fn phaser(values: &[f64; COUNT], slot: usize) -> crate::phaser::PhaserParameters {
    let [center, depth, rate, feedback, mix] = [18, 19, 20, 21, 22].map(|i| EFFECT_SLOTS[slot][i]);
    crate::phaser::PhaserParameters {
        center_hz: plain_for::<93>(values[center]),
        depth_cents: plain_for::<94>(values[depth]),
        rate_hz: plain_for::<95>(values[rate]),
        feedback: plain_for::<96>(values[feedback]) / 100.0,
        mix: values[mix],
    }
}

pub fn compressor(values: &[f64; COUNT], slot: usize) -> crate::compressor::CompressorParameters {
    let [.., threshold, ratio, attack, release, knee, makeup, mix] = EFFECT_SLOTS[slot];
    crate::compressor::CompressorParameters {
        threshold_db: plain_for::<109>(values[threshold]),
        ratio: plain_for::<110>(values[ratio]),
        attack_ms: plain_for::<111>(values[attack]),
        release_ms: plain_for::<112>(values[release]),
        knee_db: plain_for::<113>(values[knee]),
        makeup_db: plain_for::<114>(values[makeup]),
        mix: values[mix],
    }
}

pub fn envelope(values: &[f64; COUNT], first: usize) -> EnvelopeParameters {
    EnvelopeParameters {
        attack_ms: to_plain(first, values[first]),
        hold_ms: to_plain(first + 1, values[first + 1]),
        decay_ms: to_plain(first + 2, values[first + 2]),
        sustain: values[first + 3],
        release_ms: to_plain(first + 4, values[first + 4]),
    }
}
