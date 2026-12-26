//! Every control on the panel, as host-automatable parameters.
//!
//! Each parameter's ID is part of the preset and project format. Add new ones freely, but never
//! rename an existing one.

use std::collections::HashMap;
use std::sync::Arc;

use lovelysix_dsp::env::EnvSettings;
use lovelysix_dsp::filter::{Drive, HighPass};
use lovelysix_dsp::matrix::{Matrix, DESTS, DEST_NAMES, SOURCES, SOURCE_NAMES};
use lovelysix_dsp::osc::{Dds1Wave, Dds2Wave};
use lovelysix_dsp::params::{self as dsp, LayerParams};
use lovelysix_dsp::seq::{SeqMode, SeqParams, DIVISIONS};
use lovelysix_dsp::Oversampling;
use nih_plug::prelude::*;

use crate::sequence::SequenceStore;
use crate::waves::WaveStore;

/// Declares a switch: a parameter enum, its labels, and the engine value of each position.
macro_rules! switches {
    ($($(#[$doc:meta])* $name:ident => $engine:ty { $($variant:ident = $label:tt => $value:expr),+ $(,)? })+) => {$(
        $(#[$doc])*
        #[derive(Enum, Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $(#[name = $label] $variant),+ }

        impl From<$name> for $engine {
            fn from(v: $name) -> Self {
                match v { $($name::$variant => $value),+ }
            }
        }
    )+};
}

switches! {
    VoiceMode => dsp::VoiceMode {
        Solo = "SOLO" => Self::Solo,
        Legato = "LEGATO" => Self::Legato,
        Unison = "UNISON" => Self::Unison,
        Poly1 = "POLY 1" => Self::Poly1,
        Poly2 = "POLY 2" => Self::Poly2,
    }
    Unison => dsp::UnisonShape {
        Three = "3" => Self::Three,
        Six = "6" => Self::Six,
        Octave = "OCT" => Self::Octave,
        Fifth = "5TH" => Self::OctaveFifth,
        Major = "MAJ" => Self::MajorChord,
    }
    Quality => Oversampling {
        X4 = "4X" => Self::X4,
        X8 = "8X" => Self::X8,
    }
    Wave1 => Dds1Wave {
        Sine = "SINE" => Self::Sine,
        Saw = "SAW" => Self::Saw,
        Square = "SQUARE" => Self::Square,
        Triangle = "TRI" => Self::Triangle,
        Noise = "NOISE" => Self::Noise,
        Wave = "WAVE" => Self::Wave,
        User = "USER" => Self::User,
    }
    Wave2 => Dds2Wave {
        Sine = "SINE" => Self::Sine,
        Saw = "SAW" => Self::Saw,
        Square = "SQUARE" => Self::Square,
        Triangle = "TRI" => Self::Triangle,
        Noise = "NOISE" => Self::Noise,
        Pulse = "PULSE" => Self::Pulse,
    }
    Super => dsp::SuperMode {
        Off = "OFF" => Self::Off,
        Half = "HALF" => Self::Half,
        Full = "FULL" => Self::Full,
    }
    Range2 => Option<i32> {
        Lfo = "LFO" => None,
        F32 = "32'" => Some(-2),
        F16 = "16'" => Some(-1),
        F8 = "8'" => Some(0),
        F4 = "4'" => Some(1),
        F2 = "2'" => Some(2),
    }
    Mode2 => dsp::Dds2Mode {
        Norm = "NORM" => Self::Norm,
        XFade = "X-FADE" => Self::XFade,
        Sync = "SYNC" => Self::Sync,
    }
    Target => dsp::OscSelect {
        Dds1 = "DDS 1" => Self::Dds1,
        Both = "BOTH" => Self::Both,
        Dds2 = "DDS 2" => Self::Dds2,
    }
    Spread => dsp::SpreadSource {
        Lfo1 = "LFO 1" => Self::Lfo1,
        Both = "BOTH" => Self::Both,
        Env1 = "ENV 1" => Self::Env1,
    }
    Amount => dsp::Amount3 {
        Off = "OFF" => Self::Off,
        Half = "HALF" => Self::Half,
        Full = "FULL" => Self::Full,
    }
    LfoWave => dsp::Lfo1Wave {
        Triangle = "TRI" => Self::Triangle,
        Sine = "SINE" => Self::Sine,
        Saw = "SAW" => Self::Saw,
        Square = "SQUARE" => Self::Square,
        Random = "S+H" => Self::Random,
        Wave = "WAVE" => Self::Wave,
    }
    LfoRange => dsp::Lfo1Range {
        Low = "LOW" => Self::Low,
        Wide = "WIDE" => Self::Wide,
        Track = "TRACK" => Self::Track,
    }
    LfoMode => dsp::Lfo1Mode {
        Free = "FREE" => Self::Free,
        Once = "ONCE" => Self::Once,
        Reset = "RESET" => Self::Reset,
    }
    LfoAudio => dsp::Lfo1Audio {
        Off = "OFF" => Self::Off,
        Dds1 = "DDS 1" => Self::Dds1,
        Dds2 = "DDS 2" => Self::Dds2,
    }
    Trigger => dsp::Lfo2Trigger {
        Wheel = "WHEEL" => Self::Wheel,
        WheelTouch = "W+TOUCH" => Self::WheelTouch,
        On = "ON" => Self::On,
    }
    DriveMode => Drive {
        Off = "OFF" => Self::Off,
        One = "1" => Self::One,
        Two = "2" => Self::Two,
    }
    HpfMode => HighPass {
        Off = "OFF" => Self::Off,
        Fixed = "MANUAL" => Self::Fixed,
        Track = "TRACK" => Self::Track,
    }
    FilterEnv => dsp::FilterEnv {
        Env1 = "ENV 1" => Self::Env1,
        Both = "BOTH" => Self::Both,
        Env2 = "ENV 2" => Self::Env2,
    }
    VcaEnv => dsp::VcaEnv {
        Env2 = "ENV 2" => Self::Env2,
        Gate = "GATE" => Self::Gate,
        GateRelease = "GATE+R" => Self::GateRelease,
    }
    EnvMode => dsp::Env1Mode {
        Normal = "NORM" => Self::Normal,
        Inverted = "INV" => Self::Inverted,
        Loop = "LOOP" => Self::Loop,
    }
    ArpMode => SeqMode {
        Up = "UP" => Self::Up,
        Down = "DOWN" => Self::Down,
        UpDown = "UP/DN" => Self::UpDown,
        Random = "RAND" => Self::Random,
        Sequence = "SEQ" => Self::Sequence,
    }
    Chorus => dsp::ChorusMode {
        Off = "OFF" => Self::Off,
        One = "I" => Self::One,
        Two = "II" => Self::Two,
        Both = "I+II" => Self::Both,
    }
}

#[derive(Params)]
pub struct VoiceGroup {
    #[id = "voice_mode"]
    pub mode: EnumParam<VoiceMode>,
    #[id = "unison"]
    pub unison: EnumParam<Unison>,
    #[id = "binaural"]
    pub binaural: BoolParam,
    #[id = "voice_count"]
    pub double: BoolParam,
    #[id = "drift"]
    pub drift: FloatParam,
    #[id = "glide"]
    pub glide: FloatParam,
    #[id = "bend_range"]
    pub bend_range: IntParam,
    #[id = "bend_target"]
    pub bend_target: EnumParam<Target>,
    #[id = "bend_vcf"]
    pub bend_vcf: FloatParam,
    #[id = "volume"]
    pub volume: FloatParam,
    #[id = "mpe"]
    pub mpe: BoolParam,
    #[id = "quality"]
    pub quality: EnumParam<Quality>,
}

#[derive(Params)]
pub struct Dds1Group {
    #[id = "dds1_wave"]
    pub wave: EnumParam<Wave1>,
    #[id = "dds1_range"]
    pub range: IntParam,
    #[id = "dds1_morph"]
    pub morph: FloatParam,
    #[id = "dds1_super"]
    pub super_mode: EnumParam<Super>,
    #[id = "dds1_detune"]
    pub detune: FloatParam,
}

#[derive(Params)]
pub struct Dds2Group {
    #[id = "dds2_wave"]
    pub wave: EnumParam<Wave2>,
    #[id = "dds2_range"]
    pub range: EnumParam<Range2>,
    #[id = "dds2_tune"]
    pub tune: FloatParam,
    #[id = "dds2_mode"]
    pub mode: EnumParam<Mode2>,
    #[id = "dds2_width"]
    pub width: FloatParam,
    #[id = "mix"]
    pub mix: FloatParam,
}

#[derive(Params)]
pub struct DdsModGroup {
    #[id = "mod_env1"]
    pub env1: FloatParam,
    #[id = "mod_lfo1"]
    pub lfo1: FloatParam,
    #[id = "mod_target"]
    pub target: EnumParam<Target>,
    #[id = "mod_swm"]
    pub swm: FloatParam,
    #[id = "mod_pwm"]
    pub pwm: FloatParam,
    #[id = "mod_spread"]
    pub spread: EnumParam<Spread>,
    #[id = "mod_cross"]
    pub cross: FloatParam,
    #[id = "mod_linear"]
    pub linear: BoolParam,
}

#[derive(Params)]
pub struct Lfo1Group {
    #[id = "lfo1_wave"]
    pub wave: EnumParam<LfoWave>,
    #[id = "lfo1_range"]
    pub range: EnumParam<LfoRange>,
    #[id = "lfo1_rate"]
    pub rate: FloatParam,
    #[id = "lfo1_mode"]
    pub mode: EnumParam<LfoMode>,
    #[id = "lfo1_delay"]
    pub delay: FloatParam,
    #[id = "lfo1_phase"]
    pub phase: FloatParam,
    #[id = "lfo1_audio"]
    pub audio: EnumParam<LfoAudio>,
}

#[derive(Params)]
pub struct Lfo2Group {
    #[id = "lfo2_rate"]
    pub rate: FloatParam,
    #[id = "lfo2_delay"]
    pub delay: FloatParam,
    #[id = "lfo2_trigger"]
    pub trigger: EnumParam<Trigger>,
    #[id = "lfo2_pitch"]
    pub pitch: FloatParam,
    #[id = "lfo2_target"]
    pub target: EnumParam<Target>,
    #[id = "lfo2_vcf"]
    pub vcf: FloatParam,
    #[id = "lfo2_vca"]
    pub vca: FloatParam,
}

#[derive(Params)]
pub struct VcfGroup {
    #[id = "vcf_cutoff"]
    pub cutoff: FloatParam,
    #[id = "vcf_res"]
    pub resonance: FloatParam,
    #[id = "vcf_drive"]
    pub drive: EnumParam<DriveMode>,
    #[id = "hpf_mode"]
    pub hpf_mode: EnumParam<HpfMode>,
    #[id = "hpf_cutoff"]
    pub hpf: FloatParam,
    #[id = "vcf_key"]
    pub key: EnumParam<Amount>,
    #[id = "vcf_env"]
    pub env: FloatParam,
    #[id = "vcf_env_source"]
    pub env_source: EnumParam<FilterEnv>,
    #[id = "vcf_lfo1"]
    pub lfo1: FloatParam,
    #[id = "vcf_dds2"]
    pub dds2: FloatParam,
}

#[derive(Params)]
pub struct VcaGroup {
    #[id = "vca_env"]
    pub env: EnumParam<VcaEnv>,
    #[id = "vca_level"]
    pub level: FloatParam,
    #[id = "vca_lfo1"]
    pub lfo1: FloatParam,
    #[id = "vca_dyn"]
    pub dynamics: EnumParam<Amount>,
}

#[derive(Params)]
pub struct Env1Group {
    #[id = "env1_delay"]
    pub delay: FloatParam,
    #[id = "env1_attack"]
    pub attack: FloatParam,
    #[id = "env1_hold"]
    pub hold: FloatParam,
    #[id = "env1_decay"]
    pub decay: FloatParam,
    #[id = "env1_sustain"]
    pub sustain: FloatParam,
    #[id = "env1_release"]
    pub release: FloatParam,
    #[id = "env1_mode"]
    pub mode: EnumParam<EnvMode>,
    #[id = "env1_key"]
    pub key: EnumParam<Amount>,
}

#[derive(Params)]
pub struct Env2Group {
    #[id = "env2_delay"]
    pub delay: FloatParam,
    #[id = "env2_attack"]
    pub attack: FloatParam,
    #[id = "env2_hold"]
    pub hold: FloatParam,
    #[id = "env2_decay"]
    pub decay: FloatParam,
    #[id = "env2_sustain"]
    pub sustain: FloatParam,
    #[id = "env2_release"]
    pub release: FloatParam,
}

#[derive(Params)]
pub struct SeqGroup {
    #[id = "seq_on"]
    pub on: BoolParam,
    #[id = "seq_mode"]
    pub mode: EnumParam<ArpMode>,
    #[id = "seq_range"]
    pub range: IntParam,
    #[id = "seq_hold"]
    pub hold: BoolParam,
    #[id = "seq_tempo"]
    pub tempo: FloatParam,
    #[id = "seq_external"]
    pub external: BoolParam,
    #[id = "seq_division"]
    pub division: IntParam,
    #[id = "seq_swing"]
    pub swing: IntParam,
    #[id = "seq_gate"]
    pub gate: FloatParam,
    #[id = "sync"]
    pub sync: BoolParam,
}

#[derive(Params)]
pub struct FxGroup {
    #[id = "chorus"]
    pub chorus: EnumParam<Chorus>,
    #[id = "delay_time"]
    pub time: FloatParam,
    #[id = "delay_feedback"]
    pub feedback: FloatParam,
    #[id = "delay_level"]
    pub level: FloatParam,
    #[id = "delay_freeze"]
    pub freeze: BoolParam,
}

/// One amount for every source and destination pair.
pub struct MatrixGroup {
    pub cells: [[FloatParam; DESTS]; SOURCES],
}

/// ID of a matrix amount, such as `mx_lfo1_freq`.
fn matrix_id(source: usize, dest: usize) -> String {
    let slug = |s: &str| s.to_lowercase().replace([' ', '-'], "");
    format!(
        "mx_{}_{}",
        slug(SOURCE_NAMES[source]),
        slug(DEST_NAMES[dest])
    )
}

// SAFETY: the returned pointers are to fields of `self`, which lives in an `Arc` for as long as the
// plugin does and never moves.
unsafe impl Params for MatrixGroup {
    fn param_map(&self) -> Vec<(String, ParamPtr, String)> {
        let mut map = Vec::with_capacity(SOURCES * DESTS);
        for (s, row) in self.cells.iter().enumerate() {
            for (d, cell) in row.iter().enumerate() {
                let group = format!("Matrix/{}", SOURCE_NAMES[s]);
                map.push((matrix_id(s, d), cell.as_ptr(), group));
            }
        }
        map
    }
}

#[derive(Params)]
pub struct SynthParams {
    #[nested(group = "Voice")]
    pub voice: VoiceGroup,
    #[nested(group = "DDS 1")]
    pub dds1: Dds1Group,
    #[nested(group = "DDS 2")]
    pub dds2: Dds2Group,
    #[nested(group = "DDS Modulation")]
    pub dds_mod: DdsModGroup,
    #[nested(group = "LFO 1")]
    pub lfo1: Lfo1Group,
    #[nested(group = "LFO 2")]
    pub lfo2: Lfo2Group,
    #[nested(group = "Filter")]
    pub vcf: VcfGroup,
    #[nested(group = "Amplifier")]
    pub vca: VcaGroup,
    #[nested(group = "ENV 1")]
    pub env1: Env1Group,
    #[nested(group = "ENV 2")]
    pub env2: Env2Group,
    #[nested(group = "Sequencer")]
    pub seq: SeqGroup,
    #[nested(group = "Effects")]
    pub fx: FxGroup,
    #[nested]
    pub matrix: MatrixGroup,

    #[persist = "sequence"]
    pub sequence: SequenceStore,
    /// The imported wave behind the USER position of DDS 1.
    #[persist = "wave"]
    pub wave: WaveStore,
    /// Name of the loaded preset. Only the interface and state code touch it.
    #[persist = "preset"]
    pub preset_name: Arc<std::sync::RwLock<String>>,
}

// ---- Parameter builders ------------------------------------------------------------------------

fn fader(name: &str, default: f32) -> FloatParam {
    FloatParam::new(name, default, FloatRange::Linear { min: 0.0, max: 1.0 })
        .with_unit("%")
        .with_value_to_string(formatters::v2s_f32_percentage(0))
        .with_string_to_value(formatters::s2v_f32_percentage())
}

pub fn seconds_text(v: f32) -> String {
    // The limits sit where the shorter form would round up to them, so that reading a text back
    // always gives the same text.
    if v < 0.009_95 {
        format!("{:.1} ms", v * 1_000.0)
    } else if v < 0.999_5 {
        format!("{:.0} ms", v * 1_000.0)
    } else {
        format!("{v:.2} s")
    }
}

/// Accepts `250 ms`, `1.5 s` and plain seconds.
fn parse_seconds(text: &str) -> Option<f32> {
    let text = text.trim().to_lowercase();
    if let Some(ms) = text.strip_suffix("ms") {
        return ms.trim().parse::<f32>().ok().map(|v| v * 0.001);
    }
    text.trim_end_matches('s').trim().parse().ok()
}

/// A time fader. The bottom half covers the short times.
fn time(name: &str, default: f32, min: f32, max: f32) -> FloatParam {
    let range = FloatRange::Skewed {
        min,
        max,
        factor: FloatRange::skew_factor(-1.8),
    };
    FloatParam::new(name, default, range)
        .with_value_to_string(Arc::new(seconds_text))
        .with_string_to_value(Arc::new(parse_seconds))
}

pub fn hertz_text(v: f32) -> String {
    if v < 9.995 {
        format!("{v:.2} Hz")
    } else if v < 999.5 {
        format!("{v:.0} Hz")
    } else {
        format!("{:.2} kHz", v * 0.001)
    }
}

fn frequency(name: &str, default: f32, min: f32, max: f32, skew: f32) -> FloatParam {
    let range = FloatRange::Skewed {
        min,
        max,
        factor: FloatRange::skew_factor(skew),
    };
    FloatParam::new(name, default, range)
        .with_value_to_string(Arc::new(hertz_text))
        .with_string_to_value(formatters::s2v_f32_hz_then_khz())
}

fn toggle(name: &str, default: bool) -> BoolParam {
    BoolParam::new(name, default)
        .with_value_to_string(Arc::new(|on| if on { "ON" } else { "OFF" }.to_string()))
        .with_string_to_value(Arc::new(|text| match text.trim().to_lowercase().as_str() {
            "on" | "true" | "1" => Some(true),
            "off" | "false" | "0" => Some(false),
            _ => None,
        }))
}

pub fn feet(octave: i32) -> String {
    format!("{}'", 8.0 / 2f32.powi(octave))
}

impl Default for SynthParams {
    fn default() -> Self {
        let init = LayerParams::default();
        Self {
            voice: VoiceGroup {
                mode: EnumParam::new("Voice Mode", VoiceMode::Poly1),
                unison: EnumParam::new("Unison", Unison::Three),
                binaural: toggle("Binaural", init.voice.binaural),
                double: BoolParam::new("Voice Count", init.voice.double)
                    .with_value_to_string(Arc::new(|on| if on { "12" } else { "6" }.to_string()))
                    .with_string_to_value(Arc::new(|text| match text.trim() {
                        "12" => Some(true),
                        "6" => Some(false),
                        _ => None,
                    })),
                drift: fader("Drift", init.voice.drift),
                glide: time("Glide", 0.0, 0.0, 5.0),
                bend_range: IntParam::new(
                    "Bend Range",
                    init.bend.range as i32,
                    IntRange::Linear { min: 0, max: 24 },
                )
                .with_unit(" st"),
                bend_target: EnumParam::new("Bend Target", Target::Both),
                bend_vcf: fader("Bend to VCF", init.bend.vcf),
                volume: FloatParam::new(
                    "Volume",
                    init.volume,
                    FloatRange::Linear { min: 0.0, max: 1.0 },
                )
                .with_unit(" dB")
                .with_value_to_string(formatters::v2s_f32_gain_to_db(1))
                .with_string_to_value(formatters::s2v_f32_gain_to_db()),
                mpe: toggle("MPE", false),
                quality: EnumParam::new("Oversampling", Quality::X4),
            },
            dds1: Dds1Group {
                wave: EnumParam::new("DDS 1 Wave", Wave1::Saw),
                range: IntParam::new(
                    "DDS 1 Range",
                    init.dds1.octave,
                    IntRange::Linear { min: -3, max: 2 },
                )
                .with_value_to_string(Arc::new(feet))
                .with_string_to_value(Arc::new(|text| {
                    let feet = text.trim().trim_end_matches('\'').parse::<f32>().ok()?;
                    (feet > 0.0).then(|| (8.0 / feet).log2().round() as i32)
                })),
                morph: FloatParam::new(
                    "DDS 1 Wave Slot",
                    init.dds1.morph,
                    FloatRange::Linear {
                        min: 0.0,
                        max: 15.0,
                    },
                )
                .with_value_to_string(Arc::new(|v| format!("{:.2}", v + 1.0)))
                .with_string_to_value(Arc::new(|t| t.trim().parse::<f32>().ok().map(|v| v - 1.0))),
                super_mode: EnumParam::new("DDS 1 Super", Super::Off),
                detune: fader("DDS 1 Detune", init.dds1.detune),
            },
            dds2: Dds2Group {
                wave: EnumParam::new("DDS 2 Wave", Wave2::Saw),
                range: EnumParam::new("DDS 2 Range", Range2::F8),
                tune: FloatParam::new(
                    "DDS 2 Tune",
                    init.dds2.tune,
                    FloatRange::Linear {
                        min: -12.0,
                        max: 12.0,
                    },
                )
                .with_unit(" st")
                .with_value_to_string(formatters::v2s_f32_rounded(2)),
                mode: EnumParam::new("DDS 2 Mode", Mode2::Norm),
                width: FloatParam::new(
                    "DDS 2 Pulse Width",
                    init.dds2.width,
                    FloatRange::Linear {
                        min: 0.02,
                        max: 0.98,
                    },
                )
                .with_unit("%")
                .with_value_to_string(formatters::v2s_f32_percentage(0))
                .with_string_to_value(formatters::s2v_f32_percentage()),
                mix: fader("DDS Mix", init.mix),
            },
            dds_mod: DdsModGroup {
                env1: fader("DDS ENV 1", 0.0),
                lfo1: fader("DDS LFO 1", 0.0),
                target: EnumParam::new("DDS Mod Target", Target::Both),
                swm: fader("DDS Super Mod", 0.0),
                pwm: fader("DDS PWM", 0.0),
                spread: EnumParam::new("DDS PWM Source", Spread::Lfo1),
                cross: fader("DDS Cross Mod", 0.0),
                linear: toggle("DDS Linear FM", false),
            },
            lfo1: Lfo1Group {
                wave: EnumParam::new("LFO 1 Wave", LfoWave::Triangle),
                range: EnumParam::new("LFO 1 Range", LfoRange::Low),
                rate: fader("LFO 1 Rate", init.lfo1.rate),
                mode: EnumParam::new("LFO 1 Mode", LfoMode::Free),
                delay: time("LFO 1 Delay", 0.0, 0.0, 5.0),
                phase: FloatParam::new(
                    "LFO 1 L/R Phase",
                    0.0,
                    FloatRange::Linear { min: 0.0, max: 1.0 },
                )
                .with_unit(" deg")
                .with_value_to_string(Arc::new(|v| format!("{:.0}", v * 360.0)))
                .with_string_to_value(Arc::new(|t| {
                    let t = t.trim_end_matches("deg").trim();
                    t.parse::<f32>().ok().map(|v| v / 360.0)
                })),
                audio: EnumParam::new("LFO 1 to Mixer", LfoAudio::Off),
            },
            lfo2: Lfo2Group {
                rate: frequency("LFO 2 Rate", init.lfo2.hz, 0.1, 50.0, -1.8),
                delay: time("LFO 2 Delay", 0.0, 0.0, 5.0),
                trigger: EnumParam::new("LFO 2 Trigger", Trigger::Wheel),
                pitch: fader("LFO 2 to DDS", init.lfo2.pitch),
                target: EnumParam::new("LFO 2 Target", Target::Both),
                vcf: fader("LFO 2 to VCF", 0.0),
                vca: fader("LFO 2 to VCA", 0.0),
            },
            vcf: VcfGroup {
                cutoff: frequency("VCF Freq", init.vcf.cutoff_hz, 20.0, 20_000.0, -2.2),
                resonance: fader("VCF Res", 0.0),
                drive: EnumParam::new("VCF Drive", DriveMode::Off),
                hpf_mode: EnumParam::new("HPF Mode", HpfMode::Off),
                hpf: frequency("HPF Freq", init.vcf.high_pass_hz, 20.0, 8_000.0, -1.9),
                key: EnumParam::new("VCF Key Tracking", Amount::Off),
                env: fader("VCF ENV", 0.0),
                env_source: EnumParam::new("VCF ENV Source", FilterEnv::Env1),
                lfo1: fader("VCF LFO 1", 0.0),
                dds2: fader("VCF DDS 2", 0.0),
            },
            vca: VcaGroup {
                env: EnumParam::new("VCA Source", VcaEnv::Env2),
                level: fader("VCA Level", init.vca.level),
                lfo1: fader("VCA LFO 1", 0.0),
                dynamics: EnumParam::new("VCA Dynamics", Amount::Half),
            },
            env1: Env1Group {
                delay: time("ENV 1 Delay", 0.0, 0.0, 5.0),
                attack: time("ENV 1 Attack", init.env1.attack, 0.001, 10.0),
                hold: time("ENV 1 Hold", 0.0, 0.0, 5.0),
                decay: time("ENV 1 Decay", init.env1.decay, 0.001, 20.0),
                sustain: fader("ENV 1 Sustain", init.env1.sustain),
                release: time("ENV 1 Release", 0.3, 0.001, 20.0),
                mode: EnumParam::new("ENV 1 Mode", EnvMode::Normal),
                key: EnumParam::new("ENV 1 Key Tracking", Amount::Off),
            },
            env2: Env2Group {
                delay: time("ENV 2 Delay", 0.0, 0.0, 5.0),
                attack: time("ENV 2 Attack", 0.003, 0.001, 10.0),
                hold: time("ENV 2 Hold", 0.0, 0.0, 5.0),
                decay: time("ENV 2 Decay", init.env2.decay, 0.001, 20.0),
                sustain: fader("ENV 2 Sustain", init.env2.sustain),
                release: time("ENV 2 Release", 0.2, 0.001, 20.0),
            },
            seq: SeqGroup {
                on: toggle("Sequencer", false),
                mode: EnumParam::new("Sequencer Mode", ArpMode::Up),
                range: IntParam::new(
                    "Arpeggio Octaves",
                    init.seq.range as i32,
                    IntRange::Linear { min: 1, max: 4 },
                ),
                hold: toggle("Sequencer Hold", false),
                tempo: FloatParam::new(
                    "Tempo",
                    init.seq.tempo,
                    FloatRange::Linear {
                        min: 20.0,
                        max: 300.0,
                    },
                )
                .with_unit(" BPM")
                .with_step_size(0.1)
                .with_value_to_string(formatters::v2s_f32_rounded(1)),
                external: toggle("Host Clock", init.seq.external),
                division: IntParam::new(
                    "Clock Division",
                    init.seq.division as i32,
                    IntRange::Linear {
                        min: 0,
                        max: DIVISIONS.len() as i32 - 1,
                    },
                )
                .with_value_to_string(Arc::new(|v| {
                    let last = DIVISIONS.len() - 1;
                    DIVISIONS[(v.max(0) as usize).min(last)].0.to_string()
                }))
                .with_string_to_value(Arc::new(|text| {
                    let text = text.trim().to_uppercase();
                    let at = DIVISIONS.iter().position(|d| d.0 == text)?;
                    Some(at as i32)
                })),
                swing: IntParam::new("Swing", 0, IntRange::Linear { min: 0, max: 4 }),
                gate: FloatParam::new(
                    "Gate Length",
                    init.seq.gate,
                    FloatRange::Linear {
                        min: 0.05,
                        max: 1.0,
                    },
                )
                .with_unit("%")
                .with_value_to_string(formatters::v2s_f32_percentage(0))
                .with_string_to_value(formatters::s2v_f32_percentage()),
                sync: toggle("Sync LFO 1 and Delay", false),
            },
            fx: FxGroup {
                chorus: EnumParam::new("Chorus", Chorus::Off),
                time: fader("Delay Time", init.fx.delay_time),
                feedback: fader("Delay Feedback", init.fx.delay_feedback),
                level: fader("Delay Level", 0.0),
                freeze: toggle("Delay Freeze", false),
            },
            matrix: MatrixGroup {
                cells: std::array::from_fn(|s| {
                    std::array::from_fn(|d| {
                        FloatParam::new(
                            format!("{} to {}", SOURCE_NAMES[s], DEST_NAMES[d]),
                            0.0,
                            FloatRange::Linear {
                                min: -1.0,
                                max: 1.0,
                            },
                        )
                        .with_unit("%")
                        .with_value_to_string(formatters::v2s_f32_percentage(0))
                        .with_string_to_value(formatters::s2v_f32_percentage())
                    })
                }),
            },
            sequence: SequenceStore::default(),
            wave: WaveStore::default(),
            preset_name: Arc::new(std::sync::RwLock::new("Init".to_string())),
        }
    }
}

// ---- Reading -----------------------------------------------------------------------------------

/// Where parameter values come from when building the engine's settings.
pub trait Values {
    fn float(&self, p: &FloatParam) -> f32;
    fn int(&self, p: &IntParam) -> i32;
    fn on(&self, p: &BoolParam) -> bool;
    fn pick<T: Enum + PartialEq + 'static>(&self, p: &EnumParam<T>) -> T;
}

/// The values the host currently has, including its modulation.
pub struct Live;

impl Values for Live {
    #[inline]
    fn float(&self, p: &FloatParam) -> f32 {
        p.value()
    }
    #[inline]
    fn int(&self, p: &IntParam) -> i32 {
        p.value()
    }
    #[inline]
    fn on(&self, p: &BoolParam) -> bool {
        p.value()
    }
    #[inline]
    fn pick<T: Enum + PartialEq + 'static>(&self, p: &EnumParam<T>) -> T {
        p.value()
    }
}

/// Defaults overridden by some normalized values: what a preset would sound like once loaded.
pub struct Preview<'a>(pub &'a HashMap<ParamPtr, f32>);

impl Preview<'_> {
    fn normalized<P: Param>(&self, p: &P) -> f32 {
        let found = self.0.get(&p.as_ptr()).copied();
        found.unwrap_or_else(|| p.default_normalized_value())
    }
}

impl Values for Preview<'_> {
    fn float(&self, p: &FloatParam) -> f32 {
        p.preview_plain(self.normalized(p))
    }
    fn int(&self, p: &IntParam) -> i32 {
        p.preview_plain(self.normalized(p))
    }
    fn on(&self, p: &BoolParam) -> bool {
        p.preview_plain(self.normalized(p))
    }
    fn pick<T: Enum + PartialEq + 'static>(&self, p: &EnumParam<T>) -> T {
        p.preview_plain(self.normalized(p))
    }
}

impl SynthParams {
    /// Builds the engine's settings. Allocation free, so the audio thread may call it.
    pub fn engine<V: Values>(&self, v: &V) -> LayerParams {
        let (d1, d2, dm) = (&self.dds1, &self.dds2, &self.dds_mod);
        let (l1, l2, f, a) = (&self.lfo1, &self.lfo2, &self.vcf, &self.vca);
        let (e1, e2, q, x) = (&self.env1, &self.env2, &self.seq, &self.fx);
        let voice = &self.voice;
        // In its WAVE position LFO 1 borrows whichever wave DDS 1 has.
        let borrowed = match (v.pick(&l1.wave), v.pick(&d1.wave)) {
            (LfoWave::Wave, Wave1::User) => dsp::Lfo1Wave::User,
            (wave, _) => wave.into(),
        };
        LayerParams {
            voice: dsp::VoiceParams {
                mode: v.pick(&voice.mode).into(),
                unison: v.pick(&voice.unison).into(),
                binaural: v.on(&voice.binaural),
                double: v.on(&voice.double),
                drift: v.float(&voice.drift),
                glide: v.float(&voice.glide),
            },
            dds1: dsp::Dds1Params {
                wave: v.pick(&d1.wave).into(),
                octave: v.int(&d1.range),
                morph: v.float(&d1.morph),
                super_mode: v.pick(&d1.super_mode).into(),
                detune: v.float(&d1.detune),
            },
            dds2: dsp::Dds2Params {
                wave: v.pick(&d2.wave).into(),
                octave: v.pick(&d2.range).into(),
                tune: v.float(&d2.tune),
                mode: v.pick(&d2.mode).into(),
                width: v.float(&d2.width),
            },
            dds_mod: dsp::DdsModParams {
                env1_pitch: v.float(&dm.env1),
                lfo1_pitch: v.float(&dm.lfo1),
                pitch_target: v.pick(&dm.target).into(),
                super_mod: v.float(&dm.swm),
                width_mod: v.float(&dm.pwm),
                spread_source: v.pick(&dm.spread).into(),
                cross_mod: v.float(&dm.cross),
                cross_mod_linear: v.on(&dm.linear),
            },
            lfo1: dsp::Lfo1Params {
                wave: borrowed,
                range: v.pick(&l1.range).into(),
                rate: v.float(&l1.rate),
                mode: v.pick(&l1.mode).into(),
                delay: v.float(&l1.delay),
                phase: v.float(&l1.phase),
                audio: v.pick(&l1.audio).into(),
            },
            lfo2: dsp::Lfo2Params {
                hz: v.float(&l2.rate),
                delay: v.float(&l2.delay),
                trigger: v.pick(&l2.trigger).into(),
                pitch: v.float(&l2.pitch),
                pitch_target: v.pick(&l2.target).into(),
                vcf: v.float(&l2.vcf),
                vca: v.float(&l2.vca),
            },
            bend: dsp::BendParams {
                range: v.int(&voice.bend_range) as f32,
                target: v.pick(&voice.bend_target).into(),
                vcf: v.float(&voice.bend_vcf),
            },
            mix: v.float(&d2.mix),
            vcf: dsp::VcfParams {
                cutoff_hz: v.float(&f.cutoff),
                resonance: v.float(&f.resonance),
                drive: v.pick(&f.drive).into(),
                high_pass: v.pick(&f.hpf_mode).into(),
                high_pass_hz: v.float(&f.hpf),
                keytrack: v.pick(&f.key).into(),
                env: v.float(&f.env),
                env_source: v.pick(&f.env_source).into(),
                lfo1: v.float(&f.lfo1),
                dds2: v.float(&f.dds2),
            },
            vca: dsp::VcaParams {
                env: v.pick(&a.env).into(),
                level: v.float(&a.level),
                lfo1: v.float(&a.lfo1),
                dynamics: v.pick(&a.dynamics).into(),
            },
            env1: EnvSettings {
                delay: v.float(&e1.delay),
                attack: v.float(&e1.attack),
                hold: v.float(&e1.hold),
                decay: v.float(&e1.decay),
                sustain: v.float(&e1.sustain),
                release: v.float(&e1.release),
                looped: false,
            },
            env1_mode: v.pick(&e1.mode).into(),
            env1_keytrack: v.pick(&e1.key).into(),
            env2: EnvSettings {
                delay: v.float(&e2.delay),
                attack: v.float(&e2.attack),
                hold: v.float(&e2.hold),
                decay: v.float(&e2.decay),
                sustain: v.float(&e2.sustain),
                release: v.float(&e2.release),
                looped: false,
            },
            matrix: Matrix(std::array::from_fn(|s| {
                std::array::from_fn(|d| v.float(&self.matrix.cells[s][d]))
            })),
            seq: SeqParams {
                on: v.on(&q.on),
                mode: v.pick(&q.mode).into(),
                range: v.int(&q.range) as u32,
                hold: v.on(&q.hold),
                tempo: v.float(&q.tempo),
                external: v.on(&q.external),
                division: v.int(&q.division) as usize,
                swing: v.int(&q.swing) as u32,
                gate: v.float(&q.gate),
            },
            fx: dsp::FxParams {
                chorus: v.pick(&x.chorus).into(),
                delay_time: v.float(&x.time),
                delay_feedback: v.float(&x.feedback),
                delay_level: v.float(&x.level),
                delay_freeze: v.on(&x.freeze),
            },
            sync: v.on(&q.sync),
            volume: v.float(&voice.volume),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_reads_back_from_its_text() {
        let params = SynthParams::default();
        for (id, ptr, _) in params.param_map() {
            for i in 0..=200 {
                let x = i as f32 / 200.0;
                // SAFETY: `params` is alive.
                unsafe {
                    let text = ptr.normalized_value_to_string(x, true);
                    let back = ptr
                        .string_to_normalized_value(&text)
                        .unwrap_or_else(|| panic!("{id} cannot read {text}"));
                    assert_eq!(ptr.normalized_value_to_string(back, true), text, "{id}");
                }
            }
        }
    }

    #[test]
    fn ids_are_unique() {
        let map = SynthParams::default().param_map();
        let ids: std::collections::HashSet<_> = map.iter().map(|m| &m.0).collect();
        assert_eq!(ids.len(), map.len());
    }

    #[test]
    fn defaults_match_the_live_values() {
        let params = SynthParams::default();
        let live = format!("{:?}", params.engine(&Live));
        let preview = format!("{:?}", params.engine(&Preview(&HashMap::new())));
        // Going through the fader position and back costs the last digit of some values.
        let words = |text: &str| -> Vec<String> {
            text.split([' ', ',', '[', ']', '(', ')'])
                .map(String::from)
                .collect()
        };
        let (live, preview) = (words(&live), words(&preview));
        assert_eq!(live.len(), preview.len());
        for (a, b) in live.iter().zip(&preview) {
            match (a.parse::<f32>(), b.parse::<f32>()) {
                (Ok(x), Ok(y)) => assert!((x - y).abs() <= 1.0e-5 * x.abs(), "{a} {b}"),
                _ => assert_eq!(a, b),
            }
        }
    }
}
