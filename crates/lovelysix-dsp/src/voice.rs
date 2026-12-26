//! One voice up to the low-pass filter: two oscillators, mixer, high-pass and the control
//! signals for the filter and amplifier. A binaural note uses two voices, one per ear, that share
//! nothing but the note.

use crate::env::Envelope;
use crate::filter::{self, HighPass, HighPassFilter, Lanes};
use crate::math::{exp2, lerp, tan, Rng};
use crate::osc::{Dds1, Dds1Shape, Dds2, LANES, SUPER_SPREAD};
use crate::oversample::MAX_FACTOR;
use crate::params::{Ctl, Dds2Mode, Frame, LayerParams, SuperMode, VcaEnv};
use crate::wavetable::WaveBank;
use crate::BLOCK;

/// Detune of the widest sister at full DETUNE, in octaves (about 90 cents).
const DETUNE_RANGE: f32 = 0.075;
/// Exponential cross-mod range at full fader, in octaves.
const CROSS_MOD_RANGE: f32 = 4.0;
/// Linear FM index at full fader.
const LINEAR_FM_INDEX: f32 = 8.0;
const GATE_RELEASE_SECONDS: f32 = 0.35;

/// Block-wide values shared by every voice.
pub struct Context<'a> {
    pub params: &'a LayerParams,
    pub frames: &'a [Frame],
    pub bank: &'a WaveBank,
    /// Host sample rate.
    pub rate: f32,
    pub oversampling: usize,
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

#[derive(Clone, Debug)]
pub struct Voice {
    /// 0 for the left ear, 1 for the right.
    side: usize,
    dds1: Dds1,
    dds2: Dds2,
    high_pass: HighPassFilter,
    env2: Envelope,
    /// Current and destination note number, for glide.
    pitch: f32,
    pitch_target: f32,
    /// Offset of this voice within a unison stack, in semitones.
    stack_offset: f32,
    stack_gain: f32,
    velocity: f32,
    gate: bool,
    active: bool,
    restart_dds2: bool,
    amp: f32,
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
            env2: Envelope::new(rate),
            pitch: 60.0,
            pitch_target: 60.0,
            stack_offset: 0.0,
            stack_gain: 1.0,
            velocity: 1.0,
            gate: false,
            active: false,
            restart_dds2: false,
            amp: 0.0,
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

    /// Starts or restarts the voice. State is kept, so stealing a sounding voice does not click.
    pub fn start(&mut self, note: f32, velocity: f32, offset: f32, gain: f32, p: &LayerParams) {
        self.retune(note, p);
        self.stack_offset = offset;
        self.stack_gain = gain;
        self.velocity = velocity;
        self.gate = true;
        self.active = true;
        self.restart_dds2 = true;
        if p.dds1.super_mode == SuperMode::Half {
            self.dds1.reset_phase();
        }
        self.configure(p);
        self.env2.gate_on();
    }

    /// Changes pitch without touching the envelopes.
    pub fn retune(&mut self, note: f32, p: &LayerParams) {
        self.pitch_target = note;
        if p.voice.glide < 1.0e-3 {
            self.pitch = note;
        }
    }

    pub fn release(&mut self) {
        self.gate = false;
        self.env2.gate_off();
    }

    /// Fades out within a few milliseconds.
    pub fn choke(&mut self) {
        self.gate = false;
        self.env2.choke(0.006);
    }

    pub fn silence(&mut self) {
        self.gate = false;
        self.active = false;
        self.amp = 0.0;
        self.env2.reset();
        self.high_pass = HighPassFilter::default();
    }

    fn configure(&mut self, p: &LayerParams) {
        let skew = 1.0 + 0.05 * self.tolerance.time * p.voice.drift;
        let mut s = match p.vca.env {
            VcaEnv::Env2 => p.env2,
            VcaEnv::Gate => crate::env::EnvSettings {
                release: 0.003,
                ..Default::default()
            },
            VcaEnv::GateRelease => crate::env::EnvSettings {
                release: GATE_RELEASE_SECONDS,
                ..Default::default()
            },
        };
        s.attack *= skew;
        s.decay *= skew;
        s.release *= skew;
        self.env2.configure(s);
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
        self.configure(p);
        self.wander(n as f32 / cx.rate);

        let drift = p.voice.drift;
        let mirror = if self.side == 0 { 1.0 } else { -1.0 };
        let detune_cents = drift * (1.6 * self.tolerance.pitch + 1.8 * self.drift[0]);
        let cutoff_offset = drift * (0.07 * self.tolerance.cutoff + 0.03 * self.drift[1]);
        let res_offset = drift * 0.015 * self.tolerance.resonance;
        let gain = self.stack_gain * (1.0 + drift * 0.03 * self.tolerance.gain);
        let dyn_amount = p.vca.dynamics.value();
        let loudness = 1.0 - dyn_amount + dyn_amount * self.velocity * self.velocity;
        let velocity_cutoff = dyn_amount * (self.velocity - 0.8) * 2.0;

        let shape = Dds1Shape {
            wave: p.dds1.wave,
            stacked: p.dds1.super_mode != SuperMode::Off,
        };
        let super_depth = match p.dds1.super_mode {
            SuperMode::Off => 0.0,
            SuperMode::Half => 0.5,
            SuperMode::Full => 1.0,
        };
        let lfo_range = p.dds2.octave.is_none();
        let sync = p.dds2.mode == Dds2Mode::Sync && !lfo_range;
        let sub = lfo_range && p.dds2.mode == Dds2Mode::XFade;
        let crossfade = p.dds2.mode == Dds2Mode::XFade && !lfo_range;
        let hz_to_inc = 1.0 / os_rate;
        let base_octave = (440.0f32 * hz_to_inc).log2();
        let glide_step = if p.voice.glide < 1.0e-3 {
            f32::MAX
        } else {
            12.0 / (p.voice.glide * cx.rate)
        };
        let max_g = tan(std::f32::consts::PI * (22_000.0f32 / os_rate).min(0.24));

        let mut index = 0;
        for (frame, f) in cx.frames.iter().enumerate() {
            let ctl = |c: Ctl| f[c as usize];
            let gap = self.pitch_target - self.pitch;
            self.pitch += gap.clamp(-glide_step, glide_step);

            let note = self.pitch + self.stack_offset + detune_cents * 0.01;
            let octave = (note - 69.0) / 12.0 + base_octave;
            let inc1 = exp2(octave + p.dds1.octave as f32);
            let inc2 = match p.dds2.octave {
                Some(o) => exp2(octave + o as f32 + ctl(Ctl::Tune) / 12.0),
                None => hz_to_inc * lfo_range_hz(ctl(Ctl::Tune)),
            };

            let detune = ctl(Ctl::Detune);
            let depth = detune * detune * DETUNE_RANGE * super_depth * mirror;
            let mut ratios = [1.0f32; LANES];
            for i in 0..LANES {
                ratios[i] = 1.0 + SUPER_SPREAD[i] * depth;
            }

            let mix = ctl(Ctl::Mix);
            let (gain1, gain2) = if crossfade {
                let split = 24.0 + 84.0 * mix;
                let t = ((note - split) / 24.0 + 0.5).clamp(0.0, 1.0);
                (1.0 - t, t)
            } else {
                ((2.0 - 2.0 * mix).min(1.0), (2.0 * mix).min(1.0))
            };
            let gain2 = if lfo_range && !sub { 0.0 } else { gain2 };

            let cross = ctl(Ctl::CrossMod);
            let cross = cross * cross;
            let cutoff = ctl(Ctl::Cutoff)
                + p.vcf.keytrack.value() * (note - 60.0) / 12.0
                + cutoff_offset
                + velocity_cutoff;
            let g = tan((std::f32::consts::PI * hz_to_inc) * exp2(cutoff.min(14.45))).min(max_g);
            let hp_g = match p.vcf.high_pass {
                HighPass::Off => 0.0,
                HighPass::Fixed => tan(std::f32::consts::PI * hz_to_inc * exp2(ctl(Ctl::HighPass))),
                HighPass::Track => g,
            };
            out.feedback[frame][lane] =
                filter::feedback((ctl(Ctl::Resonance) + res_offset).clamp(0.0, 1.0));

            let amp_end = self.env2.tick() * ctl(Ctl::VcaLevel) * loudness * gain;
            let amp_step = (amp_end - self.amp) / os as f32;
            let morph = ctl(Ctl::Morph);
            let width = ctl(Ctl::Width);

            for _ in 0..os {
                let restart = std::mem::take(&mut self.restart_dds2).then_some(0.0);
                let (a, b) = if sync {
                    let one = self.dds1.tick(shape, inc1, &ratios, morph, cx.bank);
                    let inc = modulate(inc2, one.out, cross, p.cross_mod_linear);
                    let two =
                        self.dds2
                            .tick(p.dds2.wave, inc, width, restart.or(one.wrapped), cx.bank);
                    (one.out, two)
                } else {
                    let two = self.dds2.tick(p.dds2.wave, inc2, width, restart, cx.bank);
                    let inc = modulate(inc1, two, cross, p.cross_mod_linear);
                    let one = self.dds1.tick(shape, inc, &ratios, morph, cx.bank);
                    (one.out, if sub { self.dds1.sub(inc) } else { two })
                };

                let mut x = a * gain1 + b * gain2;
                if hp_g > 0.0 {
                    x = self.high_pass.tick(x, hp_g);
                }
                self.amp += amp_step;
                out.input[index][lane] = x;
                out.coefficient[index][lane] = g;
                out.gain[index][lane] = self.amp;
                index += 1;
            }
            self.amp = amp_end;
        }

        self.high_pass.settle();
        if self.env2.is_idle() {
            self.active = false;
            self.amp = 0.0;
        }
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

/// TUNE position to rate when DDS 2 runs as an LFO: 0.1 Hz to 100 Hz.
#[inline(always)]
pub fn lfo_range_hz(tune: f32) -> f32 {
    let t = (tune + 12.0) / 24.0;
    0.1 * exp2(lerp(0.0, 9.965_784, t.clamp(0.0, 1.0)))
}
