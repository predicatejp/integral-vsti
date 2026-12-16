// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! IAudioProcessorの処理設定、イベントとオートメーションの適用、音声出力。

use super::{Plugin, UNKNOWN, instance};
use crate::abi::*;
use crate::parameters;
use crate::parameters::automation::{AutomationMask, BlockAutomation};
use crate::synth::Synthesizer;
use crate::voice::Note;
use std::mem::MaybeUninit;
use std::sync::atomic::Ordering;

pub(super) static PROCESSOR: ProcessorVTable = ProcessorVTable {
    unknown: UNKNOWN,
    set_bus_arrangements,
    get_bus_arrangement,
    can_process_sample_size,
    get_latency_samples: latency_samples,
    setup_processing,
    set_processing,
    process,
    get_tail_samples,
};

pub(super) static CONTEXT_REQUIREMENTS: ContextRequirementsVTable = ContextRequirementsVTable {
    unknown: UNKNOWN,
    get_process_context_requirements: context_requirements,
};

unsafe extern "system" fn set_bus_arrangements(
    _: This,
    _: *mut u64,
    num_inputs: i32,
    outputs: *mut u64,
    num_outputs: i32,
) -> TResult {
    if num_inputs != 0 || num_outputs != 1 {
        return FALSE;
    }
    if outputs.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: outputsはnum_outputs個のSpeakerArrangementを含む。
    if unsafe { *outputs } == STEREO {
        OK
    } else {
        FALSE
    }
}

unsafe extern "system" fn get_bus_arrangement(
    _: This,
    direction: i32,
    index: i32,
    out: *mut u64,
) -> TResult {
    if direction != OUTPUT || index != 0 || out.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: outはSpeakerArrangementの書き込み領域。
    unsafe {
        out.write(STEREO);
    }
    OK
}

unsafe extern "system" fn can_process_sample_size(_: This, size: i32) -> TResult {
    if matches!(size, SAMPLE32 | SAMPLE64) {
        OK
    } else {
        FALSE
    }
}

unsafe extern "system" fn latency_samples(this: This) -> u32 {
    // SAFETY: 生存中のIAudioProcessor。音声状態へは触れない。
    unsafe { instance(this) }.latency.load(Ordering::Relaxed)
}

unsafe extern "system" fn context_requirements(_: This) -> u32 {
    NEED_TEMPO
}

unsafe extern "system" fn setup_processing(this: This, setup: *const ProcessSetup) -> TResult {
    if setup.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: setupは呼び出し中有効なProcessSetup。thisは生存中のInterface。
    let (plugin, setup) = unsafe { (instance(this), &*setup) };
    if !plugin.initialized.load(Ordering::Relaxed) {
        return NOT_INITIALIZED;
    }
    if plugin.active.load(Ordering::Relaxed) {
        return FALSE;
    }
    if !(0..=2).contains(&setup.process_mode)
        || !matches!(setup.symbolic_sample_size, SAMPLE32 | SAMPLE64)
        || setup.max_samples_per_block <= 0
        || !crate::filter::valid_sample_rate(setup.sample_rate)
    {
        return INVALID_ARGUMENT;
    }
    // SAFETY: setupProcessingは非アクティブ状態で呼ばれ、processと競合しない。
    if !unsafe { (*plugin.synth.get()).set_sample_rate(setup.sample_rate) } {
        return FALSE;
    }
    // SAFETY: setupProcessingは非アクティブ状態で直列化される。
    plugin.latency.store(
        unsafe { (*plugin.synth.get()).latency_samples() } as u32,
        Ordering::Relaxed,
    );
    plugin
        .max_samples
        .store(setup.max_samples_per_block, Ordering::Relaxed);
    plugin
        .sample_size
        .store(setup.symbolic_sample_size, Ordering::Relaxed);
    OK
}

unsafe extern "system" fn get_tail_samples(_: This) -> u32 {
    // フィルタのIIR残響をホストに途中で打ち切らせない。kInfiniteTailを保守的に返す。
    u32::MAX
}

unsafe extern "system" fn set_processing(this: This, state: u8) -> TResult {
    // SAFETY: thisは生存中のInterface。確保・解放・ロックは行わない。
    let plugin = unsafe { instance(this) };
    if !plugin.active.load(Ordering::Relaxed) {
        return NOT_INITIALIZED;
    }
    plugin.processing.store(state != 0, Ordering::Relaxed);
    if state == 0 {
        // SAFETY: setProcessing(false)は全process呼び出しの終了後に呼ばれる。
        unsafe { (*plugin.synth.get()).stop() };
        plugin.active_voices.store(0, Ordering::Relaxed);
        plugin.output_peak.store(0, Ordering::Relaxed);
    }
    OK
}

unsafe extern "system" fn process(this: This, data: *mut ProcessData) -> TResult {
    if data.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: dataは呼び出し中有効なProcessData。入れ子のバッファはホスト所有。
    let (plugin, data) = unsafe { (instance(this), &*data) };
    if data.num_samples < 0
        || data.num_inputs != 0
        || !(0..=1).contains(&data.num_outputs)
        || !matches!(data.symbolic_sample_size, SAMPLE32 | SAMPLE64)
    {
        return INVALID_ARGUMENT;
    }
    // 通常ブロックではatomicの読出しだけにし、要求がある場合だけ消費する。
    if plugin.reset_requested.load(Ordering::Relaxed)
        && plugin.reset_requested.swap(false, Ordering::Relaxed)
    {
        // SAFETY: processとDSPのライフサイクル処理はホストが直列化する。
        // 設定の共有は既存の経路を使い、このフラグは追加データを運ばない。
        unsafe { (*plugin.synth.get()).reset() };
        plugin.active_voices.store(0, Ordering::Relaxed);
        plugin.output_peak.store(0, Ordering::Relaxed);
    }
    if !data.process_context.is_null() {
        // SAFETY: ProcessContextはホストがこの呼び出し中所有する。未設定の任意フィールドを
        // 読まないよう、生ポインターからstateと有効フラグの立ったtempoだけを取得する。
        let context = data.process_context.cast::<ProcessContext>();
        if unsafe { (*context).state } & TEMPO_VALID != 0 {
            let tempo = unsafe { (*context).tempo };
            // SAFETY: processとsetup/停止はホストが直列化し、UIからDSP状態には触れない。
            unsafe { (*plugin.synth.get()).set_tempo(tempo) };
        }
    }
    // 停止中もゼロサンプルのパラメーターフラッシュは受理する。ノートは受け付けない。
    if !plugin.processing.load(Ordering::Relaxed) {
        if data.num_samples != 0 {
            return NOT_INITIALIZED;
        }
        let mut values = plugin.processor_parameters.snapshot();
        // SAFETY: ホストはprocessと処理設定・停止を直列化する。
        let synth = unsafe { &mut *plugin.synth.get() };
        // SAFETY: 変更キューはこの呼び出し中有効。
        let mut automation = unsafe { BlockAutomation::new(data, &values, synth.pitch_bend()) };
        let changes = &mut automation.points;
        synth.set_pitch_bend(changes[parameters::PITCH_BEND_INDEX].value_at(0));
        let loaded = changes[parameters::PROGRAM_INDEX].take_program_at(0);
        if loaded {
            values = parameters::sine_preset();
            for (point, &value) in changes.iter_mut().zip(&values) {
                point.reset_value(0, value);
            }
        }
        for (i, value) in values.iter_mut().enumerate() {
            *value = changes[i].value_at(0);
            // 無関係なパラメーターの状態復元を上書きしない。
            if loaded || automation.mask[i / 64] & (1 << (i % 64)) != 0 {
                plugin.processor_parameters.set(i, *value);
            }
        }
        return OK;
    }
    if data.num_samples > plugin.max_samples.load(Ordering::Relaxed)
        || data.symbolic_sample_size != plugin.sample_size.load(Ordering::Relaxed)
    {
        return INVALID_ARGUMENT;
    }
    // 出力がなくてもノートと時間を処理する。ゼロサンプル時はバッファを参照しない。
    let channels = if data.num_samples > 0
        && data.num_outputs > 0
        && plugin.output_active.load(Ordering::Relaxed)
    {
        if data.outputs.is_null() {
            return INVALID_ARGUMENT;
        }
        // SAFETY: ホスト所有のバス記述子と2個のチャンネルポインター。
        let bus = unsafe { &*data.outputs };
        if bus.num_channels != 2 || bus.channel_buffers.is_null() {
            return INVALID_ARGUMENT;
        }
        let channels = unsafe { [*bus.channel_buffers, *bus.channel_buffers.add(1)] };
        if channels.iter().any(|channel| channel.is_null()) {
            return INVALID_ARGUMENT;
        }
        Some(channels)
    } else {
        None
    };

    // process内のイベント・パラメーター読出しを含む音声処理に限定する。
    // 戻り時にはホストのMXCSRを復元し、ブロック外へFTZ/DAZを持ち越さない。
    let _float_mode = crate::float_mode::FloatMode::flush_subnormals();
    // SAFETY: 同一インスタンスのprocess（ゼロサンプルも含む）およびDSPを更新する
    // ライフサイクル呼び出しをホストが直列化する。ホストからの再入processは許されない。
    // synthの参照・ホストのイベントやバッファのポインターを呼び出し後へ保持しない。
    let synth = unsafe { &mut *plugin.synth.get() };
    let values = plugin.processor_parameters.snapshot();
    synth.set_parameters(&values);
    // 変更入力がないブロックは最初から全点消費後と同じ経路で生成する。
    let mut automation = (!data.input_parameter_changes.is_null()).then(|| {
        // SAFETY: 音色設定とProgramのカーソルはこのprocess中だけホストのキューを借用する。
        unsafe { BlockAutomation::new(data, &values, synth.pitch_bend()) }
    });
    let event_active = plugin.event_active.load(Ordering::Relaxed);
    if !event_active {
        synth.stop();
    }
    let mut peak = 0.0_f32;
    let mut cursor = 0;
    let mut nonzero = 0;
    if event_active && !data.input_events.is_null() {
        // SAFETY: inputEventsはホスト所有のIEventList。vtableの先頭はFUnknown。
        let table = unsafe { &**data.input_events.cast::<*const EventListVTable>() };
        let count = unsafe { (table.get_event_count)(data.input_events) };
        for index in 0..count {
            let mut event = MaybeUninit::<Event>::zeroed();
            // SAFETY: Event全体の出力領域を渡す。成功時だけ対応するunion variantを読む。
            if unsafe { (table.get_event)(data.input_events, index, event.as_mut_ptr()) } != OK {
                continue;
            }
            let event = unsafe { event.assume_init() };
            if event.bus_index != 0
                || !matches!(event.event_type, 0 | 1)
                || event.sample_offset < cursor
                || (data.num_samples == 0 && event.sample_offset != 0)
                || (data.num_samples > 0 && event.sample_offset >= data.num_samples)
            {
                continue;
            }
            // SAFETY: channelsは検証済みで、区間は0..num_samples内。
            nonzero |= unsafe {
                generate_samples(
                    plugin,
                    synth,
                    data,
                    channels,
                    cursor..event.sample_offset,
                    &mut automation,
                    &mut peak,
                )
            };
            cursor = event.sample_offset;
            if event.event_type == 0 {
                let note = unsafe { event.payload.note_on };
                synth.note_on(
                    Note {
                        id: note.note_id,
                        channel: note.channel,
                        pitch: note.pitch,
                    },
                    note.tuning,
                    note.velocity,
                );
            } else {
                let note = unsafe { event.payload.note_off };
                synth.note_off(Note {
                    id: note.note_id,
                    channel: note.channel,
                    pitch: note.pitch,
                });
            }
        }
    }
    // SAFETY: 最後のイベントからブロック末尾まで。バッファがなくても位相を進める。
    nonzero |= unsafe {
        generate_samples(
            plugin,
            synth,
            data,
            channels,
            cursor..data.num_samples,
            &mut automation,
            &mut peak,
        )
    };
    plugin
        .active_voices
        .store(synth.active_voice_count(), Ordering::Relaxed);
    if data.num_samples > 0 {
        // 非負f32はビット順と数値順が一致する。短いブロックのピークもGUIの読出しまで保持。
        plugin
            .output_peak
            .fetch_max(peak.to_bits(), Ordering::Relaxed);
    }
    if channels.is_some() {
        // SAFETY: channelsがSomeのときは有効な出力バスが存在する。
        unsafe { (*data.outputs).silence_flags = STEREO & !nonzero };
    }
    OK
}

// SAFETY契約: channelsの各要素はnum_samples個の書き込み領域。rangeは範囲内。
// automationはこのprocessから借用し、
// これまでの区間と順に処理する。同時刻の変更をすべて適用してからノートを処理する。
unsafe fn generate_samples(
    plugin: &Plugin,
    synth: &mut Synthesizer,
    data: &ProcessData,
    channels: Option<[This; 2]>,
    range: std::ops::Range<i32>,
    automation: &mut Option<BlockAutomation<'_>>,
    peak: &mut f32,
) -> u64 {
    // バッファの有無と精度は区間ごとに選び、サンプルループ内では分岐しない。
    let nonzero = match channels {
        Some(channels) if data.symbolic_sample_size == SAMPLE32 => {
            generate_output_samples(
                plugin,
                synth,
                automation,
                range.clone(),
                |offset, sample| {
                    let sample = sample.map(|value| value as f32);
                    *peak = (*peak).max(sample[0].abs()).max(sample[1].abs());
                    for (channel, sample) in channels.into_iter().zip(sample) {
                        // SAFETY: 呼び出し元で検証済み。左右が同じ領域でも順に書き込む。
                        unsafe { channel.cast::<f32>().add(offset).write(sample) };
                    }
                    u64::from(sample[0] != 0.0) | (u64::from(sample[1] != 0.0) << 1)
                },
            )
        }
        Some(channels) => {
            generate_output_samples(
                plugin,
                synth,
                automation,
                range.clone(),
                |offset, sample| {
                    *peak = (*peak).max(sample[0].abs().max(sample[1].abs()) as f32);
                    for (channel, sample) in channels.into_iter().zip(sample) {
                        // SAFETY: 呼び出し元で検証済み。排他的sliceは作らない。
                        unsafe { channel.cast::<f64>().add(offset).write(sample) };
                    }
                    u64::from(sample[0] != 0.0) | (u64::from(sample[1] != 0.0) << 1)
                },
            )
        }
        None => generate_output_samples(plugin, synth, automation, range.clone(), |_, _| 0),
    };
    // ノートと同位置のパラメーターを先に適用。0サンプルフラッシュもここを通る。
    if (range.end < data.num_samples || data.num_samples == 0)
        && let Some(automation) = automation
    {
        let mut values = synth.parameters();
        apply_parameters(plugin, synth, automation, range.end, &mut values);
    }
    nonzero
}

/// 最後の変更点を処理した後はノート境界まで一括生成する。
fn generate_output_samples(
    plugin: &Plugin,
    synth: &mut Synthesizer,
    automation: &mut Option<BlockAutomation<'_>>,
    mut range: std::ops::Range<i32>,
    mut write: impl FnMut(usize, [f64; 2]) -> u64,
) -> u64 {
    const PITCH_ONLY: AutomationMask = {
        let mut mask = [0; parameters::HOST_COUNT.div_ceil(64)];
        mask[parameters::PITCH_BEND_INDEX / 64] = 1 << (parameters::PITCH_BEND_INDEX % 64);
        mask
    };
    let mut nonzero = 0;
    let mut values = None;
    let mut samples = [[0.0; 2]; 32];
    while !range.is_empty() {
        let mut end = range.end;
        if let Some(block) = automation {
            end = end.min(block.buffered_end());
            if range.start >= end {
                *automation = None;
                continue;
            }
            if block.mask == PITCH_ONLY {
                // Pitch Bendだけの区間は、音色設定の複製・比較を必要としない。
                let bend = &mut block.points[parameters::PITCH_BEND_INDEX];
                for offset in range.start..end {
                    synth.set_pitch_bend(bend.value_at(offset));
                    nonzero |= write(offset as usize, synth.generate_sample());
                }
                range.start = end;
                continue;
            }
            if end - range.start == 1
                || parameters::ParameterChanges::automation_affects_voices(block.mask)
            {
                let values = values.get_or_insert_with(|| synth.parameters());
                for offset in range.start..end {
                    apply_parameters(plugin, synth, block, offset, values);
                    nonzero |= write(offset as usize, synth.generate_sample());
                }
                range.start = end;
                continue;
            }
        }

        // 後段だけの変更中も、次のノートを越えずにVoiceをまとめて合成する。
        for start in (range.start..end).step_by(samples.len()) {
            let count = (end - start).min(samples.len() as i32) as usize;
            let chunk = &mut samples[..count];
            if let Some(block) = automation {
                let values = values.get_or_insert_with(|| synth.parameters());
                synth.generate_post_mix_samples(chunk, |synth, offset| {
                    apply_parameters(plugin, synth, block, start + offset as i32, values);
                });
            } else {
                synth.generate_samples(chunk);
            }
            for (offset, &sample) in chunk.iter().enumerate() {
                nonzero |= write(start as usize + offset, sample);
            }
        }
        range.start = end;
    }
    nonzero
}

fn apply_parameters(
    plugin: &Plugin,
    synth: &mut Synthesizer,
    automation: &mut BlockAutomation<'_>,
    offset: i32,
    values: &mut [f64; parameters::COUNT],
) {
    let changes = &mut automation.points;
    let automated = automation.mask;
    let loaded =
        automated[parameters::PROGRAM_INDEX / 64] & (1 << (parameters::PROGRAM_INDEX % 64)) != 0
            && changes[parameters::PROGRAM_INDEX].take_program_at(offset);
    if loaded {
        *values = parameters::sine_preset();
        for (change, value) in changes.iter_mut().zip(*values) {
            change.reset_value(offset, value);
        }
    }
    let mut controls = automated;
    controls[parameters::PROGRAM_INDEX / 64] &= !(1 << (parameters::PROGRAM_INDEX % 64));
    if controls[parameters::PITCH_BEND_INDEX / 64] & (1 << (parameters::PITCH_BEND_INDEX % 64)) != 0
    {
        synth.set_pitch_bend(changes[parameters::PITCH_BEND_INDEX].value_at(offset));
        controls[parameters::PITCH_BEND_INDEX / 64] &= !(1 << (parameters::PITCH_BEND_INDEX % 64));
    }
    for (word, mut pending) in controls.into_iter().enumerate() {
        while pending != 0 {
            let i = word * 64 + pending.trailing_zeros() as usize;
            pending &= pending - 1;
            values[i] = changes[i].value_at(offset);
        }
    }
    let changed = if loaded {
        synth.set_parameters(values)
    } else {
        synth.set_automated_parameters(values, controls)
    };
    if loaded {
        plugin.processor_parameters.store(*values);
    } else if changed {
        for (word, mut pending) in controls.into_iter().enumerate() {
            while pending != 0 {
                let i = word * 64 + pending.trailing_zeros() as usize;
                pending &= pending - 1;
                plugin.processor_parameters.set(i, values[i]);
            }
        }
    }
}
