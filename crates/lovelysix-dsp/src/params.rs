//! Everything a patch can set, as plain values. The host or UI fills in a [`LayerParams`] and hands
//! it to the layer once per block; smoothing happens inside the engine.

use crate::env::EnvSettings;
use crate::filter::{Drive, HighPass};
use crate::matrix::Matrix;
use crate::osc::{Dds1Wave, Dds2Wave};
use crate::seq::SeqParams;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VoiceMode {
    /// One note at a time; every note restarts the envelopes.
    Solo,
    /// One note at a time; overlapping notes keep the envelopes running.
    Legato,
    /// Every voice stacked on one note.
    Unison,
    /// Full polyphony; old notes ring out under new ones.
    #[default]
    Poly1,
    /// Full polyphony; releasing notes are cut short when a new one starts.
    Poly2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UnisonShape {
    #[default]
    Three,
    Six,
    Octave,
    OctaveFifth,
    MajorChord,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SuperMode {
    #[default]
    Off,
    /// The outer sisters are quieter, and the key press restarts every phase.
    Half,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Dds2Mode {
    #[default]
    Norm,
    /// Keyboard crossfade from DDS 1 to DDS 2; MIX sets the split point. With DDS 2 in LFO range
    /// this position turns on the sub-oscillator instead.
    XFade,
    /// Hard sync to DDS 1.
    Sync,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Amount3 {
    #[default]
    Off,
    Half,
    Full,
}

impl Amount3 {
    #[inline(always)]
    pub fn value(self) -> f32 {
        match self {
            Amount3::Off => 0.0,
            Amount3::Half => 0.5,
            Amount3::Full => 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum VcaEnv {
    #[default]
    Env2,
    /// Plain on/off.
    Gate,
    /// Instant attack with a fixed release.
    GateRelease,
}

/// Which oscillators a pitch modulation reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OscSelect {
    Dds1,
    #[default]
    Both,
    Dds2,
}

impl OscSelect {
    /// Gains for DDS 1 and DDS 2.
    #[inline(always)]
    pub fn gains(self) -> (f32, f32) {
        match self {
            OscSelect::Dds1 => (1.0, 0.0),
            OscSelect::Both => (1.0, 1.0),
            OscSelect::Dds2 => (0.0, 1.0),
        }
    }
}

/// Modulator behind the pulse-width and detune-spread faders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SpreadSource {
    #[default]
    Lfo1,
    Both,
    Env1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FilterEnv {
    #[default]
    Env1,
    Both,
    Env2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Env1Mode {
    #[default]
    Normal,
    Inverted,
    Loop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lfo1Wave {
    #[default]
    Triangle,
    Sine,
    /// Falling ramp from 1 to 0, handy as a decay in one-shot mode.
    Saw,
    Square,
    Random,
    /// The wave slot selected for DDS 1.
    Wave,
    /// The wave the player brought along.
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lfo1Range {
    /// 0.05 Hz to 50 Hz.
    #[default]
    Low,
    /// 0.05 Hz to 20 kHz in one sweep.
    Wide,
    /// Follows the keyboard, five octaves either side of the note in semitone steps.
    Track,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lfo1Mode {
    #[default]
    Free,
    /// One cycle per key press.
    Once,
    /// Restarts with each key press.
    Reset,
}

/// Lets LFO 1 be heard as a third oscillator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lfo1Audio {
    #[default]
    Off,
    Dds1,
    Dds2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lfo2Trigger {
    /// Depth follows the mod wheel.
    #[default]
    Wheel,
    /// Depth follows the wheel or aftertouch, whichever is higher.
    WheelTouch,
    /// Always at full depth. That frees aftertouch, which then pushes the bender to the right.
    On,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ChorusMode {
    #[default]
    Off,
    One,
    Two,
    Both,
}

#[derive(Clone, Copy, Debug)]
pub struct VoiceParams {
    pub mode: VoiceMode,
    pub unison: UnisonShape,
    pub binaural: bool,
    /// Twelve binaural notes instead of six, or twenty-four mono ones instead of twelve.
    pub double: bool,
    /// Component tolerance and slow drift, `0..=1`.
    pub drift: f32,
    /// Seconds per octave.
    pub glide: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Dds1Params {
    pub wave: Dds1Wave,
    /// Octaves relative to 8'.
    pub octave: i32,
    /// Position across the sixteen wave slots, `0..=15`.
    pub morph: f32,
    pub super_mode: SuperMode,
    pub detune: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Dds2Params {
    pub wave: Dds2Wave,
    /// Octaves relative to 8', or `None` for the LFO position.
    pub octave: Option<i32>,
    /// Semitones, `-12..=12`. In LFO range it spans 0.1 to 100 Hz instead.
    pub tune: f32,
    pub mode: Dds2Mode,
    /// Pulse width, `0.02..=0.98`.
    pub width: f32,
}

/// The dedicated oscillator modulation faders. All amounts are `0..=1`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DdsModParams {
    pub env1_pitch: f32,
    pub lfo1_pitch: f32,
    pub pitch_target: OscSelect,
    /// Modulation of the Super Wave detune spread.
    pub super_mod: f32,
    /// Modulation of the DDS 2 pulse width.
    pub width_mod: f32,
    pub spread_source: SpreadSource,
    /// DDS 2 onto DDS 1, or the reverse when hard sync is on.
    pub cross_mod: f32,
    /// Linear through-zero FM instead of exponential.
    pub cross_mod_linear: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Lfo1Params {
    pub wave: Lfo1Wave,
    pub range: Lfo1Range,
    /// Fader position `0..=1`; see [`Lfo1Range`] for what it spans.
    pub rate: f32,
    pub mode: Lfo1Mode,
    /// Seconds before its modulation fades in after a key press.
    pub delay: f32,
    /// Phase of the right voice relative to the left, in cycles. With binaural off the same
    /// fader spreads the twelve mono voices across the stereo field.
    pub phase: f32,
    pub audio: Lfo1Audio,
}

#[derive(Clone, Copy, Debug)]
pub struct Lfo2Params {
    pub hz: f32,
    /// Seconds before the modulation fades in.
    pub delay: f32,
    pub trigger: Lfo2Trigger,
    pub pitch: f32,
    pub pitch_target: OscSelect,
    pub vcf: f32,
    pub vca: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct BendParams {
    /// Semitones at full bend.
    pub range: f32,
    pub target: OscSelect,
    pub vcf: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct VcfParams {
    pub cutoff_hz: f32,
    pub resonance: f32,
    pub drive: Drive,
    pub high_pass: HighPass,
    pub high_pass_hz: f32,
    pub keytrack: Amount3,
    pub env: f32,
    pub env_source: FilterEnv,
    pub lfo1: f32,
    pub dds2: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct VcaParams {
    pub env: VcaEnv,
    pub level: f32,
    pub lfo1: f32,
    /// How strongly velocity affects loudness and brightness.
    pub dynamics: Amount3,
}

#[derive(Clone, Copy, Debug)]
pub struct FxParams {
    pub chorus: ChorusMode,
    /// Fader position `0..=1`; see [`crate::fx::delay_seconds`] and [`crate::fx::delay_division`].
    pub delay_time: f32,
    pub delay_feedback: f32,
    pub delay_level: f32,
    pub delay_freeze: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct LayerParams {
    pub voice: VoiceParams,
    pub dds1: Dds1Params,
    pub dds2: Dds2Params,
    pub dds_mod: DdsModParams,
    pub lfo1: Lfo1Params,
    pub lfo2: Lfo2Params,
    pub bend: BendParams,
    /// 0 is DDS 1 alone, 1 is DDS 2 alone.
    pub mix: f32,
    pub vcf: VcfParams,
    pub vca: VcaParams,
    pub env1: EnvSettings,
    pub env1_mode: Env1Mode,
    /// Shortens decay and release towards the top of the keyboard.
    pub env1_keytrack: Amount3,
    pub env2: EnvSettings,
    pub matrix: Matrix,
    pub seq: SeqParams,
    pub fx: FxParams,
    /// Locks LFO 1 and the delay to the sequencer clock.
    pub sync: bool,
    /// Linear output gain.
    pub volume: f32,
}

impl Default for LayerParams {
    fn default() -> Self {
        Self {
            voice: VoiceParams {
                mode: VoiceMode::Poly1,
                unison: UnisonShape::Three,
                binaural: true,
                double: false,
                drift: 0.3,
                glide: 0.0,
            },
            dds1: Dds1Params {
                wave: Dds1Wave::Saw,
                octave: 0,
                morph: 0.0,
                super_mode: SuperMode::Off,
                detune: 0.3,
            },
            dds2: Dds2Params {
                wave: Dds2Wave::Saw,
                octave: Some(0),
                tune: 0.0,
                mode: Dds2Mode::Norm,
                width: 0.5,
            },
            dds_mod: DdsModParams::default(),
            lfo1: Lfo1Params {
                wave: Lfo1Wave::Triangle,
                range: Lfo1Range::Low,
                rate: 0.5,
                mode: Lfo1Mode::Free,
                delay: 0.0,
                phase: 0.0,
                audio: Lfo1Audio::Off,
            },
            lfo2: Lfo2Params {
                hz: 5.0,
                delay: 0.0,
                trigger: Lfo2Trigger::Wheel,
                pitch: 0.25,
                pitch_target: OscSelect::Both,
                vcf: 0.0,
                vca: 0.0,
            },
            bend: BendParams {
                range: 2.0,
                target: OscSelect::Both,
                vcf: 0.0,
            },
            mix: 0.0,
            vcf: VcfParams {
                cutoff_hz: 20_000.0,
                resonance: 0.0,
                drive: Drive::Off,
                high_pass: HighPass::Off,
                high_pass_hz: 500.0,
                keytrack: Amount3::Off,
                env: 0.0,
                env_source: FilterEnv::Env1,
                lfo1: 0.0,
                dds2: 0.0,
            },
            vca: VcaParams {
                env: VcaEnv::Env2,
                level: 0.8,
                lfo1: 0.0,
                dynamics: Amount3::Half,
            },
            env1: EnvSettings {
                sustain: 0.5,
                ..EnvSettings::default()
            },
            env1_mode: Env1Mode::Normal,
            env1_keytrack: Amount3::Off,
            env2: EnvSettings::default(),
            matrix: Matrix::default(),
            seq: SeqParams::default(),
            fx: FxParams {
                chorus: ChorusMode::Off,
                delay_time: 0.6,
                delay_feedback: 0.35,
                delay_level: 0.0,
                delay_freeze: false,
            },
            sync: false,
            volume: 0.7,
        }
    }
}

/// Controls that move continuously and therefore need smoothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Ctl {
    Morph,
    Detune,
    Tune,
    Width,
    CrossMod,
    Mix,
    /// log2 of the cutoff in Hz.
    Cutoff,
    Resonance,
    /// log2 of the fixed high-pass cutoff in Hz.
    HighPass,
    VcaLevel,
    LfoPhase,
    Volume,
    Env1Pitch,
    Lfo1Pitch,
    SuperMod,
    WidthMod,
    VcfEnv,
    VcfLfo1,
    VcfDds2,
    VcaLfo1,
    Lfo2Pitch,
    Lfo2Vcf,
    Lfo2Vca,
    Wheel,
    /// Pitch bend in semitones.
    Bend,
    /// Pitch bend's effect on the cutoff, in octaves.
    BendVcf,
    Touch,
    /// Expression pedal.
    Pedal,
    /// Where the bender itself stands, `-1..=1`.
    Bender,
    Count,
}

pub const CTL_COUNT: usize = Ctl::Count as usize;
pub type Frame = [f32; CTL_COUNT];

/// One-pole smoothing of every continuous control, one frame per host-rate sample.
#[derive(Clone, Debug)]
pub struct Smoother {
    now: Frame,
    target: Frame,
    coef: f32,
}

impl Smoother {
    pub fn new(rate: f32) -> Self {
        let mut s = Self {
            now: [0.0; CTL_COUNT],
            target: [0.0; CTL_COUNT],
            coef: crate::math::one_pole_coef(0.004, rate),
        };
        s.aim(&LayerParams::default());
        s.snap();
        s
    }

    #[inline(always)]
    pub fn set(&mut self, c: Ctl, v: f32) {
        self.target[c as usize] = if v.is_finite() { v } else { 0.0 };
    }

    pub fn aim(&mut self, p: &LayerParams) {
        // Faders that need both fine and drastic settings are squared or cubed.
        let square = |x: f32| x * x;
        let cube = |x: f32| x * x * x;
        self.set(Ctl::Morph, p.dds1.morph);
        self.set(Ctl::Detune, p.dds1.detune);
        self.set(Ctl::Tune, p.dds2.tune);
        self.set(Ctl::Width, p.dds2.width);
        self.set(Ctl::CrossMod, p.dds_mod.cross_mod);
        self.set(Ctl::Mix, p.mix);
        self.set(Ctl::Cutoff, p.vcf.cutoff_hz.clamp(10.0, 24_000.0).log2());
        self.set(Ctl::Resonance, p.vcf.resonance);
        self.set(
            Ctl::HighPass,
            p.vcf.high_pass_hz.clamp(10.0, 20_000.0).log2(),
        );
        self.set(Ctl::VcaLevel, p.vca.level);
        self.set(Ctl::LfoPhase, p.lfo1.phase);
        self.set(Ctl::Volume, p.volume);
        self.set(Ctl::Env1Pitch, 4.0 * square(p.dds_mod.env1_pitch));
        self.set(Ctl::Lfo1Pitch, 4.0 * cube(p.dds_mod.lfo1_pitch));
        self.set(Ctl::SuperMod, p.dds_mod.super_mod);
        self.set(Ctl::WidthMod, 0.48 * p.dds_mod.width_mod);
        self.set(Ctl::VcfEnv, 8.0 * p.vcf.env);
        self.set(Ctl::VcfLfo1, 5.0 * square(p.vcf.lfo1));
        self.set(Ctl::VcfDds2, 5.0 * square(p.vcf.dds2));
        self.set(Ctl::VcaLfo1, p.vca.lfo1);
        self.set(Ctl::Lfo2Pitch, cube(p.lfo2.pitch));
        self.set(Ctl::Lfo2Vcf, 4.0 * square(p.lfo2.vcf));
        self.set(Ctl::Lfo2Vca, p.lfo2.vca);
    }

    /// Jumps straight to the targets, for a fresh start.
    pub fn snap(&mut self) {
        self.now = self.target;
    }

    #[inline(always)]
    pub fn run(&mut self, frames: &mut [Frame]) {
        for f in frames {
            for i in 0..CTL_COUNT {
                self.now[i] += (self.target[i] - self.now[i]) * self.coef;
            }
            *f = self.now;
        }
    }
}
