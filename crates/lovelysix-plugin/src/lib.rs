//! LovelySix as a plugin: parameters, presets, MIDI and the panel around the engine.

// Raised by the export macros of nih-plug, not by code in this crate.
#![allow(semicolon_in_expressions_from_non_local_macros)]

use std::num::NonZeroU32;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use lovelysix_dsp::layer::NoteControl;
use lovelysix_dsp::seq::Transport as Clock;
use lovelysix_dsp::{NoteId, SynthLayer};
use nih_plug::prelude::*;

pub mod editor;
pub mod import;
pub mod keyboard;
pub mod mpe;
pub mod params;
pub mod preset;
pub mod sequence;
pub mod shared;
pub mod standalone;
pub mod super6;
pub mod waves;
pub mod window;

use mpe::Zones;
use params::{Live, SynthParams};
use shared::{Shared, STANDALONE_MIDI};

/// Seed of the voice tolerances. Fixed, so a project always renders the same.
const UNIT: u32 = 6;

pub struct LovelySix {
    params: Arc<SynthParams>,
    shared: Arc<Shared>,
    layer: SynthLayer,
    rate: f32,
    ready: bool,
    /// CC 69 freezes the delay on top of the panel switch.
    freeze: bool,
    /// What the host or controller has said about MPE.
    zones: Zones,
    vst3: bool,
}

impl Default for LovelySix {
    fn default() -> Self {
        Self {
            params: Arc::new(SynthParams::default()),
            shared: Arc::new(Shared::default()),
            layer: SynthLayer::new(48_000.0, UNIT),
            rate: 48_000.0,
            ready: false,
            freeze: false,
            zones: Zones::default(),
            vst3: false,
        }
    }
}

impl LovelySix {
    /// Reads the panel. Real-time safe.
    fn follow_params(&mut self) {
        let mut p = self.params.engine(&Live);
        p.fx.delay_freeze |= self.freeze;
        self.follow_mpe();
        self.layer
            .set_oversampling(self.params.voice.quality.value().into());
        self.layer.set_params(&p);
    }

    /// MPE runs when the panel's button is on, or when the host or controller uses it.
    fn follow_mpe(&mut self) {
        if self.shared.mpe_off.swap(false, Relaxed) {
            self.zones.dismiss();
        }
        let button = self.params.voice.mpe.value();
        let members = self.zones.members(button);
        self.layer.set_mpe_bend_range(self.zones.bend_range());
        self.layer.set_mpe_members(members);
        self.shared.mpe.store(members != 0, Relaxed);
    }

    /// Acts on registered parameters once all of their parts have arrived.
    fn settle_zones(&mut self) {
        if self.zones.settle() {
            self.follow_mpe();
        }
    }

    fn key_down(&mut self, id: NoteId, velocity: f32) {
        self.settle_zones();
        if self.zones.note_on(id.channel) {
            self.follow_mpe();
        }
        self.shared.set_key(id.note, true);
        self.layer.note_on(id, velocity);
    }

    fn key_up(&mut self, id: NoteId) {
        self.shared.set_key(id.note, false);
        self.layer.note_off(id);
    }

    fn controller(&mut self, channel: u8, cc: u8, value: f32) {
        match cc {
            control_change::MODULATION_MSB => self.layer.mod_wheel(value),
            control_change::DAMPER_PEDAL => self.layer.sustain(value >= 0.5),
            69 => {
                self.freeze = value >= 0.5;
                self.follow_params();
            }
            // Foot controller and expression.
            4 | 11 => self.layer.expression_pedal(value),
            74 => self.layer.slide(channel, value),
            6 | 98..=101 => self
                .zones
                .controller(channel, cc, (value * 127.0).round() as u8),
            control_change::ALL_SOUND_OFF => {
                self.shared.clear_keys();
                self.layer.silence();
            }
            control_change::ALL_NOTES_OFF => {
                self.shared.clear_keys();
                self.layer.all_notes_off();
            }
            _ => {}
        }
    }

    /// A raw message from the on-screen keyboard or a standalone MIDI port.
    fn midi(&mut self, [status, a, b]: [u8; 3]) {
        let channel = status & 0x0F;
        let (a, unit) = (a & 127, (b & 127) as f32 / 127.0);
        match status & 0xF0 {
            0x90 if b > 0 => self.key_down(NoteId::new(channel, a), unit),
            0x80 | 0x90 => self.key_up(NoteId::new(channel, a)),
            0xA0 => {
                let id = NoteId::new(channel, a);
                self.layer.note_control(id, NoteControl::Pressure(unit));
            }
            0xB0 => {
                self.controller(channel, a, unit);
                // These arrive in order, so there is nothing to wait for.
                if a == 6 {
                    self.settle_zones();
                }
            }
            0xD0 => self.layer.channel_pressure(channel, a as f32 / 127.0),
            0xE0 => {
                let raw = a as i32 | ((b & 127) as i32) << 7;
                self.layer.pitch_bend(channel, bend(raw as f32 / 16_383.0));
            }
            _ => {}
        }
    }

    fn event(&mut self, event: NoteEvent<()>) {
        let id = |voice_id: Option<i32>, channel, note| NoteId {
            channel,
            note,
            voice_id: voice_id.unwrap_or(-1),
        };
        let layer = &mut self.layer;
        match event {
            NoteEvent::NoteOn {
                voice_id,
                channel,
                note,
                velocity,
                ..
            } => self.key_down(id(voice_id, channel, note), velocity),
            NoteEvent::NoteOff {
                voice_id,
                channel,
                note,
                ..
            } => self.key_up(id(voice_id, channel, note)),
            NoteEvent::Choke {
                voice_id,
                channel,
                note,
                ..
            } => {
                self.shared.set_key(note, false);
                layer.choke(id(voice_id, channel, note));
            }
            NoteEvent::PolyPressure {
                voice_id,
                channel,
                note,
                pressure,
                ..
            } => layer.note_control(id(voice_id, channel, note), NoteControl::Pressure(pressure)),
            NoteEvent::PolyTuning {
                voice_id,
                channel,
                note,
                tuning,
                ..
            } => layer.note_control(id(voice_id, channel, note), NoteControl::Tuning(tuning)),
            // nih-plug's VST3 wrapper has brightness and expression the wrong way round.
            NoteEvent::PolyBrightness {
                voice_id,
                channel,
                note,
                brightness: x,
                ..
            } if !self.vst3 => {
                layer.note_control(id(voice_id, channel, note), NoteControl::Slide(x))
            }
            NoteEvent::PolyExpression {
                voice_id,
                channel,
                note,
                expression: x,
                ..
            } if self.vst3 => {
                layer.note_control(id(voice_id, channel, note), NoteControl::Slide(x))
            }
            NoteEvent::PolyVolume {
                voice_id,
                channel,
                note,
                gain,
                ..
            } => layer.note_control(id(voice_id, channel, note), NoteControl::Gain(gain)),
            NoteEvent::PolyPan {
                voice_id,
                channel,
                note,
                pan,
                ..
            } => layer.note_control(id(voice_id, channel, note), NoteControl::Pan(pan)),
            NoteEvent::MidiChannelPressure {
                channel, pressure, ..
            } => layer.channel_pressure(channel, pressure),
            NoteEvent::MidiPitchBend { channel, value, .. } => {
                layer.pitch_bend(channel, bend(value))
            }
            NoteEvent::MidiCC {
                channel, cc, value, ..
            } => self.controller(channel, cc, value),
            _ => {}
        }
    }
}

/// Wheel position `0..=1` to `-1..=1`, with the MIDI centre of 8192 / 16383 at exactly zero.
fn bend(value: f32) -> f32 {
    let x = value * 16_383.0 - 8_192.0;
    if x < 0.0 {
        x / 8_192.0
    } else {
        x / 8_191.0
    }
}

impl Plugin for LovelySix {
    const NAME: &'static str = "LovelySix";
    const VENDOR: &'static str = "LovelySix";
    const URL: &'static str = env!("CARGO_PKG_REPOSITORY");
    const EMAIL: &'static str = "";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    const AUDIO_IO_LAYOUTS: &'static [AudioIOLayout] = &[AudioIOLayout {
        main_input_channels: None,
        main_output_channels: NonZeroU32::new(2),
        ..AudioIOLayout::const_default()
    }];

    const MIDI_INPUT: MidiConfig = MidiConfig::MidiCCs;
    const SAMPLE_ACCURATE_AUTOMATION: bool = true;

    type SysExMessage = ();
    type BackgroundTask = ();

    fn params(&self) -> Arc<dyn Params> {
        self.params.clone()
    }

    fn editor(&mut self, _executor: AsyncExecutor<Self>) -> Option<Box<dyn Editor>> {
        editor::create(self.params.clone(), self.shared.clone())
    }

    fn initialize(
        &mut self,
        _layout: &AudioIOLayout,
        config: &BufferConfig,
        _context: &mut impl InitContext<Self>,
    ) -> bool {
        // Hosts call this again after loading a project, possibly between two audio blocks. Only
        // build a new engine when the sample rate really changed.
        if !self.ready || config.sample_rate != self.rate {
            self.rate = config.sample_rate;
            self.layer = SynthLayer::new(self.rate, UNIT);
            self.layer.set_pattern(self.params.sequence.0.clone());
            drop(self.layer.set_user_wave(self.params.wave.0.prepare()));
            self.ready = true;
        }
        self.follow_params();
        self.layer.snap_params();
        true
    }

    fn reset(&mut self) {
        self.layer.silence();
        self.shared.inbox.clear();
        self.shared.clear_keys();
        self.shared.new_patch.store(false, Relaxed);
        self.freeze = false;
        self.follow_params();
        self.layer.snap_params();
    }

    fn process(
        &mut self,
        buffer: &mut Buffer,
        _aux: &mut AuxiliaryBuffers,
        context: &mut impl ProcessContext<Self>,
    ) -> ProcessStatus {
        if self.shared.new_patch.swap(false, Relaxed) {
            self.layer.change_patch();
        }
        if let Some(wave) = self.params.wave.0.take() {
            let old = self.layer.set_user_wave(wave);
            self.params.wave.0.retire(old);
        }
        self.follow_params();

        // The standalone wrapper reports a song that is always playing at a fixed tempo. There the
        // panel's own clock is the one to follow.
        let standalone = context.plugin_api() == PluginApi::Standalone;
        self.vst3 = context.plugin_api() == PluginApi::Vst3;
        let mut clock = Clock::default();
        if !standalone {
            let host = context.transport();
            clock = Clock {
                tempo: host.tempo,
                playing: host.playing,
                beats: host.pos_beats(),
            };
        }
        let beats_per_sample = clock.tempo.unwrap_or(0.0) / 60.0 / self.rate as f64;

        while let Some(message) = self.shared.inbox.pop() {
            self.midi(message);
        }
        if standalone {
            while let Some(message) = STANDALONE_MIDI.pop() {
                self.midi(message);
            }
        }

        let samples = buffer.samples();
        let [left, right] = buffer.as_slice() else {
            return ProcessStatus::Error("LovelySix needs a stereo output");
        };
        let mut at = 0;
        let mut next = context.next_event();
        loop {
            // Play up to the next event, or to the end.
            let until = next.map_or(samples, |e| (e.timing() as usize).min(samples));
            if until > at {
                self.settle_zones();
                let mut here = clock;
                here.beats = clock.beats.map(|b| b + at as f64 * beats_per_sample);
                self.layer
                    .process(&mut left[at..until], &mut right[at..until], &here);
                at = until;
            }
            match next {
                Some(event) => self.event(event),
                None => break,
            }
            next = context.next_event();
        }

        let lights = self.layer.lights();
        self.shared.lfo1.set(lights.lfo1);
        self.shared.env1.set(lights.env1);
        self.shared.voices.store(lights.voices, Relaxed);
        self.shared.peak[0].raise(lights.peak[0]);
        self.shared.peak[1].raise(lights.peak[1]);
        self.shared.tempo.set(self.layer.tempo());

        if lights.voices != 0 || self.params.seq.on.value() {
            ProcessStatus::KeepAlive
        } else {
            // Lets the host sleep once the echoes are gone.
            ProcessStatus::Normal
        }
    }
}

impl ClapPlugin for LovelySix {
    const CLAP_ID: &'static str = "org.lovelysix.lovelysix";
    const CLAP_DESCRIPTION: Option<&'static str> = Some("Twelve-voice binaural hybrid synthesizer");
    const CLAP_MANUAL_URL: Option<&'static str> = None;
    const CLAP_SUPPORT_URL: Option<&'static str> = None;
    const CLAP_FEATURES: &'static [ClapFeature] = &[
        ClapFeature::Instrument,
        ClapFeature::Synthesizer,
        ClapFeature::Stereo,
    ];
}

impl Vst3Plugin for LovelySix {
    const VST3_CLASS_ID: [u8; 16] = *b"LovelySixSynth01";
    const VST3_SUBCATEGORIES: &'static [Vst3SubCategory] =
        &[Vst3SubCategory::Instrument, Vst3SubCategory::Synth];
}

nih_export_clap!(LovelySix);
nih_export_vst3!(LovelySix);
