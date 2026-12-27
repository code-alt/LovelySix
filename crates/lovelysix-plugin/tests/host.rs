//! Plays the VST3 through its real interface, sending MPE the way Ableton Live does.
//!
//! Live's side is described at https://ableton.github.io/plugins/mpe-support-plugins.

// Raised by the macros of vst3-sys.
#![allow(semicolon_in_expressions_from_non_local_macros, clippy::vec_box)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{transmute_copy, zeroed};
use std::ptr::null_mut;

use vst3_sys as vst3_com;
use vst3_sys::base::{kResultFalse, kResultOk, tresult, IPluginBase, IPluginFactory, PClassInfo};
use vst3_sys::utils::StaticVstPtr;
use vst3_sys::vst::*;
use vst3_sys::{ComInterface, VstPtr, VST3};

const RATE: f64 = 48_000.0;
const BLOCK: usize = 512;
const PITCH_BEND: i16 = 129;
const PRESSURE: i16 = 128;

/// One parameter's changes within a block.
#[VST3(implements(IParamValueQueue))]
struct Queue {
    id: u32,
    points: Vec<(i32, f64)>,
}

impl IParamValueQueue for Queue {
    unsafe fn get_parameter_id(&self) -> u32 {
        self.id
    }
    unsafe fn get_point_count(&self) -> i32 {
        self.points.len() as i32
    }
    unsafe fn get_point(&self, index: i32, at: *mut i32, value: *mut f64) -> tresult {
        (*at, *value) = self.points[index as usize];
        kResultOk
    }
    unsafe fn add_point(&self, _: i32, _: f64, _: *mut i32) -> tresult {
        kResultFalse
    }
}

#[VST3(implements(IParameterChanges))]
// Objects are made in boxes and their address is their identity.
struct Changes {
    queues: Vec<Box<Queue>>,
}

impl IParameterChanges for Changes {
    unsafe fn get_parameter_count(&self) -> i32 {
        self.queues.len() as i32
    }
    unsafe fn get_parameter_data(&self, index: i32) -> StaticVstPtr<dyn IParamValueQueue> {
        borrow(&*self.queues[index as usize])
    }
    unsafe fn add_parameter_data(
        &self,
        _: *const u32,
        _: *mut i32,
    ) -> StaticVstPtr<dyn IParamValueQueue> {
        transmute_copy(&null_mut::<c_void>())
    }
}

#[VST3(implements(IEventList))]
struct Events {
    events: Vec<Event>,
}

impl IEventList for Events {
    unsafe fn get_event_count(&self) -> i32 {
        self.events.len() as i32
    }
    unsafe fn get_event(&self, index: i32, e: *mut Event) -> tresult {
        *e = self.events[index as usize];
        kResultOk
    }
    unsafe fn add_event(&self, _: *mut Event) -> tresult {
        kResultFalse
    }
}

/// The interface pointer of an object with a single interface: its first field is the table.
unsafe fn borrow<T, I: ComInterface + ?Sized>(object: &T) -> StaticVstPtr<I> {
    transmute_copy(&(object as *const T))
}

#[derive(Clone, Copy)]
enum Message {
    Note(i16, i16),
    /// Channel, controller, `0..=1`.
    Control(i16, i16, f64),
    /// Note number (which is also its ID here), expression type, `0..=1`.
    Expression(i32, u32, f64),
}
use Message::*;

struct Host {
    component: VstPtr<dyn IComponent>,
    processor: VstPtr<dyn IAudioProcessor>,
    mapping: VstPtr<dyn IMidiMapping>,
    controller: VstPtr<dyn IEditController>,
    sound: RefCell<Vec<f32>>,
}

impl Host {
    fn new() -> Self {
        unsafe {
            let factory = lovelysix_plugin::GetPluginFactory();
            let factory: VstPtr<dyn IPluginFactory> = VstPtr::owned(factory as *mut _).unwrap();
            let mut object: *mut c_void = null_mut();
            let mut class: PClassInfo = zeroed();
            assert_eq!(factory.get_class_info(0, &mut class), kResultOk);
            let made = factory.create_instance(&class.cid, &<dyn IComponent>::IID, &mut object);
            assert_eq!(made, kResultOk);
            let component: VstPtr<dyn IComponent> = VstPtr::owned(object as *mut _).unwrap();
            let host = Self {
                processor: component.cast().unwrap(),
                mapping: component.cast().unwrap(),
                controller: component.cast().unwrap(),
                component,
                sound: RefCell::default(),
            };
            host.component.initialize(null_mut());
            let setup = ProcessSetup {
                process_mode: ProcessModes::kRealtime as i32,
                symbolic_sample_size: SymbolicSampleSizes::kSample32 as i32,
                max_samples_per_block: BLOCK as i32,
                sample_rate: RATE,
            };
            assert_eq!(host.processor.setup_processing(&setup), kResultOk);
            assert_eq!(host.component.set_active(1), kResultOk);
            assert_eq!(host.processor.set_processing(1), kResultOk);
            // One sine per note makes the pitches easy to see.
            for (name, value) in [("DDS 1 Wave", "SINE"), ("Drift", "0")] {
                host.set(name, value);
            }
            host
        }
    }

    /// Finds a parameter by the name hosts show.
    fn parameter(&self, name: &str) -> u32 {
        unsafe {
            for i in 0..self.controller.get_parameter_count() {
                let mut info: ParameterInfo = zeroed();
                self.controller.get_parameter_info(i, &mut info);
                let title = info.title.map(|c| c as u16);
                let end = title.iter().position(|c| *c == 0).unwrap_or(title.len());
                if String::from_utf16_lossy(&title[..end]) == name {
                    return info.id;
                }
            }
        }
        panic!("no parameter called {name}");
    }

    fn set(&self, name: &str, value: &str) {
        let id = self.parameter(name);
        let text: Vec<i16> = value.encode_utf16().chain([0]).map(|c| c as i16).collect();
        let mut number = 0.0;
        let read = unsafe {
            self.controller
                .get_param_value_by_string(id, text.as_ptr() as *const _, &mut number)
        };
        assert_eq!(read, kResultOk, "{name} = {value}");
        self.block(vec![(id, number)], Vec::new(), true);
    }

    /// Sends messages at the start of a block, in the order given, and plays that block.
    fn send(&self, messages: &[Message]) {
        let (mut changes, mut events) = (Vec::new(), Vec::new());
        for m in messages {
            let mut e: Event = unsafe { zeroed() };
            match *m {
                Control(channel, cc, value) => {
                    let mut id = 0;
                    let known = unsafe {
                        self.mapping
                            .get_midi_controller_assignment(0, channel, cc as _, &mut id)
                    };
                    assert_eq!(known, kResultOk);
                    changes.push((id, value));
                    continue;
                }
                Note(channel, pitch) => {
                    e.type_ = EventTypes::kNoteOnEvent as u16;
                    e.event.note_on = NoteOnEvent {
                        channel,
                        pitch,
                        velocity: 0.8,
                        note_id: pitch as i32,
                        ..unsafe { zeroed() }
                    };
                }
                Expression(note_id, type_id, value) => {
                    e.type_ = EventTypes::kNoteExpressionValueEvent as u16;
                    e.event.note_expression_value = NoteExpressionValueEvent {
                        type_id,
                        note_id,
                        value,
                    };
                }
            }
            events.push(e);
        }
        self.block(changes, events, false);
    }

    fn block(&self, changes: Vec<(u32, f64)>, events: Vec<Event>, quiet: bool) {
        let queues = changes
            .into_iter()
            .map(|(id, value)| Queue::allocate(id, vec![(0, value)]))
            .collect();
        let changes = Changes::allocate(queues);
        let events = Events::allocate(events);
        let (mut left, mut right) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
        let mut channels = [
            left.as_mut_ptr() as *mut c_void,
            right.as_mut_ptr() as *mut _,
        ];
        let mut output = AudioBusBuffers {
            num_channels: 2,
            silence_flags: 0,
            buffers: channels.as_mut_ptr(),
        };
        unsafe {
            let mut data: ProcessData = zeroed();
            data.num_samples = BLOCK as i32;
            data.num_outputs = 1;
            data.outputs = &mut output;
            data.input_param_changes = borrow(&*changes);
            data.input_events = borrow(&*events);
            assert_eq!(self.processor.process(&mut data), kResultOk);
        }
        if !quiet {
            let mut sound = self.sound.borrow_mut();
            sound.extend(left.iter().zip(&right).map(|(l, r)| l + r));
        }
    }

    /// Lets the notes ring and says how loud each of these pitches is, in dB below the loudest.
    fn hear<const N: usize>(&self, notes: [f64; N]) -> [f64; N] {
        for _ in 0..20 {
            self.send(&[]);
        }
        self.sound.borrow_mut().clear();
        for _ in 0..60 {
            self.send(&[]);
        }
        let sound = self.sound.borrow();
        let levels = notes.map(|note| {
            let step = std::f64::consts::TAU * 440.0 * 2f64.powf((note - 69.0) / 12.0) / RATE;
            let (mut re, mut im) = (0.0, 0.0);
            for (i, x) in sound.iter().enumerate() {
                let t = i as f64 / sound.len() as f64;
                let window = 0.5 - 0.5 * (std::f64::consts::TAU * t).cos();
                re += *x as f64 * window * (step * i as f64).cos();
                im += *x as f64 * window * (step * i as f64).sin();
            }
            (re * re + im * im).sqrt()
        });
        let most = levels.iter().fold(1.0e-9, |m: f64, x| m.max(*x));
        levels.map(|x| (20.0 * (x / most).max(1.0e-9).log10()).round())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            self.processor.set_processing(0);
            self.component.set_active(0);
        }
    }
}

/// The MPE configuration message as Live sends it.
fn zone(channel: i16, size: u8) -> [Message; 4] {
    let part = |cc, value: u8| Control(channel, cc, value as f64 / 127.0);
    [part(121, 0), part(100, 6), part(101, 0), part(6, size)]
}

fn bend(channel: i16, semitones: f64) -> Message {
    let raw = (8_192.0 + semitones / 48.0 * 8_192.0).round();
    Control(channel, PITCH_BEND, raw / 16_383.0)
}

/// Two notes, 60 and 67, the second bent up to 72.
#[track_caller]
fn bends_one_note(host: &Host) {
    let [low, high, unbent, both] = host.hear([60.0, 72.0, 67.0, 65.0]);
    let levels = format!("60: {low}, 72: {high}, 67: {unbent}, 65: {both} dB");
    assert!(low > -6.0 && high > -6.0, "{levels}");
    assert!(unbent < -40.0 && both < -40.0, "{levels}");
}

#[test]
fn live_bends_one_note_of_a_chord() {
    let host = Host::new();
    host.send(&zone(0, 15));
    host.send(&[bend(1, 0.0), Note(1, 60), bend(2, 0.0), Note(2, 67)]);
    host.send(&[bend(2, 5.0)]);
    bends_one_note(&host);
}

#[test]
fn it_works_when_everything_arrives_at_once_and_out_of_order() {
    let host = Host::new();
    let mut all = zone(0, 15).to_vec();
    all.reverse();
    all.extend([Note(1, 60), Note(2, 67), bend(2, 5.0)]);
    host.send(&all);
    bends_one_note(&host);
}

#[test]
fn live_may_use_the_upper_zone() {
    let host = Host::new();
    host.send(&zone(15, 8));
    host.send(&[Note(8, 60), Note(14, 67)]);
    host.send(&[bend(14, 5.0)]);
    bends_one_note(&host);
}

#[test]
fn mpe_works_without_an_announcement() {
    let host = Host::new();
    host.send(&[Note(3, 36)]);
    host.send(&[Note(1, 60), Note(2, 67)]);
    host.send(&[bend(2, 5.0)]);
    bends_one_note(&host);
}

#[test]
fn the_button_is_enough() {
    let host = Host::new();
    let id = host.parameter("MPE");
    host.block(vec![(id, 1.0)], Vec::new(), true);
    host.send(&[Note(1, 60), Note(2, 67)]);
    host.send(&[bend(2, 5.0)]);
    bends_one_note(&host);
}

#[test]
fn leaving_mpe_mode_makes_the_bender_global_again() {
    let host = Host::new();
    host.send(&zone(0, 15));
    host.send(&zone(0, 0));
    host.send(&zone(15, 0));
    host.send(&[Note(0, 60), Note(0, 67)]);
    // The bender's own range is two semitones.
    host.send(&[Control(0, PITCH_BEND, 1.0)]);
    let [low, high, a, b] = host.hear([62.0, 69.0, 60.0, 67.0]);
    assert!(
        low.min(high) > -6.0 && a.max(b) < -40.0,
        "{low} {high} {a} {b}"
    );
}

/// How a held note's level or tone answers, as the ratio of two harmonics before and after.
fn brightness_change(messages: &[Message]) -> f64 {
    let host = Host::new();
    host.set("DDS 1 Wave", "SAW");
    host.set("VCF Freq", "500");
    for row in ["TOUCH", "SLIDE"] {
        host.set(&format!("{row} to FREQ"), "50");
    }
    host.send(&zone(0, 15));
    host.send(&[Note(1, 48)]);
    let [low, high] = host.hear([48.0, 48.0 + 12.0 * 10f64.log2()]);
    host.send(messages);
    let [low2, high2] = host.hear([48.0, 48.0 + 12.0 * 10f64.log2()]);
    (high2 - low2) - (high - low)
}

#[test]
fn pressure_and_slide_reach_their_own_note() {
    let change = |m| brightness_change(&[m]);
    assert!(change(Control(1, PRESSURE, 1.0)) > 10.0);
    assert!(change(Control(1, 74, 1.0)) > 10.0);
    assert!(change(Control(2, PRESSURE, 1.0)).abs() < 1.0);
    assert!(change(Control(2, 74, 1.0)).abs() < 1.0);
}

#[test]
fn note_expression_from_other_hosts_works() {
    // Brightness is type 5, expression 4, tuning 2 with 240 semitones from end to end.
    assert!(brightness_change(&[Expression(48, 5, 1.0)]) > 10.0);
    assert!(brightness_change(&[Expression(48, 4, 1.0)]).abs() < 1.0);
    let host = Host::new();
    host.send(&[Note(0, 60), Note(0, 67)]);
    host.send(&[Expression(67, 2, 0.5 + 5.0 / 240.0)]);
    bends_one_note(&host);
}
