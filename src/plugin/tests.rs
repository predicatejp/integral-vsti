// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! VST3の初期値と出力メーターの検証。

use super::*;
use super::{component::COMPONENT, controller::CONTROLLER, processor::PROCESSOR};
use crate::parameters::NAMES;
use crate::voice::Note;

#[test]
fn parameter_defaults_match_the_initial_processor_and_controller_state() {
    // SAFETY: 所有するインスタンスを単一スレッドで操作し、成功した出力だけを読む。
    unsafe {
        let mut controller = ptr::null_mut();
        assert_eq!(create(&CONTROLLER_IID, &mut controller), OK);
        assert_eq!(initialize(controller, controller), OK);
        let plugin = instance(controller);
        let initial = (*plugin.synth.get()).parameters();
        assert_eq!(plugin.processor_parameters.snapshot(), initial);
        assert_eq!(plugin.controller_parameters.snapshot(), initial);
        for (i, value) in initial.into_iter().enumerate() {
            let mut info = std::mem::MaybeUninit::uninit();
            assert_eq!(
                (CONTROLLER.get_parameter_info)(controller, i as i32, info.as_mut_ptr()),
                OK
            );
            let info = info.assume_init();
            assert_eq!(info.id, IDS[i]);
            assert_eq!(info.default_normalized_value, value, "{}", NAMES[i]);
        }
        assert_eq!(terminate(controller), OK);
        assert_eq!(release(controller), 0);
    }
}

#[test]
fn output_peak_matches_master_output_and_holds_until_consumed() {
    // SAFETY: このテストは全ABI呼出しを直列化し、バッファと所有参照を保持する。
    unsafe {
        let mut component = ptr::null_mut();
        assert_eq!(create(&COMPONENT_IID, &mut component), OK);
        assert_eq!(initialize(component, component), OK);
        let setup = ProcessSetup {
            process_mode: 0,
            symbolic_sample_size: SAMPLE64,
            max_samples_per_block: 64,
            sample_rate: 48000.0,
        };
        assert_eq!((PROCESSOR.setup_processing)(component, &setup), OK);
        assert_eq!((COMPONENT.activate_bus)(component, AUDIO, OUTPUT, 0, 1), OK);
        assert_eq!((COMPONENT.set_active)(component, 1), OK);
        assert_eq!((PROCESSOR.set_processing)(component, 1), OK);
        let plugin = instance(component);
        let mut values = parameters::sine_preset();
        values[13] = parameters::to_normalized(13, -12.0);
        values[21] = parameters::to_normalized(21, 100.0);
        plugin.processor_parameters.store(values);
        let synth = &mut *plugin.synth.get();
        synth.set_parameters(&values);
        synth.note_on(
            Note {
                id: 1,
                channel: 0,
                pitch: 69,
            },
            0.0,
            1.0,
        );
        let mut left = [0.0_f64; 64];
        let mut right = [0.0_f64; 64];
        let mut channels = [left.as_mut_ptr().cast(), right.as_mut_ptr().cast()];
        let mut bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: channels.as_mut_ptr(),
        };
        let mut data: ProcessData = std::mem::zeroed();
        data.symbolic_sample_size = SAMPLE64;
        data.num_samples = 64;
        data.num_outputs = 1;
        data.outputs = &mut bus;
        for _ in 0..(PROCESSOR.get_latency_samples)(component) / 64 + 1 {
            assert_eq!((PROCESSOR.process)(component, &mut data), OK);
        }
        plugin.output_peak.store(0, Ordering::Relaxed);
        assert_eq!((PROCESSOR.process)(component, &mut data), OK);
        assert!(left.iter().all(|&v| v.abs() < 1e-15));
        let expected = right.iter().fold(0.0_f64, |p, v| p.max(v.abs())) as f32;
        assert!(expected > 0.1 && expected < 0.3);
        values[13] = parameters::to_normalized(13, f64::NEG_INFINITY);
        plugin.processor_parameters.store(values);
        assert_eq!((PROCESSOR.process)(component, &mut data), OK);
        data.num_samples = 0;
        assert_eq!((PROCESSOR.process)(component, &mut data), OK);
        assert_eq!(
            f32::from_bits(plugin.output_peak.swap(0, Ordering::Relaxed)),
            expected
        );
        data.num_samples = 64;
        assert_eq!((PROCESSOR.process)(component, &mut data), OK);
        assert_eq!(plugin.output_peak.load(Ordering::Relaxed), 0);
        plugin.processor_parameters.store(parameters::sine_preset());
        assert_eq!((PROCESSOR.process)(component, &mut data), OK);
        assert!(plugin.output_peak.load(Ordering::Relaxed) > 0);
        plugin.reset_requested.store(true, Ordering::Relaxed);
        data.num_samples = 0;
        assert_eq!((PROCESSOR.process)(component, &mut data), OK);
        assert!(!plugin.reset_requested.load(Ordering::Relaxed));
        assert_eq!(plugin.output_peak.load(Ordering::Relaxed), 0);
        assert_eq!(plugin.active_voices.load(Ordering::Relaxed), 0);
        assert_eq!(
            plugin.processor_parameters.snapshot(),
            parameters::sine_preset()
        );
        data.num_samples = 64;
        assert_eq!((PROCESSOR.process)(component, &mut data), OK);
        assert_eq!(left, [0.0; 64]);
        assert_eq!(right, [0.0; 64]);
        assert_eq!((PROCESSOR.set_processing)(component, 0), OK);
        assert_eq!(plugin.output_peak.load(Ordering::Relaxed), 0);
        plugin.reset_requested.store(true, Ordering::Relaxed);
        data.num_samples = 0;
        assert_eq!((PROCESSOR.process)(component, &mut data), OK);
        assert!(!plugin.reset_requested.load(Ordering::Relaxed));
        assert_eq!((COMPONENT.set_active)(component, 0), OK);
        assert_eq!(terminate(component), OK);
        assert_eq!(release(component), 0);
    }
}
