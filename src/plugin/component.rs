// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! IComponentのバス構成・有効化と音色の保存・復元。

use super::{UNKNOWN, initialize, instance, terminate};
use crate::abi::*;
use crate::parameters;
use std::sync::atomic::Ordering;

pub(super) static COMPONENT: ComponentVTable = ComponentVTable {
    unknown: UNKNOWN,
    initialize,
    terminate,
    get_controller_class_id: controller_id,
    set_io_mode,
    get_bus_count: bus_count,
    get_bus_info: bus_info,
    get_routing_info: routing_info,
    activate_bus,
    set_active,
    set_state: set_processor_state,
    get_state: get_processor_state,
};

unsafe extern "system" fn controller_id(_: This, out: *mut Tuid) -> TResult {
    if out.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: outは16バイトの書き込み領域。Controllerは同一オブジェクトのqueryで提供する。
    unsafe {
        out.write([0; 16]);
    }
    FALSE
}

unsafe extern "system" fn set_io_mode(_: This, mode: i32) -> TResult {
    if (0..=2).contains(&mode) {
        OK
    } else {
        INVALID_ARGUMENT
    }
}

fn has_bus(media: i32, direction: i32) -> bool {
    matches!((media, direction), (AUDIO, OUTPUT) | (EVENT, INPUT))
}

unsafe extern "system" fn bus_count(_: This, media: i32, direction: i32) -> i32 {
    i32::from(has_bus(media, direction))
}

unsafe extern "system" fn bus_info(
    _: This,
    media: i32,
    direction: i32,
    index: i32,
    out: *mut BusInfo,
) -> TResult {
    if out.is_null() || index != 0 || !has_bus(media, direction) {
        return INVALID_ARGUMENT;
    }
    // SAFETY: outはBusInfoの書き込み領域。バス構成は固定。
    unsafe {
        out.write(BusInfo {
            media_type: media,
            direction,
            channel_count: if media == AUDIO { 2 } else { 16 },
            name: utf16(if media == AUDIO {
                "Stereo Out"
            } else {
                "Event In"
            }),
            bus_type: 0,
            flags: 1,
        });
    }
    OK
}

unsafe extern "system" fn routing_info(
    _: This,
    _: *mut RoutingInfo,
    _: *mut RoutingInfo,
) -> TResult {
    NOT_IMPLEMENTED
}

unsafe extern "system" fn activate_bus(
    this: This,
    media: i32,
    direction: i32,
    index: i32,
    state: u8,
) -> TResult {
    if index != 0 || !has_bus(media, direction) {
        return INVALID_ARGUMENT;
    }
    if media == AUDIO {
        // SAFETY: thisは生存中のInterface。
        unsafe { instance(this) }
            .output_active
            .store(state != 0, Ordering::Relaxed);
    } else {
        // SAFETY: thisは生存中のInterface。DSPへの反映はprocess内で行う。
        unsafe { instance(this) }
            .event_active
            .store(state != 0, Ordering::Relaxed);
    }
    OK
}

unsafe extern "system" fn set_active(this: This, state: u8) -> TResult {
    // SAFETY: thisは生存中のInterface。状態遷移はホストが直列化する。
    let plugin = unsafe { instance(this) };
    if !plugin.initialized.load(Ordering::Relaxed) {
        return NOT_INITIALIZED;
    }
    let state = state != 0;
    // 既に同じ有効状態でも成功とする。終了時の重複した無効化も安全に扱う。
    plugin.active.store(state, Ordering::Relaxed);
    if !state {
        plugin.processing.store(false, Ordering::Relaxed);
        // SAFETY: setActive(false)はprocessの終了後に呼ばれる。
        unsafe { (*plugin.synth.get()).stop() };
        plugin.active_voices.store(0, Ordering::Relaxed);
        plugin.output_peak.store(0, Ordering::Relaxed);
    }
    OK
}

unsafe extern "system" fn set_processor_state(this: This, stream: This) -> TResult {
    // SAFETY: ホストのストリームを検証し、成功時だけatomicへ反映する。
    match unsafe { parameters::state::read_state(stream) } {
        Ok(values) => {
            // SAFETY: thisは生存中のComponentインターフェース。
            let plugin = unsafe { instance(this) };
            plugin.processor_parameters.store(values);
            // ComponentとControllerは同一インスタンス。追加のsetComponentState呼び出しに
            // 依存せず表示も復元する。atomicの更新だけで、ホストへの編集通知は送らない。
            plugin.controller_parameters.store(values);
            OK
        }
        Err(status) => status,
    }
}

unsafe extern "system" fn get_processor_state(this: This, stream: This) -> TResult {
    // SAFETY: thisとstreamは生存中。DSPを借用せずatomicの値を保存する。
    unsafe {
        parameters::state::write_state(stream, instance(this).processor_parameters.snapshot())
    }
}
