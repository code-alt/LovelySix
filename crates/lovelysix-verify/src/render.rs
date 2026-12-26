//! Offline rendering helpers.

use lovelysix_dsp::wavetable::UserWave;
use lovelysix_dsp::{LayerParams, NoteId, Oversampling, SynthLayer, Transport};
use std::path::Path;

pub const RATE: f32 = 48_000.0;

pub struct Stereo {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl Stereo {
    pub fn silence(samples: usize) -> Self {
        Self {
            left: vec![0.0; samples],
            right: vec![0.0; samples],
        }
    }

    /// Drops the first `seconds`, so measurements see the settled part.
    pub fn skip(mut self, seconds: f32) -> Self {
        let n = ((seconds * RATE) as usize).min(self.left.len());
        self.left.drain(..n);
        self.right.drain(..n);
        self
    }

    pub fn save(&self, path: &Path) -> Result<(), hound::Error> {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: RATE as u32,
            bits_per_sample: 24,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec)?;
        for (l, r) in self.left.iter().zip(&self.right) {
            for x in [l, r] {
                w.write_sample((x.clamp(-1.0, 1.0) * 8_388_607.0) as i32)?;
            }
        }
        w.finalize()
    }
}

/// Stands in for an imported waveform: sixteen steps with hard edges, about as rough as they come.
pub fn stepped_wave() -> Box<UserWave> {
    let step = |i: usize| ((i / 256 * 7 + 3) % 16) as f32 / 7.5 - 1.0;
    Box::new(UserWave::new(&(0..4_096).map(step).collect::<Vec<_>>()))
}

pub fn layer(p: &LayerParams, os: Oversampling) -> SynthLayer {
    let mut s = SynthLayer::new(RATE, 6);
    drop(s.set_user_wave(stepped_wave()));
    s.set_oversampling(os);
    s.set_params(p);
    s.snap_params();
    s
}

/// Renders one stretch of `out` with no host transport.
pub fn play(s: &mut SynthLayer, out: &mut Stereo, range: std::ops::Range<usize>) {
    s.process(
        &mut out.left[range.clone()],
        &mut out.right[range],
        &Transport::default(),
    );
}

/// Plays `notes` for `hold` seconds, then lets them release for `tail` seconds.
pub fn chord(p: &LayerParams, os: Oversampling, notes: &[u8], hold: f32, tail: f32) -> Stereo {
    let mut s = layer(p, os);
    for n in notes {
        s.note_on(NoteId::new(0, *n), 1.0);
    }
    let held = (hold * RATE) as usize;
    let mut out = Stereo::silence(held + (tail * RATE) as usize);
    play(&mut s, &mut out, 0..held);
    for n in notes {
        s.note_off(NoteId::new(0, *n));
    }
    let end = out.left.len();
    play(&mut s, &mut out, held..end);
    out
}

/// A patch with nothing random or coloured in it, for measurements.
pub fn bench_patch() -> LayerParams {
    let mut p = LayerParams::default();
    p.voice.drift = 0.0;
    p.vca.level = 0.5;
    p.vcf.cutoff_hz = 22_000.0;
    p
}
