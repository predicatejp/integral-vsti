// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only

//! VST3インターフェースの所有・寿命管理とGUIからホストへの編集通知。

use crate::abi::*;
use crate::host::HostRef;
use crate::parameters::{self, IDS, SharedParameters};
use crate::synth::Synthesizer;

use std::cell::{RefCell, UnsafeCell};
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

mod component;
mod controller;
mod processor;
mod programs;
#[cfg(test)]
mod tests;

// vtableポインターを先頭に置く。ownerはホストに見えない内部データ。
#[repr(C)]
struct Interface {
    /// 対応するVST3インターフェースの関数表。ホストが参照するため先頭に配置する。
    vtable: *const c_void,
    /// このInterfaceを埋め込んでいるPluginへの非所有ポインター。最後のreleaseまで有効。
    owner: *mut Plugin,
}

struct Plugin {
    /// バス構成・初期化・状態保存を提供するIComponentの公開口。
    component: Interface,
    /// 処理設定と波形生成を提供するIAudioProcessorの公開口。
    processor: Interface,
    /// パラメーター照会等を提供するIEditControllerの公開口。独立インスタンスは持たない。
    controller: Interface,
    /// 必要なホストの時間情報を返すIProcessContextRequirementsの公開口。
    context_requirements: Interface,
    /// ルートユニットと内蔵プログラム一覧を提供するIUnitInfo。
    unit_info: Interface,
    /// ホストのピッチベンドをVST3パラメーターへ割り当てるIMidiMapping。
    midi_mapping: Interface,
    /// Controller上のピッチベンド受信値。DSPへの配送はホストの変更キューを使う。
    controller_pitch_bend: AtomicU64,
    /// 全インターフェースで共有する所有参照数。0になったときPlugin全体を破棄する。
    refs: AtomicU32,
    /// initializeが成功してからterminateまでtrueとなる初期化状態。
    initialized: AtomicBool,
    /// setActiveで設定される音源インスタンスの有効状態。
    active: AtomicBool,
    /// setProcessingで設定される音声処理状態。falseの間は正のサンプル数を処理しない。
    processing: AtomicBool,
    /// 音声出力バス0の有効状態。falseの間は出力バッファへ書き込まない。
    output_active: AtomicBool,
    /// イベント入力バス0の有効状態。falseならprocessで消音し、イベントを受け付けない。
    /// initialize時は互換性のためtrueとし、その後はactivateBusの明示的な指定に従う。
    event_active: AtomicBool,
    /// DSPへ適用済み、またはsetStateから次のprocessへ渡す音色パラメーター。保存時にもatomicで読む。
    processor_parameters: SharedParameters,
    /// Controllerが表示する音色パラメーター。ホストの値通知とComponentの状態復元で更新する。
    controller_parameters: Arc<SharedParameters>,
    /// 音声ブロック末尾の発音数。GUIはこのatomicだけを読み、DSP状態に触れない。
    active_voices: Arc<AtomicU32>,
    /// GUIが受け取るまでの左右最大サンプルピーク。非負f32のビット表現。
    output_peak: Arc<AtomicU32>,
    /// GUIからのDSPリセット要求。音声側が消費し、GUIはDSPへ直接触れない。
    reset_requested: Arc<AtomicBool>,
    /// UIスレッドだけで設定・呼び出し・解放するIComponentHandlerの所有参照。
    component_handler: RefCell<Option<HostRef>>,
    /// オシレータ・現在のノート・サンプルレートを所有する可変DSP状態。
    /// processとライフサイクルの更新はVST3規約に従いホストが直列化する。
    /// Controller・照会APIからは触れない。オーディオスレッドでロックしない。
    synth: UnsafeCell<Synthesizer>,
    /// 設定済みの最大ブロック長（サンプル数）。初期化前・終了後は0。
    max_samples: AtomicI32,
    /// 設定済みのサンプル形式（SAMPLE32またはSAMPLE64）。正の長さの処理には一致を要求する。
    sample_size: AtomicI32,
    /// setupProcessingで確定した総遅延。UIスレッドの照会はatomicだけを読む。
    latency: AtomicU32,
}

const UNKNOWN: UnknownVTable = UnknownVTable {
    query_interface: query,
    add_ref,
    release,
};

pub unsafe fn create(iid: &Tuid, out: *mut This) -> TResult {
    if !matches!(
        *iid,
        UNKNOWN_IID
            | PLUGIN_BASE_IID
            | COMPONENT_IID
            | PROCESSOR_IID
            | CONTROLLER_IID
            | CONTEXT_REQUIREMENTS_IID
            | UNIT_INFO_IID
            | MIDI_MAPPING_IID
    ) {
        return NO_INTERFACE;
    }
    let synth = Synthesizer::new();
    let latency = synth.latency_samples() as u32;
    let initial = synth.parameters();
    let plugin = Box::new(Plugin {
        component: Interface {
            vtable: ptr::from_ref(&component::COMPONENT).cast(),
            owner: ptr::null_mut(),
        },
        processor: Interface {
            vtable: ptr::from_ref(&processor::PROCESSOR).cast(),
            owner: ptr::null_mut(),
        },
        controller: Interface {
            vtable: ptr::from_ref(&controller::CONTROLLER).cast(),
            owner: ptr::null_mut(),
        },
        context_requirements: Interface {
            vtable: ptr::from_ref(&processor::CONTEXT_REQUIREMENTS).cast(),
            owner: ptr::null_mut(),
        },
        unit_info: Interface {
            vtable: ptr::from_ref(&programs::UNIT_INFO).cast(),
            owner: ptr::null_mut(),
        },
        midi_mapping: Interface {
            vtable: ptr::from_ref(&controller::MIDI_MAPPING).cast(),
            owner: ptr::null_mut(),
        },
        controller_pitch_bend: AtomicU64::new(0.5_f64.to_bits()),
        refs: AtomicU32::new(1),
        initialized: AtomicBool::new(false),
        active: AtomicBool::new(false),
        processing: AtomicBool::new(false),
        output_active: AtomicBool::new(false),
        event_active: AtomicBool::new(false),
        processor_parameters: SharedParameters::new(&initial),
        controller_parameters: Arc::new(SharedParameters::new(&initial)),
        active_voices: Arc::new(AtomicU32::new(0)),
        output_peak: Arc::new(AtomicU32::new(0)),
        reset_requested: Arc::new(AtomicBool::new(false)),
        component_handler: RefCell::new(None),
        synth: UnsafeCell::new(synth),
        max_samples: AtomicI32::new(0),
        sample_size: AtomicI32::new(SAMPLE32),
        latency: AtomicU32::new(latency),
    });
    let owner = Box::into_raw(plugin);
    // SAFETY: 公開前のBoxを生ポインター経由で初期化する。以後ownerと各Interfaceの
    // アドレスは最後のreleaseまで不変。初期参照をホストへ移す。
    unsafe {
        (*owner).component.owner = owner;
        (*owner).processor.owner = owner;
        (*owner).controller.owner = owner;
        (*owner).context_requirements.owner = owner;
        (*owner).unit_info.owner = owner;
        (*owner).midi_mapping.owner = owner;
        out.write(interface(&*owner, iid));
    }
    OK
}

fn interface(plugin: &Plugin, iid: &Tuid) -> This {
    let target = match *iid {
        UNKNOWN_IID | PLUGIN_BASE_IID | COMPONENT_IID => &plugin.component,
        PROCESSOR_IID => &plugin.processor,
        CONTROLLER_IID => &plugin.controller,
        CONTEXT_REQUIREMENTS_IID => &plugin.context_requirements,
        UNIT_INFO_IID => &plugin.unit_info,
        MIDI_MAPPING_IID => &plugin.midi_mapping,
        _ => return ptr::null_mut(),
    };
    ptr::from_ref(target).cast_mut().cast()
}

// SAFETY契約: thisは公開済みInterfaceで、呼び出し元が所有参照を持つ。
// 生存中のownerだけを返す。共有状態はatomic、直列化されたDSP状態はUnsafeCellを用いる。
unsafe fn instance<'a>(this: This) -> &'a Plugin {
    unsafe { &*(*this.cast::<Interface>()).owner }
}

unsafe extern "system" fn query(this: This, iid: *const Tuid, out: *mut This) -> TResult {
    if out.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: outは有効な出力領域、iidはnullでなければ16バイトの識別子。
    unsafe {
        out.write(ptr::null_mut());
        if iid.is_null() {
            return INVALID_ARGUMENT;
        }
        let plugin = instance(this);
        let result = interface(plugin, &*iid);
        if result.is_null() {
            return NO_INTERFACE;
        }
        crate::retain(&plugin.refs);
        out.write(result);
    }
    OK
}

unsafe extern "system" fn add_ref(this: This) -> u32 {
    // SAFETY: thisの所有参照が呼び出しの間ownerを保持する。
    crate::retain(unsafe { &instance(this).refs })
}

unsafe extern "system" fn release(this: This) -> u32 {
    // SAFETY: thisは生存中のInterface。最後の参照だけがownerを解放する。
    unsafe {
        let owner = (*this.cast::<Interface>()).owner;
        let remaining = (*owner).refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if remaining == 0 {
            drop(Box::from_raw(owner));
        }
        remaining
    }
}

unsafe extern "system" fn initialize(this: This, context: This) -> TResult {
    if context.is_null() {
        return INVALID_ARGUMENT;
    }
    // SAFETY: thisは生存中のInterface。contextは利用・保持しない。
    let plugin = unsafe { instance(this) };
    if plugin.initialized.swap(true, Ordering::Relaxed) {
        FALSE
    } else {
        // 仕様逸脱を伴う互換性対応: VST3では全バスの初期状態は無効で、
        // kDefaultActiveもホストへのactivateBus呼び出し要求にすぎない。
        // https://steinbergmedia.github.io/vst3_doc/vstinterfaces/group__vstBus.html
        // ただしイベント入力の有効化通知を省略するホストでもノートを受信できるよう、
        // この固定のデフォルト有効イベントバスだけは初期化時に有効とする。
        // 以後の明示的な無効化は尊重し、setActive/setProcessingでは再有効化しない。
        // 音声出力バスにはこの例外を適用しない。
        plugin.event_active.store(true, Ordering::Relaxed);
        OK
    }
}

unsafe extern "system" fn terminate(this: This) -> TResult {
    // SAFETY: thisは生存中のInterface。終了はホストが処理停止後に呼ぶ。
    let plugin = unsafe { instance(this) };
    if !plugin.initialized.swap(false, Ordering::Relaxed) {
        return FALSE;
    }
    plugin.processing.store(false, Ordering::Relaxed);
    plugin.active.store(false, Ordering::Relaxed);
    plugin.output_active.store(false, Ordering::Relaxed);
    plugin.max_samples.store(0, Ordering::Relaxed);
    plugin.event_active.store(false, Ordering::Relaxed);
    // SAFETY: terminateはprocessの終了後に呼ばれる。
    unsafe { (*plugin.synth.get()).stop() };
    plugin.active_voices.store(0, Ordering::Relaxed);
    plugin.output_peak.store(0, Ordering::Relaxed);
    let old_handler = plugin.component_handler.replace(None);
    drop(old_handler);
    OK
}

/// SAFETY: GUIの所有参照がthisを保持し、ホストのUIスレッドからのみ呼ぶ。
pub unsafe fn edit_parameter(this: This, index: usize, value: f64) -> TResult {
    if index >= IDS.len() || !(0.0..=1.0).contains(&value) {
        return INVALID_ARGUMENT;
    }
    let value = parameters::canonical(index, value);
    // SAFETY: GUIの所有参照がthisを保持。ホストコールバック前にRefCellの借用を終了する。
    let plugin = unsafe { instance(this) };
    if plugin.component_handler.borrow().is_none() {
        return FALSE;
    }
    // 編集配送前に再描画されると同じ値が複数回キューへ入るため、適用済みなら通知しない。
    if plugin.controller_parameters.get(index) == value {
        return OK;
    }
    // SAFETY: UIスレッドの生存中のcontrollerと、その所有するhandler。
    let Some(handler) = (unsafe { begin_parameter_edit(this, index) }) else {
        return FALSE;
    };
    let result = unsafe { perform_parameter_edit(this, &handler, index, value) };
    unsafe {
        end_parameter_edit(&handler, index);
    }
    result
}

/// SAFETY: 生存中のcontroller、範囲内のindexをホストUIスレッドから渡す。
pub(crate) unsafe fn begin_parameter_edit(this: This, index: usize) -> Option<HostRef> {
    let plugin = unsafe { instance(this) };
    let handler = plugin.component_handler.borrow().clone()?;
    let p = handler.as_ptr();
    // SAFETY: ローカル所有参照が再入によるhandler交換から保護する。
    let table = unsafe { &**p.cast::<*const ComponentHandlerVTable>() };
    (unsafe { (table.begin_edit)(p, IDS[index]) } == OK).then_some(handler)
}

/// SAFETY: UIスレッドから、beginEditが成功したhandlerと対応するindexを渡す。
pub(crate) unsafe fn perform_parameter_edit(
    this: This,
    handler: &HostRef,
    index: usize,
    value: f64,
) -> TResult {
    let value = parameters::canonical(index, value);
    let plugin = unsafe { instance(this) };
    if plugin.controller_parameters.get(index) == value {
        return OK;
    }
    plugin.controller_parameters.set(index, value);
    let p = handler.as_ptr();
    let table = unsafe { &**p.cast::<*const ComponentHandlerVTable>() };
    unsafe { (table.perform_edit)(p, IDS[index], value) }
}

/// SAFETY: UIスレッドから、開始済みの編集について一度だけ呼ぶ。
pub(crate) unsafe fn end_parameter_edit(handler: &HostRef, index: usize) {
    let p = handler.as_ptr();
    let table = unsafe { &**p.cast::<*const ComponentHandlerVTable>() };
    unsafe {
        (table.end_edit)(p, IDS[index]);
    }
}
