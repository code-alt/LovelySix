//! WAV files to listen to.

use std::path::{Path, PathBuf};

use lovelysix_dsp::filter::Drive;
use lovelysix_dsp::osc::Dds2Wave;
use lovelysix_dsp::params::{Amount3, Dds2Mode, SuperMode, VoiceMode};
use lovelysix_dsp::{LayerParams, Oversampling};

use crate::render::chord;

pub fn write_all(dir: &Path) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    let mut files = Vec::new();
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

    let mut bells = base;
    bells.dds2.wave = Dds2Wave::Sine;
    bells.dds2.octave = Some(1);
    bells.dds2.tune = 7.0;
    bells.dds1.wave = lovelysix_dsp::osc::Dds1Wave::Sine;
    bells.cross_mod = 0.5;
    bells.cross_mod_linear = true;
    bells.env2.decay = 2.0;
    bells.env2.sustain = 0.0;
    bells.env2.release = 1.0;

    let mut acid = base;
    acid.vcf.cutoff_hz = 500.0;
    acid.vcf.resonance = 0.85;
    acid.vcf.drive = Drive::Two;
    acid.vcf.keytrack = Amount3::Half;

    for (name, patch, notes) in [
        ("binaural-super-pad", pad, &[48u8, 55, 60, 64, 71][..]),
        ("mono-super-pad", mono_pad, &[48, 55, 60, 64, 71]),
        ("hard-sync-lead", sync, &[57]),
        ("linear-fm-bells", bells, &[60, 67, 76]),
        ("driven-resonance", acid, &[33]),
    ] {
        let path = dir.join(format!("{name}.wav"));
        chord(&patch, Oversampling::X8, notes, 3.0, 1.5).save(&path)?;
        files.push(path);
    }
    Ok(files)
}
