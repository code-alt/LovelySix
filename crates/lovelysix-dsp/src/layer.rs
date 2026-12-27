//! A complete instrument: note input, sequencer, voices, filter bank and effects.
//!
//! All state lives in this struct and nothing is global, so a dual-layer instrument is two of
//! these side by side.

use std::sync::Arc;

use crate::alloc::{is_mono, unison_layout, Allocator, NoteId, VOICES};
use crate::filter::{self, LadderBank, Lanes, LANES};
use crate::fx::{delay_division, delay_seconds, synced_delay, Chorus, Delay, DelaySettings};
use crate::lfo::{self, Position};
use crate::math::{exp2, flush, one_pole_coef, tanh};
use crate::matrix::Routing;
use crate::oversample::{Decimator, Oversampling, MAX_FACTOR};
use crate::params::{Ctl, Frame, LayerParams, Lfo1Range, Smoother, VoiceMode, CTL_COUNT};
use crate::seq::{division_at, Pattern, SeqArp, SeqEvent, Transport, DIVISIONS, SEQ_CHANNEL};
use crate::voice::{Context, Expression, LaneBlock, Start, Voice};
use crate::wavetable::{UserWave, WaveBank, Waves};
use crate::BLOCK;

/// Headroom for six stacked notes per channel.
const VOICE_GAIN: f32 = 0.25;
/// The mono modes play one note at a time and can use more of that headroom.
const MONO_GAIN: f32 = 0.4;
/// Usual per-note bend range of MPE controllers, in semitones.
pub const MPE_BEND_RANGE: f32 = 48.0;
/// Channels 2 to 16 as a mask, the usual MPE layout.
pub const MPE_MEMBERS: u16 = 0xFFFE;
const MIDI_CHANNELS: usize = 16;
/// Seconds over which the old sound fades when the patch changes. Just enough not to click.
const CUT_FADE: f32 = 0.003;
/// Seconds after a patch change during which controls jump instead of gliding. Hosts pass the new
/// settings on in their own time, a block or two later.
const CUT_SETTLE: f32 = 0.08;

#[derive(Clone, Copy, Debug, Default)]
struct DcBlock {
    low: f32,
}

impl DcBlock {
    #[inline(always)]
    fn tick(&mut self, x: f32, coef: f32) -> f32 {
        self.low += (x - self.low) * coef;
        x - self.low
    }
}

/// A per-note controller change from the host.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoteControl {
    /// Semitones.
    Tuning(f32),
    /// `0..=1`.
    Pressure(f32),
    /// `0..=1`, 0.5 at rest.
    Slide(f32),
    /// Linear gain.
    Gain(f32),
    /// `-1..=1`.
    Pan(f32),
}

/// What the panel lights should show.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lights {
    pub lfo1: f32,
    pub env1: f32,
    /// One bit per sounding voice.
    pub voices: u32,
    /// Highest output level since the last reading.
    pub peak: [f32; 2],
}

pub struct SynthLayer {
    rate: f32,
    oversampling: Oversampling,
    params: LayerParams,
    smoother: Smoother,
    frames: [Frame; BLOCK],
    routing: Routing,
    bank: Arc<WaveBank>,
    user_wave: Box<UserWave>,
    voices: [Voice; VOICES],
    alloc: Allocator,
    expression: [Expression; VOICES],
    started: u32,

    /// Channels that carry one note each, as a mask. Zero without MPE.
    members: u16,
    member_range: f32,
    /// Where bend (`-1..=1`), pressure and slide of each channel stand, with or without MPE.
    channels: [Expression; MIDI_CHANNELS],
    slide: f32,
    bend: f32,
    wheel: f32,
    touch: f32,
    pedal: bool,

    seq: SeqArp,
    pattern: Arc<Pattern>,
    lfo1: Position,
    lfo2: f32,
    tempo: f64,

    ladders: [LadderBank; VOICES / LANES],
    lanes: Box<LaneBlock>,
    /// Where each voice's output sat at the end of the last block; `None` while it is idle.
    pan: [Option<f32>; VOICES],
    bus: Box<[[f32; BLOCK * MAX_FACTOR]; 2]>,
    decimators: [Decimator; 2],
    dc: [DcBlock; 2],
    dc_coef: f32,
    chorus: Chorus,
    delay: Delay,
    peak: [f32; 2],

    /// The last moments of the previous patch, and how much of them has been played.
    tail: [Box<[f32]>; 2],
    tail_at: usize,
    /// Samples left in which controls jump.
    settle: usize,
}

impl SynthLayer {
    /// Allocates everything the layer will ever need. `seed` picks the voice tolerances, so two
    /// layers with different seeds behave like two different units.
    pub fn new(rate: f32, seed: u32) -> Self {
        let params = LayerParams::default();
        let tail = ((CUT_FADE * rate) as usize).max(1);
        Self {
            rate,
            oversampling: Oversampling::X4,
            smoother: Smoother::new(rate),
            frames: [[0.0; CTL_COUNT]; BLOCK],
            routing: Routing::default(),
            bank: WaveBank::shared(),
            user_wave: Box::default(),
            voices: std::array::from_fn(|i| Voice::new(i, seed, rate)),
            alloc: Allocator::new(params.voice.binaural, params.voice.double),
            expression: [Expression::default(); VOICES],
            started: 0,
            members: 0,
            member_range: MPE_BEND_RANGE,
            channels: [Expression::default(); MIDI_CHANNELS],
            slide: 0.0,
            bend: 0.0,
            wheel: 0.0,
            touch: 0.0,
            pedal: false,
            seq: SeqArp::new(seed),
            pattern: Arc::new(Pattern::default()),
            lfo1: 0,
            lfo2: 0.0,
            tempo: 120.0,
            ladders: [LadderBank::default(); VOICES / LANES],
            lanes: Box::new(LaneBlock::new()),
            pan: [None; VOICES],
            bus: Box::new([[0.0; BLOCK * MAX_FACTOR]; 2]),
            decimators: [Decimator::new(), Decimator::new()],
            dc: [DcBlock::default(); 2],
            dc_coef: one_pole_coef(1.0 / (std::f32::consts::TAU * 5.0), rate),
            chorus: Chorus::new(rate),
            delay: Delay::new(rate),
            peak: [0.0; 2],
            tail: std::array::from_fn(|_| vec![0.0; tail].into_boxed_slice()),
            tail_at: tail,
            settle: 0,
            params,
        }
    }

    pub fn params(&self) -> &LayerParams {
        &self.params
    }

    /// The step pattern, shared with whoever edits it.
    pub fn pattern(&self) -> &Arc<Pattern> {
        &self.pattern
    }

    /// Uses a pattern owned elsewhere. Drops the old one, so call this while setting up.
    pub fn set_pattern(&mut self, pattern: Arc<Pattern>) {
        self.pattern = pattern;
    }

    /// Swaps the wave behind the USER position and hands back the old one, so that somebody who may
    /// free memory can do it.
    #[must_use = "dropping the old wave frees memory"]
    pub fn set_user_wave(&mut self, wave: Box<UserWave>) -> Box<UserWave> {
        std::mem::replace(&mut self.user_wave, wave)
    }

    fn waves(&self) -> Waves<'_> {
        Waves {
            bank: &self.bank,
            user: &self.user_wave,
        }
    }

    pub fn set_params(&mut self, params: &LayerParams) {
        let mode_changed = params.voice.binaural != self.params.voice.binaural
            || params.voice.double != self.params.voice.double
            || is_mono(params.voice.mode) != is_mono(self.params.voice.mode);
        self.params = *params;
        self.smoother.aim(params);
        if mode_changed {
            // The voices are about to be dealt out differently, so start clean.
            self.silence_voices();
        }
        self.seq.configure(&params.seq, &self.pattern);
    }

    /// Skips parameter smoothing, for offline renders that should start on their settings.
    pub fn snap_params(&mut self) {
        self.aim_performance();
        self.smoother.snap();
        self.routing.follow(&self.params.matrix, 1.0);
    }

    pub fn set_oversampling(&mut self, oversampling: Oversampling) {
        if oversampling != self.oversampling {
            self.oversampling = oversampling;
            for d in &mut self.decimators {
                d.reset();
            }
        }
    }

    /// Returns to silence: voices, sequencer, controllers and effect tails.
    pub fn silence(&mut self) {
        self.silence_voices();
        self.seq.reset(&self.pattern);
        self.channels = [Expression::default(); MIDI_CHANNELS];
        self.slide = 0.0;
        self.bend = 0.0;
        self.touch = 0.0;
        self.chorus.clear();
        self.delay.clear();
        for d in &mut self.decimators {
            d.reset();
        }
        self.dc = Default::default();
    }

    /// Makes room for another patch: ends every note and echo at once. Call it before the new
    /// settings arrive. Wheels, bender and pedal stay where the player has them.
    ///
    /// The old sound is played on for a few milliseconds, fading, beneath whatever comes next.
    pub fn change_patch(&mut self) {
        let [mut left, mut right] = std::mem::take(&mut self.tail);
        let len = left.len();
        // An unfinished fade from the patch before last goes along.
        for tail in [&mut left, &mut right] {
            tail.copy_within(self.tail_at.., 0);
            tail[len - self.tail_at..].fill(0.0);
        }
        let mut block = [[0.0; BLOCK]; 2];
        let mut at = 0;
        while at < len {
            let n = (len - at).min(BLOCK);
            let [l, r] = &mut block;
            self.render_block(&mut l[..n], &mut r[..n]);
            for i in 0..n {
                let x = 1.0 - (at + i) as f32 / len as f32;
                let gain = x * x * (3.0 - 2.0 * x);
                left[at + i] += l[i] * gain;
                right[at + i] += r[i] * gain;
            }
            at += n;
        }
        self.tail = [left, right];
        self.tail_at = 0;

        let pedal = self.pedal;
        self.silence_voices();
        self.pedal = pedal;
        self.seq.reset(&self.pattern);
        self.chorus.clear();
        self.delay.clear();
        for d in &mut self.decimators {
            d.reset();
        }
        self.dc = Default::default();
        self.settle = (CUT_SETTLE * self.rate) as usize;
    }

    fn silence_voices(&mut self) {
        for v in &mut self.voices {
            v.silence();
        }
        self.ladders = Default::default();
        self.alloc
            .reset(self.params.voice.binaural, self.params.voice.double);
        self.expression = [Expression::default(); VOICES];
        self.pedal = false;
    }

    /// Tempo in use, from the host or the panel.
    pub fn tempo(&self) -> f32 {
        self.tempo as f32
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.is_active()).count()
    }

    /// Reads the panel lights and restarts the peak hold.
    pub fn lights(&mut self) -> Lights {
        let mut voices = 0;
        let mut newest: Option<usize> = None;
        for (i, v) in self.voices.iter().enumerate() {
            if v.is_active() {
                voices |= 1 << i;
                let age = |v: usize| self.alloc.unit(self.alloc.unit_of(v)).started();
                if newest.is_none_or(|n| age(i) > age(n)) {
                    newest = Some(i);
                }
            }
        }
        let (lfo1, env1) = match newest {
            Some(i) => self.voices[i].lights(),
            None => {
                let p = &self.params.lfo1;
                (lfo::lfo1_value(p, self.lfo1, 1, 0, 0.0, &self.waves()), 0.0)
            }
        };
        Lights {
            lfo1,
            env1,
            voices,
            peak: std::mem::take(&mut self.peak),
        }
    }

    // ---- Notes ---------------------------------------------------------------------------------

    /// A key press. Goes to the sequencer or arpeggiator when one is on.
    pub fn note_on(&mut self, id: NoteId, velocity: f32) {
        let velocity = velocity.clamp(0.0, 1.0);
        if self.pattern.is_recording() {
            self.seq.record_on(id.note);
        } else if self.seq.is_on() {
            self.seq.key_on(id.note, velocity);
            return;
        }
        self.play(id, velocity);
    }

    pub fn note_off(&mut self, id: NoteId) {
        if self.pattern.is_recording() {
            self.seq.record_off(&self.pattern);
        } else {
            self.seq.abandon_recording();
        }
        self.seq.key_off(id.note, &self.pattern);
        self.stop(id);
    }

    fn play(&mut self, id: NoteId, velocity: f32) {
        let mode = self.params.voice.mode;
        if is_mono(mode) {
            let overlapping = !self.alloc.held().is_empty();
            self.alloc.push_held(id, velocity);
            let restart = !(mode == VoiceMode::Legato && overlapping);
            self.play_mono(id, velocity, restart);
            return;
        }

        if mode == VoiceMode::Poly2 {
            for u in 0..self.alloc.unit_count() {
                let unit = *self.alloc.unit(u);
                if unit.sounding && !unit.gate && !unit.pedal {
                    for v in self.alloc.voices_of(u) {
                        self.voices[v].choke();
                    }
                }
            }
        }
        let unit = self.alloc.pick(id);
        self.start_unit(unit, id, velocity, 0.0, 1.0);
    }

    fn stop(&mut self, id: NoteId) {
        if is_mono(self.params.voice.mode) {
            let was_top = self.alloc.held().last().is_some_and(|h| h.id.matches(&id));
            self.alloc.remove_held(&id);
            match self.alloc.held().last().copied() {
                Some(h) if was_top => {
                    let restart = self.params.voice.mode != VoiceMode::Legato;
                    self.play_mono(h.id, h.velocity, restart);
                }
                Some(_) => {}
                None => self.release_all_units(),
            }
            return;
        }
        for u in 0..self.alloc.unit_count() {
            let unit = self.alloc.unit(u);
            if unit.gate && unit.id.matches(&id) {
                self.release_unit(u);
            }
        }
    }

    /// The controllers a new note starts with.
    fn expression_of(&self, id: NoteId) -> Expression {
        if self.is_member(id.channel) {
            let state = self.channels[id.channel as usize];
            Expression {
                tuning: state.tuning * self.member_range,
                ..state
            }
        } else {
            // Slide is a plain controller here, so new notes pick up where it stands.
            Expression {
                slide: self.slide,
                ..Expression::default()
            }
        }
    }

    fn start_unit(&mut self, unit: usize, id: NoteId, velocity: f32, offset: f32, gain: f32) {
        let expression = self.expression_of(id);
        self.expression[unit] = expression;
        self.started = self.started.wrapping_add(1);
        let start = Start {
            note: id.note as f32,
            velocity,
            offset,
            gain,
            expression,
            seed: self.started,
        };
        for v in self.alloc.voices_of(unit) {
            self.voices[v].start(&start, self.lfo1, self.lfo2, &self.params);
        }
    }

    /// Sustain pedal.
    pub fn sustain(&mut self, down: bool) {
        self.pedal = down;
        if !down {
            for u in 0..self.alloc.unit_count() {
                if self.alloc.unit(u).pedal {
                    self.alloc.unit_mut(u).pedal = false;
                    for v in self.alloc.voices_of(u) {
                        self.voices[v].release();
                    }
                }
            }
        }
    }

    /// Lets every note ring out, as if all keys and pedals were released.
    pub fn all_notes_off(&mut self) {
        self.pedal = false;
        self.seq.reset(&self.pattern);
        self.alloc.clear_held();
        self.release_all_units();
    }

    /// Cuts one note off almost immediately.
    pub fn choke(&mut self, id: NoteId) {
        self.alloc.remove_held(&id);
        for u in 0..self.alloc.unit_count() {
            let unit = self.alloc.unit(u);
            if unit.sounding && unit.id.matches(&id) {
                self.alloc.unit_mut(u).gate = false;
                self.alloc.unit_mut(u).pedal = false;
                for v in self.alloc.voices_of(u) {
                    self.voices[v].choke();
                }
            }
        }
    }

    fn release_unit(&mut self, unit: usize) {
        self.alloc.unit_mut(unit).gate = false;
        self.alloc.unit_mut(unit).pedal = self.pedal;
        if !self.pedal {
            for v in self.alloc.voices_of(unit) {
                self.voices[v].release();
            }
        }
    }

    fn release_all_units(&mut self) {
        for u in 0..self.alloc.unit_count() {
            if self.alloc.unit(u).gate || (self.alloc.unit(u).pedal && !self.pedal) {
                self.release_unit(u);
            }
        }
    }

    fn play_mono(&mut self, id: NoteId, velocity: f32, restart: bool) {
        let units = self.alloc.stack_size();
        let (count, intervals) = if self.params.voice.mode == VoiceMode::Unison {
            unison_layout(self.params.voice.unison, units)
        } else {
            (1, [0.0; VOICES])
        };
        let gain = 1.0 / (count as f32).sqrt();
        for u in 0..count {
            // A few cents apart, symmetric around the played pitch.
            let place = if count > 1 {
                2.0 * u as f32 / (count - 1) as f32 - 1.0
            } else {
                0.0
            };
            let offset = intervals[u] + 0.07 * place;
            let playing = self.alloc.unit(u).sounding && self.alloc.unit(u).gate;
            self.alloc.claim(u, id);
            if restart || !playing {
                self.start_unit(u, id, velocity, offset, gain);
            } else {
                // The new key brings its own bend, pressure and slide.
                self.expression[u] = self.expression_of(id);
                self.push_expression(u);
                for v in self.alloc.voices_of(u) {
                    self.voices[v].retune(id.note as f32, &self.params);
                }
            }
        }
    }

    fn apply(&mut self, event: SeqEvent) {
        let id = |note| NoteId::new(SEQ_CHANNEL, note);
        match event {
            SeqEvent::On { note, velocity } => self.play(id(note), velocity),
            SeqEvent::Off { note } => self.stop(id(note)),
            SeqEvent::Slide { from, to } => {
                for u in 0..self.alloc.unit_count() {
                    if self.alloc.unit(u).gate && self.alloc.unit(u).id.matches(&id(from)) {
                        self.alloc.unit_mut(u).id = id(to);
                        for v in self.alloc.voices_of(u) {
                            self.voices[v].retune(to as f32, &self.params);
                        }
                    }
                }
                self.alloc.rename_held(&id(from), id(to));
            }
        }
    }

    // ---- Controllers ---------------------------------------------------------------------------

    /// MPE with the usual layout: channels 2 to 16 carry one note each and their bend, pressure and
    /// slide only affect that note. Channel 1 stays global.
    pub fn set_mpe(&mut self, on: bool) {
        self.set_mpe_members(if on { MPE_MEMBERS } else { 0 });
    }

    /// Picks the channels that carry one note each, as a mask. All others are global.
    pub fn set_mpe_members(&mut self, members: u16) {
        if members == self.members {
            return;
        }
        self.members = members;
        self.bend = 0.0;
        self.touch = 0.0;
        // Notes may already be playing when a host or controller announces MPE.
        for u in 0..self.alloc.unit_count() {
            let unit = *self.alloc.unit(u);
            if unit.gate && self.is_member(unit.id.channel) {
                self.expression[u] = self.expression_of(unit.id);
                self.push_expression(u);
            }
        }
    }

    /// How far a full bend on a member channel goes, in semitones.
    pub fn set_mpe_bend_range(&mut self, semitones: f32) {
        self.member_range = semitones.clamp(0.0, 96.0);
    }

    fn is_member(&self, channel: u8) -> bool {
        (channel as usize) < MIDI_CHANNELS && self.members >> channel & 1 == 1
    }

    /// Pitch wheel, `-1..=1`.
    pub fn pitch_bend(&mut self, channel: u8, value: f32) {
        let value = value.clamp(-1.0, 1.0);
        if let Some(state) = self.channels.get_mut(channel as usize) {
            state.tuning = value;
        }
        if self.is_member(channel) {
            let tuning = value * self.member_range;
            self.member(channel, |e| e.tuning = tuning);
        } else {
            self.bend = value;
        }
    }

    /// Channel aftertouch, `0..=1`.
    pub fn channel_pressure(&mut self, channel: u8, value: f32) {
        let value = value.clamp(0.0, 1.0);
        if let Some(state) = self.channels.get_mut(channel as usize) {
            state.pressure = value;
        }
        if self.is_member(channel) {
            self.member(channel, |e| e.pressure = value);
        } else {
            self.touch = value;
        }
    }

    /// CC 74, `0..=1`.
    pub fn slide(&mut self, channel: u8, value: f32) {
        let value = (value * 2.0 - 1.0).clamp(-1.0, 1.0);
        if let Some(state) = self.channels.get_mut(channel as usize) {
            state.slide = value;
        }
        if self.is_member(channel) {
            self.member(channel, |e| e.slide = value);
        } else {
            self.slide = value;
            for u in 0..self.alloc.unit_count() {
                if !self.is_member(self.alloc.unit(u).id.channel) {
                    self.expression[u].slide = value;
                    self.push_expression(u);
                }
            }
        }
    }

    /// Modulation wheel, `0..=1`.
    pub fn mod_wheel(&mut self, value: f32) {
        self.wheel = value.clamp(0.0, 1.0);
    }

    /// Expression addressed to one note, from the host's own note-expression events.
    pub fn note_control(&mut self, id: NoteId, control: NoteControl) {
        for u in 0..self.alloc.unit_count() {
            let unit = self.alloc.unit(u);
            if unit.sounding && unit.id.matches(&id) {
                let e = &mut self.expression[u];
                match control {
                    NoteControl::Tuning(x) => e.tuning = x.clamp(-120.0, 120.0),
                    NoteControl::Pressure(x) => e.pressure = x.clamp(0.0, 1.0),
                    NoteControl::Slide(x) => e.slide = (x * 2.0 - 1.0).clamp(-1.0, 1.0),
                    NoteControl::Gain(x) => e.gain = x.clamp(0.0, 4.0),
                    NoteControl::Pan(x) => e.pan = x.clamp(-1.0, 1.0),
                }
                self.push_expression(u);
            }
        }
    }

    fn member(&mut self, channel: u8, edit: impl Fn(&mut Expression)) {
        for u in 0..self.alloc.unit_count() {
            let unit = self.alloc.unit(u);
            // A note already released keeps the pitch it had.
            if unit.gate && unit.id.channel == channel {
                edit(&mut self.expression[u]);
                self.push_expression(u);
            }
        }
    }

    fn push_expression(&mut self, unit: usize) {
        for v in self.alloc.voices_of(unit) {
            self.voices[v].express(self.expression[unit]);
        }
    }

    fn aim_performance(&mut self) {
        let b = &self.params.bend;
        self.smoother.set(Ctl::Wheel, self.wheel);
        self.smoother.set(Ctl::Touch, self.touch);
        self.smoother.set(Ctl::Bend, self.bend * b.range);
        self.smoother
            .set(Ctl::BendVcf, self.bend * 4.0 * b.vcf * b.vcf);
    }

    // ---- Audio ---------------------------------------------------------------------------------

    /// Fills both channels. Never allocates, locks or blocks.
    ///
    /// `transport` describes the host at the first sample; use the default when there is none.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], transport: &Transport) {
        let total = left.len().min(right.len());
        self.tempo = self.seq.sync(transport, self.rate);
        self.aim_performance();
        self.lock_lfo1(transport);
        if self.settle > 0 {
            self.settle = self.settle.saturating_sub(total);
            self.snap_params();
            self.delay.jump();
        }

        let mut start = 0;
        while start < total {
            let mut n = (total - start).min(BLOCK);
            if self.seq.is_running() {
                let pattern = self.pattern.clone();
                for e in self.seq.fire(&pattern).iter() {
                    self.apply(e);
                }
                n = n.min(self.seq.until_next());
            }
            self.render_block(&mut left[start..start + n], &mut right[start..start + n]);
            self.seq.advance(n);
            start += n;
        }
        let fading = (self.tail[0].len() - self.tail_at).min(total);
        for (tail, out) in self.tail.iter().zip([&mut *left, &mut *right]) {
            for (x, old) in out
                .iter_mut()
                .zip(&tail[self.tail_at..self.tail_at + fading])
            {
                *x += old;
            }
        }
        self.tail_at += fading;
        for (peak, out) in self.peak.iter_mut().zip([left, right]) {
            *peak = out.iter().fold(*peak, |m, x| m.max(x.abs()));
        }
    }

    fn lfo1_beats(&self) -> f64 {
        DIVISIONS[division_at(self.params.lfo1.rate)].1
    }

    fn lfo1_hz(&self) -> f32 {
        if self.params.sync {
            (self.tempo / 60.0 / self.lfo1_beats()) as f32
        } else {
            lfo::lfo1_hz(self.params.lfo1.range, self.params.lfo1.rate)
        }
    }

    /// With SYNC on and the host running, LFO 1 follows the song position itself, so it lands in
    /// the same place on every pass.
    fn lock_lfo1(&mut self, transport: &Transport) {
        if self.params.sync && self.params.seq.external && transport.playing {
            if let Some(beats) = transport.beats {
                self.lfo1 = (beats.max(0.0) / self.lfo1_beats() * 4_294_967_296.0) as u64;
            }
        }
    }

    fn render_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len();
        let factor = self.oversampling.factor();
        let len = n * factor;
        self.smoother.run(&mut self.frames[..n]);
        self.routing.follow(
            &self.params.matrix,
            1.0 - exp2(-(n as f32) / (0.004 * self.rate)),
        );
        for channel in self.bus.iter_mut() {
            channel[..len].fill(0.0);
        }

        let binaural = self.alloc.is_binaural();
        let lfo1_hz = self.lfo1_hz();
        let cx = Context {
            params: &self.params,
            frames: &self.frames[..n],
            routing: &self.routing,
            waves: Waves {
                bank: &self.bank,
                user: &self.user_wave,
            },
            rate: self.rate,
            oversampling: factor,
            binaural,
            lfo1_hz,
            lfo1_position: self.lfo1,
            lfo2_phase: self.lfo2,
        };
        // With binaural off, the LR PHASE fader spreads the voices instead.
        let spread = self.frames[n - 1][Ctl::LfoPhase as usize].clamp(0.0, 1.0);
        let drive = self.params.vcf.drive;
        let compensation = filter::compensation(drive);
        for (group, ladder) in self.ladders.iter_mut().enumerate() {
            let voices = &mut self.voices[group * LANES..(group + 1) * LANES];
            if !voices.iter().any(Voice::is_active) {
                self.pan[group * LANES..(group + 1) * LANES].fill(None);
                continue;
            }
            let lanes = &mut *self.lanes;
            // Channel gains at the start of the block and their change per sample.
            let mut gain: [Lanes; 2] = [[0.0; LANES]; 2];
            let mut slope: [Lanes; 2] = [[0.0; LANES]; 2];
            for (lane, voice) in voices.iter_mut().enumerate() {
                if !voice.is_active() {
                    lanes.idle(lane);
                    self.pan[group * LANES + lane] = None;
                    continue;
                }
                voice.render(&cx, lane, lanes);
                if !voice.is_active() {
                    ladder.clear(lane);
                }
                let side = if lane % 2 == 0 { -1.0 } else { 1.0 };
                let goal = if binaural {
                    side
                } else {
                    (side * spread + voice.pan()).clamp(-1.0, 1.0)
                };
                let last = &mut self.pan[group * LANES + lane];
                let ends =
                    [last.unwrap_or(goal), goal].map(|p| [(1.0 - p).min(1.0), (1.0 + p).min(1.0)]);
                *last = Some(goal);
                for c in 0..2 {
                    gain[c][lane] = ends[0][c];
                    slope[c][lane] = (ends[1][c] - ends[0][c]) / len as f32;
                }
            }

            let [bus_left, bus_right] = &mut *self.bus;
            for i in 0..len {
                let k = &lanes.feedback[i / factor];
                let mut x = lanes.input[i];
                for lane in 0..LANES {
                    x[lane] = filter::overdrive(x[lane], drive);
                }
                let x = ladder.tick(&x, &lanes.coefficient[i], k, compensation);
                let mut y: [Lanes; 2] = [[0.0; LANES]; 2];
                for lane in 0..LANES {
                    // The amplifier runs out of headroom gently.
                    let v = tanh(x[lane] * lanes.gain[i][lane] * 0.5) * 2.0;
                    y[0][lane] = v * gain[0][lane];
                    y[1][lane] = v * gain[1][lane];
                    gain[0][lane] += slope[0][lane];
                    gain[1][lane] += slope[1][lane];
                }
                bus_left[i] += y[0][0] + y[0][1] + y[0][2] + y[0][3];
                bus_right[i] += y[1][0] + y[1][1] + y[1][2] + y[1][3];
            }
            ladder.settle();
        }
        for u in 0..self.alloc.unit_count() {
            if self.alloc.unit(u).sounding
                && !self.alloc.voices_of(u).any(|v| self.voices[v].is_active())
            {
                self.alloc.unit_mut(u).sounding = false;
            }
        }

        let gain = if is_mono(self.params.voice.mode) {
            MONO_GAIN
        } else {
            VOICE_GAIN
        };
        for (c, out) in [&mut *left, &mut *right].into_iter().enumerate() {
            self.decimators[c].process(&mut self.bus[c][..], n, self.oversampling);
            for i in 0..n {
                out[i] = self.dc[c].tick(self.bus[c][i], self.dc_coef) * gain;
            }
            self.dc[c].low = flush(self.dc[c].low);
        }

        let fx = &self.params.fx;
        self.chorus.process(left, right, fx.chorus);
        let seconds = if self.params.sync {
            synced_delay(DIVISIONS[delay_division(fx.delay_time)].1, self.tempo)
        } else {
            delay_seconds(fx.delay_time)
        };
        let settings = DelaySettings {
            seconds,
            feedback: fx.delay_feedback,
            level: fx.delay_level,
            freeze: fx.delay_freeze,
        };
        self.delay.process(left, right, &settings);
        for i in 0..n {
            let volume = self.frames[i][Ctl::Volume as usize];
            left[i] = flush(left[i] * volume);
            right[i] = flush(right[i] * volume);
        }

        // Free-running modulators.
        if self.params.lfo1.range != Lfo1Range::Track {
            let step = lfo::to_step(lfo1_hz / (self.rate * factor as f32));
            self.lfo1 = self.lfo1.wrapping_add(step * len as u64);
        }
        self.lfo2 = (self.lfo2 + self.params.lfo2.hz * n as f32 / self.rate).fract();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ChorusMode;

    fn run(s: &mut SynthLayer, samples: usize) -> (Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![0.0; samples], vec![0.0; samples]);
        s.process(&mut l, &mut r, &Transport::default());
        (l, r)
    }

    #[test]
    fn layers_are_independent() {
        let mut a = SynthLayer::new(48_000.0, 1);
        let mut b = SynthLayer::new(48_000.0, 2);
        a.note_on(NoteId::new(0, 60), 1.0);
        assert!(
            run(&mut b, 4_800).0.iter().all(|x| *x == 0.0),
            "layer B heard layer A's note"
        );
        assert!(run(&mut a, 4_800).0.iter().any(|x| x.abs() > 0.01));
    }

    #[test]
    fn a_new_patch_starts_from_silence() {
        let mut old = LayerParams::default();
        old.env2.release = 6.0;
        old.fx.chorus = ChorusMode::Both;
        old.fx.delay_level = 0.8;
        old.fx.delay_feedback = 0.95;
        let mut new = LayerParams::default();
        new.fx.delay_level = 0.8;
        new.fx.delay_feedback = 0.95;

        let mut s = SynthLayer::new(48_000.0, 1);
        s.set_params(&old);
        s.snap_params();
        for n in [48, 55, 64] {
            s.note_on(NoteId::new(0, n), 1.0);
        }
        let before = run(&mut s, 48_000).0;
        let step = |x: &[f32]| x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));

        // Twice in a row, as when clicking through a list.
        s.change_patch();
        let mut after = run(&mut s, 48).0;
        s.change_patch();
        // The settings arrive a little later.
        after.extend(run(&mut s, 64).0);
        s.set_params(&new);
        after.extend(run(&mut s, 48_000).0);
        assert_eq!(s.active_voices(), 0);
        let fade = (2.0 * CUT_FADE * 48_000.0) as usize;
        assert!(after[..20].iter().any(|x| x.abs() > 0.001), "cut off hard");
        assert!(
            after[fade..].iter().all(|x| *x == 0.0),
            "the old sound goes on"
        );
        let joined: Vec<f32> = before[47_990..].iter().chain(&after).copied().collect();
        let (now, usual) = (step(&joined), step(&before));
        assert!(now < usual * 1.5, "a click: {now} after {usual}");

        s.note_on(NoteId::new(0, 60), 1.0);
        assert!(run(&mut s, 4_800).0.iter().any(|x| x.abs() > 0.01));
    }

    #[test]
    fn a_note_right_after_a_new_patch_sounds_like_the_patch() {
        // Settings that normally glide have to be there from the first sample.
        let mut old = LayerParams::default();
        old.vcf.cutoff_hz = 60.0;
        old.fx.delay_time = 0.9;
        let mut new = LayerParams::default();
        new.voice.drift = 0.0;
        new.vcf.cutoff_hz = 9_000.0;
        new.fx.delay_time = 0.2;
        new.fx.delay_level = 0.5;
        let play = |before: &LayerParams| {
            let mut s = SynthLayer::new(48_000.0, 1);
            s.set_params(before);
            s.snap_params();
            s.change_patch();
            s.set_params(&new);
            s.note_on(NoteId::new(0, 60), 1.0);
            run(&mut s, 24_000).0
        };
        let (same, other) = (play(&new), play(&old));
        for (i, (a, b)) in same.iter().zip(&other).enumerate() {
            assert!((a - b).abs() < 1.0e-4, "sample {i}: {b} instead of {a}");
        }
    }

    #[test]
    fn pedal_holds_notes() {
        let mut s = SynthLayer::new(48_000.0, 1);
        let id = NoteId::new(0, 60);
        s.sustain(true);
        s.note_on(id, 1.0);
        s.note_off(id);
        run(&mut s, 24_000);
        assert_eq!(s.active_voices(), 2);
        s.sustain(false);
        run(&mut s, 24_000);
        assert_eq!(s.active_voices(), 0);
    }

    #[test]
    fn polyphony_matches_the_mode() {
        let mut p = LayerParams::default();
        for (binaural, double, notes) in [
            (true, false, 6),
            (false, false, 12),
            (true, true, 12),
            (false, true, 24),
        ] {
            p.voice.binaural = binaural;
            p.voice.double = double;
            let mut s = SynthLayer::new(48_000.0, 1);
            s.set_params(&p);
            for n in 0..30 {
                s.note_on(NoteId::new(0, 40 + n), 1.0);
            }
            assert_eq!(s.alloc.unit_count(), notes);
            assert_eq!(s.active_voices(), if double { 24 } else { 12 });
            let (l, _) = run(&mut s, 4_800);
            assert!(l.iter().all(|x| x.is_finite()));
            assert_eq!(s.lights().voices.count_ones() as usize, s.active_voices());
        }
    }

    #[test]
    fn extra_voices_change_nothing_until_they_are_needed() {
        for mode in [VoiceMode::Poly1, VoiceMode::Unison] {
            let render = |double: bool| {
                let mut p = LayerParams::default();
                p.voice.mode = mode;
                p.voice.double = double;
                let mut s = SynthLayer::new(48_000.0, 1);
                s.set_params(&p);
                s.snap_params();
                for n in 0..6 {
                    s.note_on(NoteId::new(0, 48 + 4 * n), 0.8);
                }
                run(&mut s, 9_600)
            };
            assert_eq!(render(false), render(true), "{mode:?}");
        }
    }

    #[test]
    fn legato_returns_to_the_held_note() {
        let mut p = LayerParams::default();
        p.voice.mode = VoiceMode::Legato;
        let mut s = SynthLayer::new(48_000.0, 1);
        s.set_params(&p);
        s.note_on(NoteId::new(0, 60), 1.0);
        s.note_on(NoteId::new(0, 67), 1.0);
        s.note_off(NoteId::new(0, 67));
        assert_eq!(s.alloc.unit(0).id.note, 60);
        assert!(s.alloc.unit(0).gate);
        s.note_off(NoteId::new(0, 60));
        assert!(!s.alloc.unit(0).gate);
    }

    #[test]
    fn first_note_keeps_its_ears_apart() {
        // A first note must start like any later one. The oscillator restart itself differs for a
        // couple of samples, depending on where the previous cycle was cut.
        let mut p = LayerParams::default();
        p.voice.mode = VoiceMode::Solo;
        p.voice.drift = 0.0;
        p.dds1.super_mode = crate::params::SuperMode::Half;
        let mut s = SynthLayer::new(48_000.0, 1);
        s.set_params(&p);
        s.snap_params();
        let mut starts = Vec::new();
        for _ in 0..2 {
            s.note_on(NoteId::new(0, 60), 1.0);
            starts.push(run(&mut s, 128).0);
            s.note_off(NoteId::new(0, 60));
            run(&mut s, 48_000);
        }
        for (a, b) in starts[0].iter().zip(&starts[1]).skip(36) {
            assert!((a - b).abs() < 1.0e-3, "{a} then {b}");
        }
    }

    #[test]
    fn mpe_keeps_notes_separate() {
        let mut s = SynthLayer::new(48_000.0, 1);
        s.set_mpe(true);
        s.note_on(NoteId::new(1, 60), 1.0);
        s.note_on(NoteId::new(2, 64), 1.0);
        s.pitch_bend(2, 0.25);
        s.channel_pressure(1, 0.7);
        assert_eq!(
            (s.expression[0].tuning, s.expression[1].tuning),
            (0.0, 12.0)
        );
        assert_eq!(
            (s.expression[0].pressure, s.expression[1].pressure),
            (0.7, 0.0)
        );
        assert_eq!(s.bend, 0.0);
        s.pitch_bend(0, 1.0);
        assert_eq!(s.bend, 1.0);
    }

    #[test]
    fn mpe_reaches_notes_that_already_play() {
        let mut s = SynthLayer::new(48_000.0, 1);
        s.note_on(NoteId::new(1, 60), 1.0);
        s.pitch_bend(1, 0.5);
        assert_eq!((s.bend, s.expression[0].tuning), (0.5, 0.0));
        s.set_mpe(true);
        assert_eq!((s.bend, s.expression[0].tuning), (0.0, 24.0));
    }

    #[test]
    fn a_slurred_mpe_note_brings_its_own_bend() {
        let mut p = LayerParams::default();
        p.voice.mode = VoiceMode::Legato;
        let mut s = SynthLayer::new(48_000.0, 1);
        s.set_params(&p);
        s.set_mpe(true);
        s.note_on(NoteId::new(1, 60), 1.0);
        s.pitch_bend(1, 0.25);
        s.note_on(NoteId::new(2, 64), 1.0);
        assert_eq!(s.expression[0].tuning, 0.0);
        s.note_off(NoteId::new(2, 64));
        assert_eq!(s.expression[0].tuning, 12.0);
    }
}
