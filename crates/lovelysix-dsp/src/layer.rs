//! A complete instrument: voices, allocation and output stage.
//!
//! All state lives in this struct and nothing is global, so a dual-layer instrument is two of
//! these side by side.

use std::sync::Arc;

use crate::alloc::{is_mono, unison_layout, Allocator, NoteId, VOICES};
use crate::filter::{self, LadderBank, Lanes, LANES};
use crate::math::{flush, one_pole_coef, tanh};
use crate::oversample::{Decimator, Oversampling, MAX_FACTOR};
use crate::params::{Ctl, Frame, LayerParams, Smoother, VoiceMode, CTL_COUNT};
use crate::voice::{Context, LaneBlock, Voice};
use crate::wavetable::WaveBank;
use crate::BLOCK;

/// Headroom for six stacked notes per channel.
const VOICE_GAIN: f32 = 0.25;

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

pub struct SynthLayer {
    rate: f32,
    oversampling: Oversampling,
    params: LayerParams,
    smoother: Smoother,
    frames: [Frame; BLOCK],
    bank: Arc<WaveBank>,
    voices: [Voice; VOICES],
    alloc: Allocator,
    pedal: bool,
    bus: Box<[[f32; BLOCK * MAX_FACTOR]; 2]>,
    ladders: [LadderBank; VOICES / LANES],
    lanes: Box<LaneBlock>,
    decimators: [Decimator; 2],
    dc: [DcBlock; 2],
    dc_coef: f32,
}

impl SynthLayer {
    /// Allocates everything the layer will ever need. `seed` picks the voice tolerances, so two
    /// layers with different seeds behave like two different units.
    pub fn new(rate: f32, seed: u32) -> Self {
        let params = LayerParams::default();
        Self {
            rate,
            oversampling: Oversampling::X4,
            smoother: Smoother::new(rate),
            frames: [[0.0; CTL_COUNT]; BLOCK],
            bank: WaveBank::shared(),
            voices: std::array::from_fn(|i| Voice::new(i, seed, rate)),
            alloc: Allocator::new(params.voice.binaural),
            pedal: false,
            bus: Box::new([[0.0; BLOCK * MAX_FACTOR]; 2]),
            ladders: [LadderBank::default(); VOICES / LANES],
            lanes: Box::new(LaneBlock::new()),
            decimators: [Decimator::new(), Decimator::new()],
            dc: [DcBlock::default(); 2],
            dc_coef: one_pole_coef(1.0 / (std::f32::consts::TAU * 5.0), rate),
            params,
        }
    }

    pub fn params(&self) -> &LayerParams {
        &self.params
    }

    pub fn set_params(&mut self, params: &LayerParams) {
        let mode_changed = params.voice.binaural != self.params.voice.binaural
            || is_mono(params.voice.mode) != is_mono(self.params.voice.mode);
        self.params = *params;
        self.smoother.aim(params);
        if mode_changed {
            // The voices are about to be dealt out differently, so start clean.
            self.silence();
        }
    }

    /// Skips parameter smoothing, for offline renders that should start on their settings.
    pub fn snap_params(&mut self) {
        self.smoother.snap();
    }

    pub fn set_oversampling(&mut self, oversampling: Oversampling) {
        if oversampling != self.oversampling {
            self.oversampling = oversampling;
            for d in &mut self.decimators {
                d.reset();
            }
        }
    }

    /// Stops every voice immediately.
    pub fn silence(&mut self) {
        for v in &mut self.voices {
            v.silence();
        }
        self.ladders = Default::default();
        self.alloc.reset(self.params.voice.binaural);
        self.pedal = false;
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|v| v.is_active()).count()
    }

    pub fn note_on(&mut self, id: NoteId, velocity: f32) {
        let velocity = velocity.clamp(0.0, 1.0);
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
        for v in self.alloc.voices_of(unit) {
            self.voices[v].start(id.note as f32, velocity, 0.0, 1.0, &self.params);
        }
    }

    pub fn note_off(&mut self, id: NoteId) {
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
        self.alloc.clear_held();
        self.release_all_units();
    }

    fn release_unit(&mut self, unit: usize) {
        self.alloc.unit_mut(unit).gate = false;
        if self.pedal {
            self.alloc.unit_mut(unit).pedal = true;
        } else {
            self.alloc.unit_mut(unit).pedal = false;
            for v in self.alloc.voices_of(unit) {
                self.voices[v].release();
            }
        }
    }

    fn release_all_units(&mut self) {
        for u in 0..self.alloc.unit_count() {
            if self.alloc.unit(u).gate || self.alloc.unit(u).pedal {
                self.release_unit(u);
            }
        }
    }

    fn play_mono(&mut self, id: NoteId, velocity: f32, restart: bool) {
        let units = self.alloc.unit_count();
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
            for v in self.alloc.voices_of(u) {
                if restart || !playing {
                    self.voices[v].start(id.note as f32, velocity, offset, gain, &self.params);
                } else {
                    self.voices[v].retune(id.note as f32, &self.params);
                }
            }
        }
    }

    /// Fills both channels. Never allocates, locks or blocks.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let total = left.len().min(right.len());
        let mut start = 0;
        while start < total {
            let n = (total - start).min(BLOCK);
            self.render_block(&mut left[start..start + n], &mut right[start..start + n]);
            start += n;
        }
    }

    fn render_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len();
        let factor = self.oversampling.factor();
        let len = n * factor;
        self.smoother.run(&mut self.frames[..n]);
        for channel in self.bus.iter_mut() {
            channel[..len].fill(0.0);
        }

        let cx = Context {
            params: &self.params,
            frames: &self.frames[..n],
            bank: &self.bank,
            rate: self.rate,
            oversampling: factor,
        };
        let binaural = self.alloc.is_binaural();
        let spread = self.frames[n - 1][Ctl::Spread as usize].clamp(0.0, 1.0);
        let drive = self.params.vcf.drive;
        let compensation = filter::compensation(drive);
        for (group, ladder) in self.ladders.iter_mut().enumerate() {
            let voices = &mut self.voices[group * LANES..(group + 1) * LANES];
            if !voices.iter().any(Voice::is_active) {
                continue;
            }
            let lanes = &mut *self.lanes;
            let mut pan: [Lanes; 2] = [[0.0; LANES]; 2];
            for (lane, voice) in voices.iter_mut().enumerate() {
                let lean = match (binaural, lane % 2) {
                    (true, 0) => -1.0,
                    (true, _) => 1.0,
                    // Alternate voices lean left and right as SPREAD comes up.
                    (false, 0) => -spread,
                    (false, _) => spread,
                };
                pan[0][lane] = (1.0f32 - lean).min(1.0);
                pan[1][lane] = (1.0f32 + lean).min(1.0);
                if voice.is_active() {
                    voice.render(&cx, lane, lanes);
                    if !voice.is_active() {
                        ladder.clear(lane);
                    }
                } else {
                    lanes.idle(lane);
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
                // The amplifier runs out of headroom gently.
                let mut y = [0.0; LANES];
                for lane in 0..LANES {
                    y[lane] = tanh(x[lane] * lanes.gain[i][lane] * 0.5) * 2.0;
                }
                let sum = |p: &Lanes| y[0] * p[0] + y[1] * p[1] + y[2] * p[2] + y[3] * p[3];
                bus_left[i] += sum(&pan[0]);
                bus_right[i] += sum(&pan[1]);
            }
            ladder.settle();
        }
        for u in 0..self.alloc.unit_count() {
            if self.alloc.unit(u).sounding {
                let alive = self.alloc.voices_of(u).any(|v| self.voices[v].is_active());
                if !alive {
                    self.alloc.unit_mut(u).sounding = false;
                }
            }
        }

        for (c, out) in [left, right].into_iter().enumerate() {
            self.decimators[c].process(&mut self.bus[c][..], n, self.oversampling);
            for i in 0..n {
                let x = self.dc[c].tick(self.bus[c][i], self.dc_coef);
                out[i] = flush(x * VOICE_GAIN * self.frames[i][Ctl::Volume as usize]);
            }
            self.dc[c].low = flush(self.dc[c].low);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_are_independent() {
        let mut a = SynthLayer::new(48_000.0, 1);
        let mut b = SynthLayer::new(48_000.0, 2);
        a.note_on(NoteId::new(0, 60), 1.0);
        let (mut l, mut r) = (vec![0.0; 4800], vec![0.0; 4800]);
        b.process(&mut l, &mut r);
        assert!(l.iter().all(|x| *x == 0.0), "layer B heard layer A's note");
        a.process(&mut l, &mut r);
        assert!(l.iter().any(|x| x.abs() > 0.01));
    }

    #[test]
    fn pedal_holds_notes() {
        let mut s = SynthLayer::new(48_000.0, 1);
        let id = NoteId::new(0, 60);
        let (mut l, mut r) = (vec![0.0; 24_000], vec![0.0; 24_000]);
        s.sustain(true);
        s.note_on(id, 1.0);
        s.note_off(id);
        s.process(&mut l, &mut r);
        assert_eq!(s.active_voices(), 2);
        s.sustain(false);
        s.process(&mut l, &mut r);
        assert_eq!(s.active_voices(), 0);
    }

    #[test]
    fn polyphony_matches_the_mode() {
        let mut p = LayerParams::default();
        for (binaural, voices) in [(true, 12), (false, 12)] {
            p.voice.binaural = binaural;
            let mut s = SynthLayer::new(48_000.0, 1);
            s.set_params(&p);
            for n in 0..20 {
                s.note_on(NoteId::new(0, 40 + n), 1.0);
            }
            assert_eq!(s.active_voices(), voices);
            assert_eq!(s.alloc.unit_count(), if binaural { 6 } else { 12 });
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
}
