//! WAV files to listen to.

use std::path::{Path, PathBuf};

use lovelysix_dsp::filter::Drive;
use lovelysix_dsp::matrix::{Dest, Source};
use lovelysix_dsp::osc::{Dds1Wave, Dds2Wave};
use lovelysix_dsp::params::{
    Amount3, ChorusMode, Dds2Mode, Env1Mode, Lfo1Range, Lfo1Wave, SuperMode, VoiceMode,
};
use lovelysix_dsp::seq::SeqMode;
use lovelysix_dsp::{LayerParams, Oversampling};

use crate::render::chord;

/// Name, patch and chord of every fixture.
fn fixtures() -> Vec<(&'static str, LayerParams, &'static [u8])> {
    let base = LayerParams::default();

    let mut pad = base;
    pad.dds1.super_mode = SuperMode::Full;
    pad.dds1.detune = 0.55;
    pad.vcf.cutoff_hz = 2_600.0;
    pad.env2.attack = 0.4;
    pad.env2.release = 1.2;

    let mut mono_pad = pad;
    mono_pad.voice.binaural = false;

    let mut sync = base;
    sync.voice.mode = VoiceMode::Solo;
    sync.dds2.mode = Dds2Mode::Sync;
    sync.dds2.tune = 9.0;
    sync.mix = 1.0;
    sync.vcf.drive = Drive::One;
    sync.env1.sustain = 0.1;
    sync.env1.decay = 1.2;
    sync.matrix.set(Source::Env1, Dest::Pitch2, 0.7);

    let mut bells = base;
    bells.dds2.wave = Dds2Wave::Sine;
    bells.dds2.octave = Some(1);
    bells.dds2.tune = 7.0;
    bells.dds1.wave = Dds1Wave::Sine;
    bells.dds_mod.cross_mod = 0.5;
    bells.dds_mod.cross_mod_linear = true;
    bells.env2.decay = 2.0;
    bells.env2.sustain = 0.0;
    bells.env2.release = 1.0;

    let mut acid = base;
    acid.vcf.cutoff_hz = 300.0;
    acid.vcf.resonance = 0.85;
    acid.vcf.drive = Drive::Two;
    acid.vcf.keytrack = Amount3::Half;
    acid.vcf.env = 0.4;
    acid.env1.decay = 0.18;
    acid.env1.sustain = 0.0;
    acid.seq.on = true;
    acid.seq.external = false;
    acid.seq.mode = SeqMode::UpDown;
    acid.seq.range = 2;
    acid.seq.swing = 2;

    let mut sweep = pad;
    sweep.vcf.cutoff_hz = 900.0;
    sweep.vcf.resonance = 0.4;
    sweep.vcf.lfo1 = 0.7;
    sweep.lfo1.wave = Lfo1Wave::Sine;
    sweep.lfo1.rate = 0.24;
    sweep.lfo1.phase = 0.5;
    sweep.fx.chorus = ChorusMode::Both;

    let mut metal = base;
    metal.dds1.wave = Dds1Wave::Sine;
    metal.lfo1.range = Lfo1Range::Track;
    metal.lfo1.wave = Lfo1Wave::Sine;
    metal.lfo1.rate = 0.65;
    metal.lfo1.phase = 0.25;
    metal.dds_mod.lfo1_pitch = 0.75;
    metal.env2.decay = 1.5;
    metal.env2.sustain = 0.2;

    let mut pulse = base;
    pulse.dds2.wave = Dds2Wave::Pulse;
    pulse.mix = 1.0;
    pulse.dds_mod.width_mod = 0.8;
    pulse.env1_mode = Env1Mode::Loop;
    pulse.env1.attack = 0.02;
    pulse.env1.decay = 0.23;
    pulse.env1.sustain = 0.0;
    pulse.vcf.cutoff_hz = 500.0;
    pulse.vcf.env = 0.45;
    pulse.fx.delay_level = 0.35;
    pulse.fx.delay_feedback = 0.6;

    vec![
        ("binaural-super-pad", pad, &[48u8, 55, 60, 64, 71][..]),
        ("mono-super-pad", mono_pad, &[48, 55, 60, 64, 71]),
        ("binaural-filter-sweep", sweep, &[45, 52, 57, 60, 64]),
        ("hard-sync-lead", sync, &[57]),
        ("linear-fm-bells", bells, &[60, 67, 76]),
        ("audio-rate-lfo-metal", metal, &[50, 57, 65]),
        ("driven-arpeggio", acid, &[33, 40, 45]),
        ("looping-envelope-echoes", pulse, &[43, 58, 62]),
    ]
}

pub fn write_all(dir: &Path) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let mut files = Vec::new();
    for (name, patch, notes) in fixtures() {
        let path = dir.join(format!("{name}.wav"));
        chord(&patch, Oversampling::X8, notes, 4.0, 2.0).save(&path)?;
        files.push(path);
    }
    Ok(files)
}
