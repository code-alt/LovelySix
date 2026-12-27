//! One voice up to the low-pass filter: modulators, two oscillators, mixer, high-pass and the control
//! signals for the filter and amplifier. A binaural note uses two voices, one per ear, that share
//! nothing but the note.

use crate::env::{EnvSettings, Envelope};
use crate::filter::{self, HighPass, HighPassFilter, Lanes};
use crate::lfo::{self, Lfo2, Position};
use crate::math::{exp2, exp2x4, lerp, tan, Rng};
use crate::matrix::{Dest, Routing, Source, FAST, SOURCES};
use crate::osc::{Dds1, Dds1Shape, Dds2, LANES, SUPER_FULL, SUPER_HALF, SUPER_SPREAD};
use crate::oversample::MAX_FACTOR;
use crate::params::{
    Ctl, Dds2Mode, Env1Mode, FilterEnv, Frame, LayerParams, Lfo1Audio, Lfo1Mode, Lfo1Range,
    Lfo2Trigger, SpreadSource, SuperMode, VcaEnv,
};
use crate::wavetable::Waves;
use crate::BLOCK;

/// Detune of the widest sister at full DETUNE, in octaves (about 90 cents).
const DETUNE_RANGE: f32 = 0.075;
/// Exponential cross-mod range at full fader, in octaves.
const CROSS_MOD_RANGE: f32 = 4.0;
/// Linear FM index at full fader.
const LINEAR_FM_INDEX: f32 = 8.0;
const GATE_RELEASE_SECONDS: f32 = 2.0;
const MAX_CUTOFF_OCTAVE: f32 = 14.45;
/// Octaves from one end of the LFO 2 rate fader to the other.
const LFO2_RANGE: f32 = 9.0;
/// Longest time the matrix can stretch a stage to, in seconds.
const LONGEST: f32 = 20.0;

/// Where the wheels, pedal and bender stand.
#[derive(Clone, Copy, Debug, Default)]
pub struct Controllers {
    pub touch: f32,
    pub wheel: f32,
    pub pedal: f32,
    /// `-1..=1`.
    pub bender: f32,
}

/// Fader positions after modulation that hold for a whole block.
#[derive(Clone, Copy, Debug)]
struct Moved {
    env1: EnvSettings,
    env2: EnvSettings,
    glide: f32,
    lfo1_delay: f32,
    lfo2_hz: f32,
    lfo2_delay: f32,
}

/// Added to the smoothed controls because the matrix moves their faders.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Shift {
    lfo1_pitch: f32,
    vcf_env: f32,
    vcf_lfo1: f32,
    vcf_dds2: f32,
    vca_lfo1: f32,
    phase: f32,
}

impl Shift {
    /// `t` of the way from here to `goal`.
    #[inline(always)]
    fn towards(&self, goal: &Self, t: f32) -> Self {
        Self {
            lfo1_pitch: lerp(self.lfo1_pitch, goal.lfo1_pitch, t),
            vcf_env: lerp(self.vcf_env, goal.vcf_env, t),
            vcf_lfo1: lerp(self.vcf_lfo1, goal.vcf_lfo1, t),
            vcf_dds2: lerp(self.vcf_dds2, goal.vcf_dds2, t),
            vca_lfo1: lerp(self.vca_lfo1, goal.vca_lfo1, t),
            phase: lerp(self.phase, goal.phase, t),
        }
    }
}

/// Moves a time fader by a part of its travel. Time faders cover four decades from 1 ms on. Below
/// that a wait is off.
fn stretch(seconds: f32, by: f32) -> f32 {
    if by == 0.0 {
        return seconds;
    }
    const DECADES: f32 = 4.0 * std::f32::consts::LOG2_10;
    let moved = seconds.max(0.001) * exp2(DECADES * by);
    if moved <= 0.001 {
        0.0
    } else {
        moved.min(LONGEST)
    }
}

/// Block-wide values shared by every voice.
pub struct Context<'a> {
    pub params: &'a LayerParams,
    pub frames: &'a [Frame],
    pub routing: &'a Routing,
    pub waves: Waves<'a>,
    /// Host sample rate.
    pub rate: f32,
    pub oversampling: usize,
    pub binaural: bool,
    /// LFO 1 rate before per-voice modulation. Ignored in the TRACK range.
    pub lfo1_hz: f32,
    /// Position of the free-running LFO 1 at the start of the block.
    pub lfo1_position: Position,
    pub lfo2_phase: f32,
}

/// What four voices hand to the filter bank: one lane per voice.
pub struct LaneBlock {
    /// Mixer output, filter coefficient and amplifier gain at the oversampled rate.
    pub input: [Lanes; BLOCK * MAX_FACTOR],
    pub coefficient: [Lanes; BLOCK * MAX_FACTOR],
    pub gain: [Lanes; BLOCK * MAX_FACTOR],
    /// Ladder feedback at the host rate.
    pub feedback: [Lanes; BLOCK],
}

impl LaneBlock {
    pub fn new() -> Self {
        Self {
            input: [[0.0; 4]; BLOCK * MAX_FACTOR],
            coefficient: [[0.0; 4]; BLOCK * MAX_FACTOR],
            gain: [[0.0; 4]; BLOCK * MAX_FACTOR],
            feedback: [[0.0; 4]; BLOCK],
        }
    }

    /// Silences a lane whose voice is not playing.
    pub fn idle(&mut self, lane: usize) {
        for i in 0..BLOCK * MAX_FACTOR {
            self.input[i][lane] = 0.0;
            self.coefficient[i][lane] = 0.01;
            self.gain[i][lane] = 0.0;
        }
        for k in &mut self.feedback {
            k[lane] = 0.0;
        }
    }
}

impl Default for LaneBlock {
    fn default() -> Self {
        Self::new()
    }
}

/// Fixed differences between "identical" analog voices, all roughly in `-1..=1`.
#[derive(Clone, Copy, Debug)]
struct Tolerance {
    pitch: f32,
    cutoff: f32,
    resonance: f32,
    time: f32,
    gain: f32,
}

/// Per-note controllers, from MPE or host note expression.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Expression {
    /// Semitones.
    pub tuning: f32,
    /// `0..=1`.
    pub pressure: f32,
    /// `-1..=1`, 0 at rest.
    pub slide: f32,
    /// Linear.
    pub gain: f32,
    /// `-1..=1`.
    pub pan: f32,
}

impl Default for Expression {
    fn default() -> Self {
        Self {
            tuning: 0.0,
            pressure: 0.0,
            slide: 0.0,
            gain: 1.0,
            pan: 0.0,
        }
    }
}

/// How a voice should begin a note.
#[derive(Clone, Copy, Debug)]
pub struct Start {
    pub note: f32,
    pub velocity: f32,
    /// Semitone offset within a unison stack, and that stack's gain.
    pub offset: f32,
    pub gain: f32,
    /// Whether to slide over from the pitch this voice had before.
    pub glide: bool,
    pub expression: Expression,
    /// Shared by both voices of a pair so their random LFOs agree.
    pub seed: u32,
}

#[derive(Clone, Debug)]
pub struct Voice {
    /// 0 for the left ear, 1 for the right.
    side: usize,
    dds1: Dds1,
    dds2: Dds2,
    high_pass: HighPassFilter,
    env1: Envelope,
    env2: Envelope,
    /// Stands in for ENV 2 at the amplifier in the fixed-envelope positions.
    gate_env: Envelope,
    lfo1: Position,
    lfo1_seed: u32,
    /// Seconds since the key press, for the fade-in of LFO 1.
    lfo1_age: f32,
    lfo2: Lfo2,
    /// What the matrix does to this voice's faders, and the sources behind it.
    moved: Moved,
    shift: Shift,
    values: [f32; SOURCES],
    /// Averages of LFO 1, LFO 2 and DDS 2 over the last block.
    average: [f32; 3],
    /// Latest modulator outputs, for destinations that update at the host rate.
    lfo1_out: f32,
    dds2_out: f32,
    /// Current and destination note number, for glide.
    pitch: f32,
    pitch_target: f32,
    stack_offset: f32,
    stack_gain: f32,
    velocity: f32,
    expression: Expression,
    expression_target: Expression,
    active: bool,
    restart_dds2: bool,
    amp: f32,
    pan: f32,
    tolerance: Tolerance,
    drift: [f32; 2],
    drift_target: [f32; 2],
    drift_left: f32,
    rng: Rng,
}

impl Voice {
    pub fn new(index: usize, seed: u32, rate: f32) -> Self {
        let mut rng = Rng::new(seed ^ (index as u32 + 1).wrapping_mul(0x0101_4AF3));
        let tolerance = Tolerance {
            pitch: rng.bipolar(),
            cutoff: rng.bipolar(),
            resonance: rng.bipolar(),
            time: rng.bipolar(),
            gain: rng.bipolar(),
        };
        Self {
            side: index % 2,
            dds1: Dds1::new(rng.next_u32()),
            dds2: Dds2::new(rng.next_u32()),
            high_pass: HighPassFilter::default(),
            env1: Envelope::new(rate),
            env2: Envelope::new(rate),
            gate_env: Envelope::new(rate),
            lfo1: 0,
            lfo1_seed: 0,
            lfo1_age: 0.0,
            lfo2: Lfo2::default(),
            moved: Moved {
                env1: EnvSettings::default(),
                env2: EnvSettings::default(),
                glide: 0.0,
                lfo1_delay: 0.0,
                lfo2_hz: 5.0,
                lfo2_delay: 0.0,
            },
            shift: Shift::default(),
            values: [0.0; SOURCES],
            average: [0.0; 3],
            lfo1_out: 0.0,
            dds2_out: 0.0,
            pitch: 60.0,
            pitch_target: 60.0,
            stack_offset: 0.0,
            stack_gain: 1.0,
            velocity: 1.0,
            expression: Expression::default(),
            expression_target: Expression::default(),
            active: false,
            restart_dds2: false,
            amp: 0.0,
            pan: 0.0,
            tolerance,
            drift: [rng.bipolar(), rng.bipolar()],
            drift_target: [rng.bipolar(), rng.bipolar()],
            drift_left: 0.0,
            rng,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Pan position of this voice at the end of the last block, `-1..=1`.
    pub fn pan(&self) -> f32 {
        self.pan
    }

    /// The note number sounding now, somewhere on the way during a glide.
    #[cfg(test)]
    pub fn pitch(&self) -> f32 {
        self.pitch
    }

    /// How far the matrix has moved the LR PHASE fader for this voice.
    pub fn phase_shift(&self) -> f32 {
        self.shift.phase
    }

    /// The matrix sources as this voice last had them. Only kept while slow routes are in use.
    pub fn values(&self) -> &[f32; SOURCES] {
        &self.values
    }

    /// Latest LFO 1 and ENV 1 values, for the panel lights.
    pub fn lights(&self) -> (f32, f32) {
        (self.lfo1_out, self.env1.level())
    }

    /// Starts or restarts the voice. State is kept, so stealing a sounding voice does not click.
    pub fn start(
        &mut self,
        s: &Start,
        cx_lfo1: Position,
        lfo2_phase: f32,
        p: &LayerParams,
        routing: &Routing,
        controllers: &Controllers,
    ) {
        let fresh = !self.active;
        self.stack_offset = s.offset;
        self.stack_gain = s.gain;
        self.velocity = s.velocity;
        self.expression_target = s.expression;
        if fresh {
            self.expression = s.expression;
            self.pan = s.expression.pan;
            self.average = [0.0; 3];
        }
        // Velocity and the like have to reach the envelope times before the envelopes start.
        self.pitch_target = s.note;
        let goal = self.follow_matrix(p, routing, controllers);
        if fresh {
            self.shift = goal;
        }
        self.retune(s.note);
        if !s.glide {
            self.pitch = s.note;
        }
        self.active = true;
        if fresh {
            self.dds2.reset();
        } else {
            self.restart_dds2 = true;
        }
        if p.dds1.super_mode == SuperMode::Half {
            self.dds1.reset_phase();
        }
        match p.lfo1.mode {
            Lfo1Mode::Free => {
                self.lfo1 = cx_lfo1;
                self.lfo1_seed = 0;
            }
            Lfo1Mode::Once | Lfo1Mode::Reset => {
                self.lfo1 = 0;
                self.lfo1_seed = s.seed;
            }
        }
        self.lfo1_age = 0.0;
        self.lfo2.restart(lfo2_phase);
        self.configure(p);
        self.env1.gate_on();
        self.env2.gate_on();
        self.gate_env.gate_on();
    }

    /// Changes pitch without touching the envelopes.
    pub fn retune(&mut self, note: f32) {
        self.pitch_target = note;
        if self.moved.glide < 1.0e-3 {
            self.pitch = note;
        }
    }

    pub fn express(&mut self, e: Expression) {
        self.expression_target = e;
    }

    pub fn release(&mut self) {
        self.env1.gate_off();
        self.env2.gate_off();
        self.gate_env.gate_off();
    }

    /// Fades out within a few milliseconds.
    pub fn choke(&mut self) {
        self.env1.gate_off();
        self.env2.choke(0.006);
        self.gate_env.choke(0.006);
    }

    pub fn silence(&mut self) {
        self.active = false;
        self.restart_dds2 = false;
        self.amp = 0.0;
        self.env1.reset();
        self.env2.reset();
        self.gate_env.reset();
        self.high_pass = HighPassFilter::default();
    }

    /// Works out where the slow routes of the matrix put this voice's faders. Returns the goal for
    /// those that move smoothly.
    fn follow_matrix(
        &mut self,
        p: &LayerParams,
        routing: &Routing,
        controllers: &Controllers,
    ) -> Shift {
        self.moved = Moved {
            env1: p.env1,
            env2: p.env2,
            glide: p.voice.glide,
            lfo1_delay: p.lfo1.delay,
            lfo2_hz: p.lfo2.hz,
            lfo2_delay: p.lfo2.delay,
        };
        if !routing.is_slow() {
            return Shift::default();
        }
        let e = &self.expression_target;
        let touch = controllers.touch.max(e.pressure);
        let bender = bender(p, controllers.bender, touch);
        self.values = [
            self.env1.level() * polarity(p),
            self.env2.level(),
            self.average[0],
            self.average[1],
            self.average[2],
            self.velocity,
            (self.pitch_target + self.stack_offset - 60.0) / 60.0,
            touch,
            controllers.wheel,
            e.slide,
            controllers.pedal,
            bender.min(0.0),
            bender.max(0.0),
        ];
        let by = |d: Dest| routing.sum(&self.values, d);
        let wait = |seconds: f32, d: Dest| stretch(seconds, by(d));
        let stage = |seconds: f32, d: Dest| stretch(seconds, by(d)).max(0.001);
        let level = |x: f32, d: Dest| (x + by(d)).clamp(0.0, 1.0);
        self.moved = Moved {
            env1: EnvSettings {
                delay: wait(p.env1.delay, Dest::Env1Delay),
                attack: stage(p.env1.attack, Dest::Env1Attack),
                decay: stage(p.env1.decay, Dest::Env1Decay),
                sustain: level(p.env1.sustain, Dest::Env1Sustain),
                release: stage(p.env1.release, Dest::Env1Release),
                ..p.env1
            },
            env2: EnvSettings {
                attack: stage(p.env2.attack, Dest::Env2Attack),
                decay: stage(p.env2.decay, Dest::Env2Decay),
                sustain: level(p.env2.sustain, Dest::Env2Sustain),
                release: stage(p.env2.release, Dest::Env2Release),
                ..p.env2
            },
            glide: wait(p.voice.glide, Dest::Glide),
            lfo1_delay: wait(p.lfo1.delay, Dest::Lfo1Delay),
            lfo2_hz: (p.lfo2.hz * exp2(LFO2_RANGE * by(Dest::Lfo2Rate))).clamp(0.05, 100.0),
            lfo2_delay: wait(p.lfo2.delay, Dest::Lfo2Delay),
        };

        // The curves of these faders are those of `Smoother::aim`.
        let moved = |x: f32, d: Dest, full: f32, power: i32| {
            full * (level(x, d).powi(power) - x.powi(power))
        };
        Shift {
            lfo1_pitch: moved(p.dds_mod.lfo1_pitch, Dest::PitchLfo1, 4.0, 3),
            vcf_env: moved(p.vcf.env, Dest::VcfEnv, 8.0, 1),
            vcf_lfo1: moved(p.vcf.lfo1, Dest::VcfLfo1, 5.0, 2),
            vcf_dds2: moved(p.vcf.dds2, Dest::VcfDds2, 5.0, 2),
            vca_lfo1: moved(p.vca.lfo1, Dest::VcaLfo1, 1.0, 1),
            phase: moved(p.lfo1.phase, Dest::LfoPhase, 1.0, 1),
        }
    }

    fn configure(&mut self, p: &LayerParams) {
        let skew = 1.0 + 0.05 * self.tolerance.time * p.voice.drift;
        let with_skew = |mut s: EnvSettings, fall: f32| {
            s.attack *= skew;
            s.decay *= skew * fall;
            s.release *= skew * fall;
            s
        };
        // Up an octave, full key tracking halves the fall times.
        let fall = exp2(-p.env1_keytrack.value() * (self.pitch_target - 60.0) / 12.0);
        let mut one = with_skew(self.moved.env1, fall);
        one.looped = p.env1_mode == Env1Mode::Loop;
        self.env1.configure(one);
        self.env2.configure(with_skew(self.moved.env2, 1.0));
        let release = if p.vca.env == VcaEnv::Gate {
            0.003
        } else {
            GATE_RELEASE_SECONDS
        };
        self.gate_env.configure(EnvSettings {
            release,
            ..EnvSettings::default()
        });
    }

    /// Slow random wander, a new destination every second or so.
    fn wander(&mut self, seconds: f32) {
        self.drift_left -= seconds;
        if self.drift_left <= 0.0 {
            self.drift_left = 0.6 + self.rng.unipolar();
            self.drift_target = [self.rng.bipolar(), self.rng.bipolar()];
        }
        let c = (seconds * 1.5).min(1.0);
        for i in 0..2 {
            self.drift[i] += (self.drift_target[i] - self.drift[i]) * c;
        }
    }

    /// Writes `frames.len() * oversampling` samples into one lane of `out`.
    pub fn render(&mut self, cx: &Context, lane: usize, out: &mut LaneBlock) {
        let p = cx.params;
        let os = cx.oversampling;
        let os_rate = cx.rate * os as f32;
        let n = cx.frames.len();
        let seconds = 1.0 / cx.rate;
        let first = &cx.frames[0];
        let controllers = Controllers {
            touch: first[Ctl::Touch as usize],
            wheel: first[Ctl::Wheel as usize],
            pedal: first[Ctl::Pedal as usize],
            bender: first[Ctl::Bender as usize],
        };
        let shift_goal = self.follow_matrix(p, cx.routing, &controllers);
        let shift_from = self.shift;
        let shifting = shift_goal != Shift::default() || shift_from != Shift::default();
        let averaging = cx.routing.is_slow();
        let mut average = [0.0f32; 3];
        self.configure(p);
        self.wander(n as f32 * seconds);

        // Component differences.
        let drift = p.voice.drift;
        let mirror = if self.side == 0 { 1.0 } else { -1.0 };
        let detune_cents = drift * (1.6 * self.tolerance.pitch + 1.8 * self.drift[0]);
        let cutoff_offset = drift * (0.07 * self.tolerance.cutoff + 0.03 * self.drift[1]);
        let res_offset = drift * 0.015 * self.tolerance.resonance;
        let gain = self.stack_gain * (1.0 + drift * 0.03 * self.tolerance.gain);
        let dyn_amount = p.vca.dynamics.value();
        let loudness = 1.0 - dyn_amount + dyn_amount * self.velocity * self.velocity;
        let velocity_cutoff = dyn_amount * (self.velocity - 0.8) * 2.0;

        // Switch positions.
        let shape = Dds1Shape {
            wave: p.dds1.wave,
            stack: match p.dds1.super_mode {
                SuperMode::Off => None,
                SuperMode::Half => Some(&SUPER_HALF),
                SuperMode::Full => Some(&SUPER_FULL),
            },
        };
        let lfo_range = p.dds2.octave.is_none();
        let sync = p.dds2.mode == Dds2Mode::Sync && !lfo_range;
        let sub = lfo_range && p.dds2.mode == Dds2Mode::XFade;
        let crossfade = p.dds2.mode == Dds2Mode::XFade && !lfo_range;
        let linear = p.dds_mod.cross_mod_linear;
        let (mod1, mod2) = p.dds_mod.pitch_target.gains();
        let (vib1, vib2) = p.lfo2.pitch_target.gains();
        let (bend1, bend2) = p.bend.target.gains();
        let (spread_lfo, spread_env) = match p.dds_mod.spread_source {
            SpreadSource::Lfo1 => (1.0, 0.0),
            SpreadSource::Both => (1.0, 1.0),
            SpreadSource::Env1 => (0.0, 1.0),
        };
        let (filter_env1, filter_env2) = match p.vcf.env_source {
            FilterEnv::Env1 => (1.0, 0.0),
            FilterEnv::Both => (1.0, 1.0),
            FilterEnv::Env2 => (0.0, 1.0),
        };
        let polarity = polarity(p);
        let audio1 = if p.lfo1.audio == Lfo1Audio::Dds1 {
            1.0
        } else {
            0.0
        };
        let audio2 = if p.lfo1.audio == Lfo1Audio::Dds2 {
            1.0
        } else {
            0.0
        };
        let once = p.lfo1.mode == Lfo1Mode::Once;
        let bipolar = lfo::is_bipolar(p.lfo1.wave);

        let hz_to_inc = 1.0 / os_rate;
        let base_octave = (440.0f32 * hz_to_inc).log2();
        let glide_step = if self.moved.glide < 1.0e-3 {
            f32::MAX
        } else {
            12.0 / (self.moved.glide * cx.rate)
        };
        let max_g = tan(std::f32::consts::PI * (22_000.0f32 / os_rate).min(0.24));
        let track_ratio = lfo::lfo1_ratio(p.lfo1.rate);
        let tracking = p.lfo1.range == Lfo1Range::Track;

        let gains = &cx.routing.gain;
        let live = &cx.routing.live;
        let lfo1_row = &gains[Source::Lfo1 as usize];
        let dds2_row = &gains[Source::Dds2 as usize];
        let rate_modulated = (0..SOURCES).any(|s| gains[s][Dest::Lfo1Rate as usize] != 0.0);
        if p.lfo1.mode == Lfo1Mode::Free && !rate_modulated && !tracking {
            // Every voice reads the same free-running LFO.
            self.lfo1 = cx.lfo1_position;
        }
        let expression_coef = crate::math::one_pole_coef(0.006, cx.rate);

        let mut index = 0;
        for (frame, f) in cx.frames.iter().enumerate() {
            let ctl = |c: Ctl| f[c as usize];
            let shift = if shifting {
                shift_from.towards(&shift_goal, (frame + 1) as f32 / n as f32)
            } else {
                Shift::default()
            };

            let goal = &self.expression_target;
            let e = &mut self.expression;
            e.tuning += (goal.tuning - e.tuning) * expression_coef;
            e.pressure += (goal.pressure - e.pressure) * expression_coef;
            e.slide += (goal.slide - e.slide) * expression_coef;
            e.gain += (goal.gain - e.gain) * expression_coef;
            e.pan += (goal.pan - e.pan) * expression_coef;
            let e = *e;

            let gap = self.pitch_target - self.pitch;
            self.pitch += gap.clamp(-glide_step, glide_step);
            let note = self.pitch + self.stack_offset + detune_cents * 0.01;

            let env1 = self.env1.tick() * polarity;
            let env2 = self.env2.tick();
            let gate = self.gate_env.tick();
            let lfo2 = self
                .lfo2
                .tick(self.moved.lfo2_hz, self.moved.lfo2_delay, seconds);
            let touch = ctl(Ctl::Touch).max(e.pressure);
            let wheel = ctl(Ctl::Wheel);
            let lfo2_depth = match p.lfo2.trigger {
                Lfo2Trigger::Wheel => wheel,
                Lfo2Trigger::WheelTouch => wheel.max(touch),
                Lfo2Trigger::On => 1.0,
            };
            let vibrato = lfo2 * lfo2_depth;
            let bent = ctl(Ctl::Bender);
            let bender = bender(p, bent, touch);
            // Aftertouch can add to the bender. The smoothed controls only know the bender itself.
            let pushed = bender - bent;

            // Modulation matrix. LFO 1 and DDS 2 also feed pitch, cutoff and level inside the
            // oversampled loop below, so those three are left out of this sum for them.
            let mut m = [0.0f32; FAST];
            let values: [f32; SOURCES] = [
                env1,
                env2,
                self.lfo1_out,
                lfo2,
                self.dds2_out,
                self.velocity,
                (note - 60.0) / 60.0,
                touch,
                wheel,
                e.slide,
                ctl(Ctl::Pedal),
                bender.min(0.0),
                bender.max(0.0),
            ];
            for s in 0..SOURCES {
                if live[s] {
                    for d in 0..FAST {
                        m[d] += values[s] * gains[s][d];
                    }
                }
            }
            for d in [Dest::Pitch1, Dest::Pitch2, Dest::Cutoff, Dest::Level] {
                let d = d as usize;
                m[d] -= self.lfo1_out * lfo1_row[d] + self.dds2_out * dds2_row[d];
            }
            let m = |d: Dest| m[d as usize];

            // Pitch, in octaves relative to one cycle per oversampled sample.
            // The bender can be sent to one oscillator, but a note's own tuning moves the note.
            let octave = (note + e.tuning - 69.0) / 12.0 + base_octave;
            let env_pitch = env1 * ctl(Ctl::Env1Pitch);
            let vib_pitch = vibrato * ctl(Ctl::Lfo2Pitch);
            let bend = (ctl(Ctl::Bend) + pushed * p.bend.range) / 12.0;
            let octave1 = octave
                + p.dds1.octave as f32
                + mod1 * env_pitch
                + vib1 * vib_pitch
                + bend1 * bend
                + m(Dest::Pitch1);
            let shift2 = mod2 * env_pitch + vib2 * vib_pitch + bend2 * bend + m(Dest::Pitch2);
            let octave2 = shift2
                + match p.dds2.octave {
                    Some(o) => octave + o as f32 + ctl(Ctl::Tune) / 12.0,
                    None => lfo_octave(ctl(Ctl::Tune)) + hz_to_inc.log2(),
                };
            let lfo_pitch = ctl(Ctl::Lfo1Pitch) + shift.lfo1_pitch;
            let lfo_to1 = mod1 * lfo_pitch + lfo1_row[Dest::Pitch1 as usize];
            let lfo_to2 = mod2 * lfo_pitch + lfo1_row[Dest::Pitch2 as usize];
            let dds2_to1 = dds2_row[Dest::Pitch1 as usize];
            let dds2_to2 = dds2_row[Dest::Pitch2 as usize];

            // Super Wave spread.
            let mut ratios = [1.0f32; LANES];
            if shape.stack.is_some() {
                let moving = spread_lfo * self.lfo1_out + spread_env * env1;
                let detune = (ctl(Ctl::Detune) + ctl(Ctl::SuperMod) * moving + m(Dest::Detune))
                    .clamp(0.0, 1.5);
                let depth = detune * detune * DETUNE_RANGE * mirror;
                for i in 0..LANES {
                    ratios[i] = 1.0 + SUPER_SPREAD[i] * depth;
                }
            }

            // Mixer.
            let mix = (ctl(Ctl::Mix) + m(Dest::Mix)).clamp(0.0, 1.0);
            let (gain1, gain2) = if crossfade {
                let split = 24.0 + 84.0 * mix;
                let t = ((note - split) / 24.0 + 0.5).clamp(0.0, 1.0);
                (1.0 - t, t)
            } else {
                ((2.0 - 2.0 * mix).min(1.0), (2.0 * mix).min(1.0))
            };
            let dds2_gain = if lfo_range && !sub { 0.0 } else { 1.0 };
            let cross = (ctl(Ctl::CrossMod) + m(Dest::CrossMod)).clamp(0.0, 1.0);
            let cross = cross * cross;
            let morph = ctl(Ctl::Morph) + m(Dest::Morph);
            let width = ctl(Ctl::Width) + ctl(Ctl::WidthMod) * spread_env * env1 + m(Dest::Width);
            let width_lfo = ctl(Ctl::WidthMod) * spread_lfo;

            // Filter.
            let cutoff = ctl(Ctl::Cutoff)
                + p.vcf.keytrack.value() * (note - 60.0) / 12.0
                + cutoff_offset
                + velocity_cutoff
                + (ctl(Ctl::VcfEnv) + shift.vcf_env) * (filter_env1 * env1 + filter_env2 * env2)
                + ctl(Ctl::Lfo2Vcf) * vibrato
                + ctl(Ctl::BendVcf)
                + pushed * 4.0 * p.bend.vcf * p.bend.vcf
                + m(Dest::Cutoff);
            let lfo_to_cutoff =
                ctl(Ctl::VcfLfo1) + shift.vcf_lfo1 + lfo1_row[Dest::Cutoff as usize];
            let dds2_to_cutoff =
                ctl(Ctl::VcfDds2) + shift.vcf_dds2 + dds2_row[Dest::Cutoff as usize];
            let to_g = std::f32::consts::PI * hz_to_inc;
            let still = (
                exp2(octave1.min(-1.0)),
                exp2(octave2.min(-1.0)),
                tan(to_g * exp2(cutoff.min(MAX_CUTOFF_OCTAVE))).min(max_g),
            );
            let moving = lfo_to1 != 0.0
                || lfo_to2 != 0.0
                || dds2_to1 != 0.0
                || dds2_to2 != 0.0
                || lfo_to_cutoff != 0.0
                || dds2_to_cutoff != 0.0;
            let hp_g = match p.vcf.high_pass {
                HighPass::Off => 0.0,
                HighPass::Fixed => tan(to_g * exp2(ctl(Ctl::HighPass))),
                HighPass::Track => still.2,
            };
            out.feedback[frame][lane] = filter::feedback(
                (ctl(Ctl::Resonance) + res_offset + m(Dest::Resonance)).clamp(0.0, 1.0),
            );

            // Amplifier.
            let level_env = if p.vca.env == VcaEnv::Env2 {
                env2
            } else {
                gate
            };
            let pan = (e.pan + m(Dest::Pan)).clamp(-1.0, 1.0);
            self.pan = pan;
            // A binaural note leans by turning down the far ear.
            let lean = if cx.binaural {
                (1.0 - mirror * pan).min(1.0)
            } else {
                1.0
            };
            let tremolo2 = 1.0 - ctl(Ctl::Lfo2Vca) * 0.5 * (lfo2_depth - vibrato);
            let amp_end = level_env
                * ctl(Ctl::VcaLevel)
                * loudness
                * gain
                * e.gain
                * lean
                * tremolo2
                * (1.0 + m(Dest::Level)).max(0.0);
            let amp_step = (amp_end - self.amp) / os as f32;
            let tremolo = ctl(Ctl::VcaLfo1) + shift.vca_lfo1;
            let lfo_to_level = lfo1_row[Dest::Level as usize];
            let dds2_to_level = dds2_row[Dest::Level as usize];

            // LFO 1 speed and stereo offset.
            let cycles = if tracking {
                exp2(octave) * track_ratio
            } else {
                cx.lfo1_hz * hz_to_inc
            };
            let cycles = if rate_modulated {
                cycles * exp2(m(Dest::Lfo1Rate))
            } else {
                cycles
            };
            let step = lfo::to_step(cycles);
            self.lfo1_age += seconds;
            let fade = lfo::fade_in(self.lfo1_age, self.moved.lfo1_delay);
            let offset = if cx.binaural && self.side == 1 {
                let phase = (ctl(Ctl::LfoPhase) + shift.phase).clamp(0.0, 1.0);
                (phase as f64 * 4_294_967_296.0) as u64
            } else {
                0
            };

            for _ in 0..os {
                let whole = if once {
                    // The right channel runs the same single cycle, only later.
                    if self.lfo1 < offset || lfo::finished(self.lfo1, offset) {
                        0.0
                    } else {
                        lfo::lfo1_value(
                            &p.lfo1,
                            self.lfo1 - offset,
                            step,
                            self.lfo1_seed,
                            morph,
                            &cx.waves,
                        )
                    }
                } else {
                    lfo::lfo1_value(
                        &p.lfo1,
                        self.lfo1 + offset,
                        step,
                        self.lfo1_seed,
                        morph,
                        &cx.waves,
                    )
                };
                let l = whole * fade;
                if !(once && lfo::finished(self.lfo1, offset)) {
                    self.lfo1 = self.lfo1.wrapping_add(step);
                }

                let (inc1, inc2, g) = if moving {
                    let d = self.dds2_out;
                    let [a, b, c, _] = exp2x4([
                        (octave1 + l * lfo_to1 + d * dds2_to1).min(-1.0),
                        (octave2 + l * lfo_to2 + d * dds2_to2).min(-1.0),
                        (cutoff + l * lfo_to_cutoff + d * dds2_to_cutoff).min(MAX_CUTOFF_OCTAVE),
                        0.0,
                    ]);
                    (a, b, tan(to_g * c).min(max_g))
                } else {
                    still
                };

                let restart = std::mem::take(&mut self.restart_dds2).then_some(0.0);
                let width = width + l * width_lfo;
                let (one, two) = if sync {
                    let one = self.dds1.tick(shape, inc1, &ratios, morph, &cx.waves);
                    let inc = modulate(inc2, one.out, cross, linear);
                    let two = self.dds2.tick(
                        p.dds2.wave,
                        inc,
                        width,
                        restart.or(one.wrapped),
                        cx.waves.bank,
                    );
                    (one.out, two)
                } else {
                    let two = self
                        .dds2
                        .tick(p.dds2.wave, inc2, width, restart, cx.waves.bank);
                    let inc = modulate(inc1, two, cross, linear);
                    let one = self.dds1.tick(shape, inc, &ratios, morph, &cx.waves);
                    self.dds2_out = two;
                    (one.out, if sub { self.dds1.sub(inc) } else { two })
                };
                if sync {
                    self.dds2_out = two;
                }
                self.lfo1_out = l;

                let mut x =
                    (one + whole * audio1) * gain1 + (two * dds2_gain + whole * audio2) * gain2;
                if hp_g > 0.0 {
                    x = self.high_pass.tick(x, hp_g);
                }
                self.amp += amp_step;
                let swing = if bipolar { 0.5 + 0.5 * whole } else { whole };
                let level = (1.0 + tremolo * fade * (swing - 1.0))
                    * (1.0 + l * lfo_to_level + self.dds2_out * dds2_to_level).max(0.0);
                out.input[index][lane] = x;
                out.coefficient[index][lane] = g;
                out.gain[index][lane] = self.amp * level;
                index += 1;
            }
            self.amp = amp_end;
            if averaging {
                average[0] += self.lfo1_out;
                average[1] += lfo2;
                average[2] += self.dds2_out;
            }
        }
        self.shift = shift_goal;
        self.average = average.map(|sum| sum / n as f32);

        self.high_pass.settle();
        let done = if p.vca.env == VcaEnv::Env2 {
            self.env2.is_idle()
        } else {
            self.gate_env.is_idle()
        };
        if done {
            self.silence();
        }
    }
}

/// Inverted, ENV 1 swings downwards.
fn polarity(p: &LayerParams) -> f32 {
    if p.env1_mode == Env1Mode::Inverted {
        -1.0
    } else {
        1.0
    }
}

/// The bender's position. With LFO 2 always on, aftertouch pushes it to the right.
#[inline(always)]
fn bender(p: &LayerParams, bender: f32, touch: f32) -> f32 {
    if p.lfo2.trigger == Lfo2Trigger::On {
        (bender + touch).min(1.0)
    } else {
        bender
    }
}

/// Applies cross modulation to a phase increment.
#[inline(always)]
fn modulate(inc: f32, source: f32, amount: f32, linear: bool) -> f32 {
    if amount <= 1.0e-6 {
        inc
    } else if linear {
        inc * (1.0 + source * amount * LINEAR_FM_INDEX)
    } else {
        inc * exp2(source * amount * CROSS_MOD_RANGE)
    }
}

/// TUNE position to log2 of the rate when DDS 2 runs as an LFO: 0.1 Hz to 100 Hz.
#[inline(always)]
pub fn lfo_octave(tune: f32) -> f32 {
    let t = (tune + 12.0) / 24.0;
    std::f32::consts::LOG2_10 * lerp(-1.0, 2.0, t.clamp(0.0, 1.0))
}
