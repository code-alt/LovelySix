//! Everything a patch can set, as plain values. The host or UI fills in a [`LayerParams`] and hands
//! it to the layer once per block; smoothing happens inside the engine.

use crate::env::EnvSettings;
use crate::filter::{Drive, HighPass};
use crate::osc::{Dds1Wave, Dds2Wave};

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
    /// Half the detune range, with every phase restarted by the key press.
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

#[derive(Clone, Copy, Debug)]
pub struct VoiceParams {
    pub mode: VoiceMode,
    pub unison: UnisonShape,
    pub binaural: bool,
    /// Pan spread of the twelve mono voices, `0..=1`. Unused in binaural mode.
    pub spread: f32,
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

#[derive(Clone, Copy, Debug)]
pub struct VcfParams {
    pub cutoff_hz: f32,
    pub resonance: f32,
    pub drive: Drive,
    pub high_pass: HighPass,
    pub high_pass_hz: f32,
    pub keytrack: Amount3,
}

#[derive(Clone, Copy, Debug)]
pub struct VcaParams {
    pub env: VcaEnv,
    pub level: f32,
    /// How strongly velocity affects loudness and brightness.
    pub dynamics: Amount3,
}

#[derive(Clone, Copy, Debug)]
pub struct LayerParams {
    pub voice: VoiceParams,
    pub dds1: Dds1Params,
    pub dds2: Dds2Params,
    /// DDS 2 onto DDS 1, or the reverse when hard sync is on.
    pub cross_mod: f32,
    /// Linear through-zero FM instead of exponential.
    pub cross_mod_linear: bool,
    /// 0 is DDS 1 alone, 1 is DDS 2 alone.
    pub mix: f32,
    pub vcf: VcfParams,
    pub vca: VcaParams,
    pub env2: EnvSettings,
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
                spread: 0.0,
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
            cross_mod: 0.0,
            cross_mod_linear: false,
            mix: 0.0,
            vcf: VcfParams {
                cutoff_hz: 20_000.0,
                resonance: 0.0,
                drive: Drive::Off,
                high_pass: HighPass::Off,
                high_pass_hz: 500.0,
                keytrack: Amount3::Off,
            },
            vca: VcaParams {
                env: VcaEnv::Env2,
                level: 0.8,
                dynamics: Amount3::Half,
            },
            env2: EnvSettings::default(),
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
    Spread,
    Volume,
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

    pub fn aim(&mut self, p: &LayerParams) {
        let mut set =
            |c: Ctl, v: f32| self.target[c as usize] = if v.is_finite() { v } else { 0.0 };
        set(Ctl::Morph, p.dds1.morph);
        set(Ctl::Detune, p.dds1.detune);
        set(Ctl::Tune, p.dds2.tune);
        set(Ctl::Width, p.dds2.width);
        set(Ctl::CrossMod, p.cross_mod);
        set(Ctl::Mix, p.mix);
        set(Ctl::Cutoff, p.vcf.cutoff_hz.clamp(10.0, 24_000.0).log2());
        set(Ctl::Resonance, p.vcf.resonance);
        set(
            Ctl::HighPass,
            p.vcf.high_pass_hz.clamp(10.0, 20_000.0).log2(),
        );
        set(Ctl::VcaLevel, p.vca.level);
        set(Ctl::Spread, p.voice.spread);
        set(Ctl::Volume, p.volume);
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
