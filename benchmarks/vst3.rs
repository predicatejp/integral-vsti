// Copyright (C) 2026 Yusuke Oda
// SPDX-License-Identifier: AGPL-3.0-only
//! IAudioProcessor::process のイベント・変更キューを含む計測。

use crate::{BASE, CHORD, EQ, SOFT, abi::*, parameters};
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

#[path = "../src"]
pub mod source {
    pub mod host;
    pub mod plugin;
}

// 単体ビルドではFactoryとGUIをリンクしない。取得するのはComponentとProcessorだけ。
pub fn retain(refs: &AtomicU32) -> u32 {
    refs.fetch_add(1, Ordering::Relaxed) + 1
}
pub mod gui {
    use crate::abi::This;
    pub fn create(_: This, _: impl Sized, _: impl Sized, _: impl Sized, _: impl Sized) -> This {
        unreachable!()
    }
}

#[derive(Clone, Copy)]
pub enum Input {
    Steady,
    Notes,
    First,
    Ramps,
    Step,
    MasterRamp,
    FxEqRamp,
}
pub const CASES: [(&str, Input); 7] = [
    ("vst3-steady", Input::Steady),
    ("vst3-32-notes", Input::Notes),
    ("vst3-first-point", Input::First),
    ("vst3-multi-queue", Input::Ramps),
    ("vst3-discrete", Input::Step),
    ("vst3-master-ramp", Input::MasterRamp),
    ("vst3-fx-eq-ramp", Input::FxEqRamp),
];

pub struct Playback {
    component: This,
    processor: This,
    input: Input,
    alternate: bool,
}

impl Playback {
    pub fn new(input: Input, rate: usize, block: usize) -> Self {
        let mut component = null_mut();
        let mut processor = null_mut();
        let setup = ProcessSetup {
            process_mode: 0,
            symbolic_sample_size: SAMPLE64,
            max_samples_per_block: block as i32,
            sample_rate: rate as f64,
        };
        // SAFETY: 所有参照をDropまで保持し、全呼出しを同じスレッドで直列化する。
        unsafe {
            assert_eq!(source::plugin::create(&COMPONENT_IID, &mut component), OK);
            let c = &**component.cast::<*const ComponentVTable>();
            assert_eq!(
                (c.unknown.query_interface)(component, &PROCESSOR_IID, &mut processor),
                OK
            );
            let p = &**processor.cast::<*const ProcessorVTable>();
            assert_eq!((c.initialize)(component, component), OK);
            assert_eq!((p.setup_processing)(processor, &setup), OK);
            assert_eq!((c.activate_bus)(component, AUDIO, OUTPUT, 0, 1), OK);
            assert_eq!((c.set_active)(component, 1), OK);
            assert_eq!((p.set_processing)(processor, 1), OK);
        }
        let mut playback = Self {
            component,
            processor,
            input,
            alternate: false,
        };
        // 準備中に音色を固定。32音の再発音時も位相を維持する。
        let mut plain = BASE;
        plain[1] = 0.;
        plain[12] = 0.;
        let notes = match input {
            Input::Notes => {
                plain[8] = 32.;
                0
            }
            Input::FxEqRamp => {
                for &(index, value) in CHORD.iter().chain(SOFT).chain(EQ) {
                    plain[index] = value;
                }
                4
            }
            _ => 1,
        };
        let initial: [_; parameters::COUNT] = std::array::from_fn(|i| Point::new(i, 0, plain[i]));
        playback.process_samples(&mut [], &mut [], notes, &initial);
        playback
    }

    pub fn generate_samples(&mut self, block: usize, output: &mut [[f64; 2]]) {
        // 左右を連続した別領域に直接出力し、計測区間に並べ替えを含めない。
        let frames = output.len();
        let (left, right) = output.as_flattened_mut().split_at_mut(frames);
        for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
            let n = l.len() as i32;
            let volume = if self.alternate { -6. } else { -12. };
            match self.input {
                Input::Steady => self.process_samples(l, r, 0, &[]),
                Input::Notes => self.process_samples(l, r, 32, &[]),
                Input::First => self.process_samples(l, r, 0, &[Point::new(13, 0, volume)]),
                Input::MasterRamp => {
                    self.process_samples(l, r, 0, &[Point::new(13, n - 1, volume)])
                }
                Input::FxEqRamp => {
                    let (mix, mid) = if self.alternate {
                        (50., -6.)
                    } else {
                        (10., 6.)
                    };
                    self.process_samples(
                        l,
                        r,
                        0,
                        &[Point::new(33, n - 1, mix), Point::new(38, n - 1, mid)],
                    );
                }
                Input::Ramps => {
                    let pan = if self.alternate { 50. } else { -50. };
                    self.process_samples(
                        l,
                        r,
                        0,
                        &[Point::new(13, n - 1, volume), Point::new(21, n - 1, pan)],
                    );
                }
                Input::Step => {
                    let wave = if self.alternate { 2. } else { 3. };
                    self.process_samples(l, r, 0, &[Point::new(0, n / 2, wave)]);
                }
            }
            self.alternate = !self.alternate;
        }
    }

    fn process_samples(&mut self, l: &mut [f64], r: &mut [f64], notes: i32, points: &[Point]) {
        assert_eq!(l.len(), r.len());
        let mut channels = [l.as_mut_ptr().cast(), r.as_mut_ptr().cast()];
        let mut bus = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            channel_buffers: channels.as_mut_ptr(),
        };
        let mut events = Events(&EVENTS, notes);
        let mut changes = Changes(&CHANGES, points);
        // SAFETY: ProcessDataは整数と生ポインターだけ。未使用のバス・入力を0/nullとする。
        let mut data: ProcessData = unsafe { std::mem::zeroed() };
        data.symbolic_sample_size = SAMPLE64;
        data.num_samples = l.len() as i32;
        if !l.is_empty() {
            data.num_outputs = 1;
            data.outputs = &mut bus;
        }
        if notes > 0 {
            data.input_events = ptr::from_mut(&mut events).cast();
        }
        if !points.is_empty() {
            data.input_parameter_changes = ptr::from_mut(&mut changes).cast();
        }
        // SAFETY: 左右は同じ長さの独立領域。入力とバスは呼出し完了まで生存する。
        unsafe {
            let p = &**self.processor.cast::<*const ProcessorVTable>();
            assert_eq!((p.process)(self.processor, &mut data), OK);
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        // SAFETY: 最後のprocess完了後に停止し、取得した2参照を1回ずつ解放する。
        unsafe {
            let c = &**self.component.cast::<*const ComponentVTable>();
            let p = &**self.processor.cast::<*const ProcessorVTable>();
            assert_eq!((p.set_processing)(self.processor, 0), OK);
            assert_eq!((c.set_active)(self.component, 0), OK);
            assert_eq!((c.terminate)(self.component), OK);
            assert_eq!((p.unknown.release)(self.processor), 1);
            assert_eq!((c.unknown.release)(self.component), 0);
        }
    }
}

// processが借用する読み取り専用の入力。ノートは全件先頭、各キューは1点。
#[repr(C)]
struct Events(&'static EventListVTable, i32);
#[repr(C)]
struct Changes<'a>(&'static ParameterChangesVTable, &'a [Point]);
#[repr(C)]
struct Point {
    table: &'static ParamValueQueueVTable,
    id: u32,
    offset: i32,
    value: f64,
}
impl Point {
    fn new(i: usize, offset: i32, plain: f64) -> Self {
        Self {
            table: &QUEUE,
            id: parameters::IDS[i],
            offset,
            value: parameters::to_normalized(i, plain),
        }
    }
}

unsafe extern "system" fn query(_: This, _: *const Tuid, _: *mut This) -> TResult {
    NO_INTERFACE
}
unsafe extern "system" fn borrowed(_: This) -> u32 {
    1
}
const UNKNOWN: UnknownVTable = UnknownVTable {
    query_interface: query,
    add_ref: borrowed,
    release: borrowed,
};

unsafe extern "system" fn note_count(this: This) -> i32 {
    // SAFETY: Eventsの先頭がこの関数表を指す。
    unsafe { (*this.cast::<Events>()).1 }
}
unsafe extern "system" fn note(this: This, i: i32, out: *mut Event) -> TResult {
    // SAFETY: process中はEventsが有効で、iはノート数未満。outはEvent 1件の書き込み領域。
    unsafe {
        out.write(Event {
            bus_index: 0,
            sample_offset: 0,
            ppq_position: 0.,
            flags: 0,
            event_type: 0,
            payload: EventPayload {
                note_on: NoteOnEvent {
                    channel: 0,
                    pitch: if (*this.cast::<Events>()).1 == 4 {
                        [48, 55, 60, 64][i as usize]
                    } else {
                        48 + i as i16
                    },
                    tuning: 0.,
                    velocity: 0.8,
                    length: 0,
                    note_id: i,
                },
            },
        });
    }
    OK
}
unsafe extern "system" fn add_event(_: This, _: *mut Event) -> TResult {
    NOT_IMPLEMENTED
}
static EVENTS: EventListVTable = EventListVTable {
    unknown: UNKNOWN,
    get_event_count: note_count,
    get_event: note,
    add_event,
};

unsafe extern "system" fn count(this: This) -> i32 {
    // SAFETY: Changesと借用スライスはprocess終了まで有効。
    unsafe { (&*this.cast::<Changes>()).1.len() as i32 }
}
unsafe extern "system" fn queue(this: This, i: i32) -> This {
    // SAFETY: 返すキューはprocess中だけ読み取る。
    let points = unsafe { (*this.cast::<Changes>()).1 };
    ptr::from_ref(&points[i as usize]).cast_mut().cast()
}
unsafe extern "system" fn add_queue(_: This, _: *const u32, _: *mut i32) -> This {
    null_mut()
}
static CHANGES: ParameterChangesVTable = ParameterChangesVTable {
    unknown: UNKNOWN,
    get_parameter_count: count,
    get_parameter_data: queue,
    add_parameter_data: add_queue,
};

unsafe extern "system" fn id(this: This) -> u32 {
    // SAFETY: queueが返したPointを借用する。
    unsafe { (*this.cast::<Point>()).id }
}
unsafe extern "system" fn one(_: This) -> i32 {
    1
}
unsafe extern "system" fn point(this: This, i: i32, offset: *mut i32, value: *mut f64) -> TResult {
    assert_eq!(i, 0);
    // SAFETY: 借用中のPointからprocessの出力先へ書き込む。
    unsafe {
        let p = &*this.cast::<Point>();
        offset.write(p.offset);
        value.write(p.value);
    }
    OK
}
unsafe extern "system" fn add_point(_: This, _: i32, _: f64, _: *mut i32) -> TResult {
    NOT_IMPLEMENTED
}
static QUEUE: ParamValueQueueVTable = ParamValueQueueVTable {
    unknown: UNKNOWN,
    get_parameter_id: id,
    get_point_count: one,
    get_point: point,
    add_point,
};
