// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! IEditControllerのパラメーター操作・表示とIMidiMappingのピッチベンド割り当て。

use super::{UNKNOWN, initialize, instance, programs, terminate};
use crate::abi::*;
use crate::host::HostRef;
use crate::parameters::{self, IDS, NAMES};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::Ordering;

// eguiとホストのパラメーター操作が同じVST3パラメーターを扱う。
pub(super) static CONTROLLER: ControllerVTable = ControllerVTable {
    unknown: UNKNOWN,
    initialize,
    terminate,
    set_component_state: set_controller_component_state,
    set_state: empty_state,
    get_state: empty_state,
    get_parameter_count: parameter_count,
    get_parameter_info: parameter_info,
    get_param_string_by_value: parameter_string,
    get_param_value_by_string: parameter_value,
    normalized_param_to_plain: normalized_to_plain,
    plain_param_to_normalized: plain_to_normalized,
    get_param_normalized: parameter_normalized,
    set_param_normalized: set_parameter,
    set_component_handler,
    create_view,
};

pub(super) static MIDI_MAPPING: MidiMappingVTable = MidiMappingVTable {
    unknown: UNKNOWN,
    get_midi_controller_assignment: midi_assignment,
};

unsafe extern "system" fn empty_state(_: This, stream: This) -> TResult {
    // Controller固有の設定はなく、空の状態として成功する。streamは保持しない。
    if stream.is_null() {
        INVALID_ARGUMENT
    } else {
        OK
    }
}

unsafe extern "system" fn set_controller_component_state(this: This, stream: This) -> TResult {
    // SAFETY: ホストの状態を検証し、表示だけへ適用する。編集通知は送らない。
    match unsafe { parameters::state::read_state(stream) } {
        Ok(values) => {
            unsafe { instance(this) }
                .controller_parameters
                .store(values);
            OK
        }
        Err(status) => status,
    }
}

unsafe extern "system" fn midi_assignment(
    _: This,
    bus: i32,
    channel: i16,
    controller: i16,
    out: *mut u32,
) -> TResult {
    if out.is_null() {
        return INVALID_ARGUMENT;
    }
    if bus != 0 || !(0..16).contains(&channel) || controller != 129 {
        // kPitchBend
        return FALSE;
    }
    // SAFETY: outはホストが渡したParamIDの出力領域。全チャンネルを共通ベンドへ割り当てる。
    unsafe {
        out.write(parameters::PITCH_BEND_ID);
    }
    OK
}

unsafe extern "system" fn parameter_count(_: This) -> i32 {
    parameters::HOST_COUNT as i32
}

unsafe extern "system" fn parameter_info(_: This, index: i32, out: *mut ParameterInfo) -> TResult {
    if index == parameters::PITCH_BEND_INDEX as i32 && !out.is_null() {
        // SAFETY: outはホストのParameterInfo書き込み領域。
        unsafe {
            out.write(ParameterInfo {
                id: parameters::PITCH_BEND_ID,
                title: utf16("Pitch Bend"),
                short_title: utf16("Bend"),
                units: [0; 128],
                step_count: 0,
                default_normalized_value: 0.5,
                unit_id: 0,
                flags: 1,
            });
        }
        return OK;
    }
    if index == parameters::PROGRAM_INDEX as i32 && !out.is_null() {
        // SAFETY: outはホストのParameterInfo書き込み領域。
        unsafe {
            out.write(ParameterInfo {
                id: parameters::PROGRAM_ID,
                title: utf16("Program"),
                short_title: utf16("Program"),
                units: [0; 128],
                step_count: 0, // 1音色なのでprogramCount - 1 = 0。
                default_normalized_value: 0.0,
                unit_id: 0,
                flags: (1 << 3) | (1 << 15), // kIsList | kIsProgramChange
            });
        }
        return OK;
    }
    if !(0..IDS.len() as i32).contains(&index) || out.is_null() {
        return INVALID_ARGUMENT;
    }
    let i = index as usize;
    let choices = parameters::choices(i);
    // SAFETY: outはホストの書き込み領域。
    unsafe {
        out.write(ParameterInfo {
            id: IDS[i],
            title: utf16(NAMES[i]),
            short_title: utf16(NAMES[i]),
            units: utf16(parameters::unit(i)),
            step_count: if choices.is_empty() {
                match i {
                    6 | 8 => parameters::max_tick(i) as i32,
                    _ => 0,
                }
            } else {
                (choices.len() - 1) as i32
            },
            default_normalized_value: parameters::default_normalized(i),
            unit_id: 0,
            flags: if !choices.is_empty() { 1 | (1 << 3) } else { 1 },
        });
    }
    OK
}
fn value_index(id: u32) -> Option<usize> {
    if id == parameters::PITCH_BEND_ID {
        Some(parameters::PITCH_BEND_INDEX)
    } else {
        parameters::index(id)
    }
}

unsafe extern "system" fn parameter_string(_: This, id: u32, value: f64, out: *mut u16) -> TResult {
    if id == parameters::PROGRAM_ID && (0.0..=1.0).contains(&value) {
        // SAFETY: outはnullまたはホストのString128。
        return unsafe { programs::program_name(ptr::null_mut(), 0, 0, out) };
    }
    let Some(i) = value_index(id) else {
        return INVALID_ARGUMENT;
    };
    if out.is_null() || !(0.0..=1.0).contains(&value) {
        return INVALID_ARGUMENT;
    }
    let names = parameters::choices(i);
    let text = if !names.is_empty() {
        names[parameters::to_plain(i, value) as usize].to_owned()
    } else if parameters::is_volume(i) && value == 0.0 {
        "−∞".to_owned()
    } else if matches!(i, 6 | 8) {
        format!("{:.0}", parameters::to_plain(i, value))
    } else {
        format!("{:.3}", parameters::to_plain(i, value))
    };
    let text: [u16; 128] = utf16(&text);
    // SAFETY: ホストのString128へコピーする。文字列操作はUIスレッドに限定。
    unsafe {
        ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    }
    OK
}

unsafe extern "system" fn parameter_value(
    _: This,
    id: u32,
    text: *mut u16,
    out: *mut f64,
) -> TResult {
    if text.is_null() || out.is_null() {
        return INVALID_ARGUMENT;
    }
    let mut buffer = [0; 128];
    let mut length = 0;
    for (offset, slot) in buffer.iter_mut().enumerate() {
        // SAFETY: NUL終端のホスト文字列。NULで停止し、最大128文字に制限する。
        let ch = unsafe { *text.add(offset) };
        if ch == 0 {
            break;
        }
        *slot = ch;
        length += 1;
    }
    let Ok(text) = String::from_utf16(&buffer[..length]) else {
        return INVALID_ARGUMENT;
    };
    if id == parameters::PROGRAM_ID && text == parameters::PROGRAM_NAME {
        // SAFETY: outは検証済みの書き込み領域。
        unsafe { out.write(0.0) };
        return OK;
    }
    let Some(i) = value_index(id) else {
        return INVALID_ARGUMENT;
    };
    let names = parameters::choices(i);
    let plain = if !names.is_empty() {
        names
            .iter()
            .position(|&name| name == text)
            .map(|v| v as f64)
    } else if parameters::is_volume(i) && matches!(text.trim(), "−∞" | "-∞" | "-inf") {
        Some(f64::NEG_INFINITY)
    } else {
        text.trim().parse::<f64>().ok()
    };
    let Some(plain) = plain.filter(|&v| parameters::valid_plain(i, v)) else {
        return INVALID_ARGUMENT;
    };
    // SAFETY: outは正規化値の書き込み領域。
    unsafe {
        out.write(parameters::to_normalized(i, plain));
    }
    OK
}

unsafe extern "system" fn normalized_to_plain(_: This, id: u32, value: f64) -> f64 {
    if !(0.0..=1.0).contains(&value) {
        return 0.0;
    }
    value_index(id).map_or(0.0, |i| parameters::to_plain(i, value))
}

unsafe extern "system" fn plain_to_normalized(_: This, id: u32, value: f64) -> f64 {
    value_index(id)
        .filter(|&i| parameters::valid_plain(i, value))
        .map_or(0.0, |i| parameters::to_normalized(i, value))
}

unsafe extern "system" fn parameter_normalized(this: This, id: u32) -> f64 {
    if id == parameters::PITCH_BEND_ID {
        // SAFETY: Controllerのatomicだけを読む。
        return f64::from_bits(
            unsafe { instance(this) }
                .controller_pitch_bend
                .load(Ordering::Relaxed),
        );
    }
    // SAFETY: thisは生存中。Controllerのatomicだけを読む。
    parameters::index(id).map_or(0.0, |i| {
        unsafe { instance(this) }.controller_parameters.get(i)
    })
}

unsafe extern "system" fn set_parameter(this: This, id: u32, value: f64) -> TResult {
    if id == parameters::PITCH_BEND_ID {
        if !(0.0..=1.0).contains(&value) {
            return INVALID_ARGUMENT;
        }
        // SAFETY: Controllerのatomicのみ更新し、DSP配送はホストへ任せる。
        unsafe { instance(this) }
            .controller_pitch_bend
            .store(value.to_bits(), Ordering::Relaxed);
        return OK;
    }
    if id == parameters::PROGRAM_ID && (0.0..=1.0).contains(&value) {
        // SAFETY: ホストUIスレッド上のController。DSPにはホストのProgramキューで配送する。
        let plugin = unsafe { instance(this) };
        plugin
            .controller_parameters
            .store(parameters::sine_preset());
        let handler = plugin.component_handler.borrow().clone();
        if let Some(handler) = handler {
            let p = handler.as_ptr();
            // SAFETY: 所有参照を保持し、再入するホスト呼び出し中はRefCellを借用しない。
            unsafe {
                let table = &**p.cast::<*const ComponentHandlerVTable>();
                (table.restart_component)(p, 1 << 2); // kParamValuesChanged
            }
        }
        return OK;
    }
    let Some(i) = parameters::index(id) else {
        return INVALID_ARGUMENT;
    };
    if !(0.0..=1.0).contains(&value) {
        return INVALID_ARGUMENT;
    }
    // SAFETY: thisは生存中。DSPへの配送はホストのVST3キューに任せる。
    unsafe { instance(this) }
        .controller_parameters
        .set(i, value);
    OK
}

unsafe extern "system" fn set_component_handler(this: This, handler: This) -> TResult {
    // SAFETY: UIスレッドの呼び出し。新しい所有参照を取ってから古い参照を解放する。
    let plugin = unsafe { instance(this) };
    let new_handler = unsafe { HostRef::retain(handler) };
    let old = plugin.component_handler.replace(new_handler);
    drop(old); // ホストへ戻る間RefCellの借用を保持しない。
    OK
}

unsafe extern "system" fn create_view(this: This, name: *const u8) -> This {
    // SAFETY: nameはnullまたはNUL終端文字列。標準のeditorだけを提供する。
    if name.is_null() || unsafe { std::ffi::CStr::from_ptr(name.cast()) }.to_bytes() != b"editor" {
        return ptr::null_mut();
    }
    // SAFETY: thisは生存中のController。Viewが独立した所有参照を取る。
    unsafe {
        let plugin = instance(this);
        crate::gui::create(
            this,
            Arc::clone(&plugin.controller_parameters),
            Arc::clone(&plugin.active_voices),
            Arc::clone(&plugin.output_peak),
            Arc::clone(&plugin.reset_requested),
        )
    }
}
