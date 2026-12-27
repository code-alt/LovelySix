//! The two oscillators of a voice.
//!
//! Phases are 32-bit integers that wrap on their own, the same way a hardware direct digital
//! synthesis core counts. That keeps tuning exact and makes negative (through-zero) increments
//! free.

use crate::blep::{self, EdgeBuffer};
use crate::math::Rng;
use crate::wavetable::{self, Table, WaveBank, Waves, WAVE_COUNT};

/// One centre oscillator and six sisters, padded to eight lanes so the loops vectorise.
pub const LANES: usize = 8;
pub const SUPER_COUNT: usize = 7;

/// Relative detune of each sister, spread unevenly so beats never line up. The right channel of a
/// binaural pair uses the same list negated, which mirrors the stack around the centre pitch.
pub const SUPER_SPREAD: [f32; LANES] = [0.0, 1.0, -0.923, 0.617, -0.571, 0.241, -0.197, 0.0];
/// Levels with SUPER fully on: all seven alike.
pub const SUPER_FULL: [f32; LANES] = [0.347, 0.347, 0.347, 0.347, 0.347, 0.347, 0.347, 0.0];
/// Levels with SUPER at half: the further out a sister is, the quieter, from a half of the centre
/// to a quarter. As loud altogether as the full stack.
pub const SUPER_HALF: [f32; LANES] = [0.664, 0.166, 0.166, 0.249, 0.249, 0.332, 0.332, 0.0];

const PHASE_TO_F32: f32 = 1.0 / 16_777_216.0;
const MAX_INC: f32 = 0.42;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Dds1Wave {
    Sine,
    #[default]
    Saw,
    Square,
    Triangle,
    Noise,
    /// One of the sixteen wave slots, or a blend of two neighbours.
    Wave,
    /// The wave the player brought along.
    User,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Dds2Wave {
    Sine,
    #[default]
    Saw,
    Square,
    Triangle,
    Noise,
    Pulse,
}

#[inline(always)]
fn to_inc(cycles_per_sample: f32) -> u32 {
    // MAX_INC keeps this inside i32, which (unlike i64) converts four lanes at a time.
    ((cycles_per_sample.clamp(-MAX_INC, MAX_INC) * 4_294_967_296.0) as i32) as u32
}

#[inline(always)]
fn unit(phase: u32) -> f32 {
    ((phase >> 8) as i32) as f32 * PHASE_TO_F32
}

/// Residual for a step at phase 0 (or 1), signed for a rising step.
#[inline(always)]
fn wrap_step(p: f32, inv_dt: f32) -> f32 {
    let after = p * inv_dt;
    let before = (1.0 - p) * inv_dt;
    blep::step(before.min(2.0)) - blep::step(after.min(2.0))
}

#[inline(always)]
fn wrap_corner(p: f32, inv_dt: f32) -> f32 {
    let after = p * inv_dt;
    let before = (1.0 - p) * inv_dt;
    blep::corner(before.min(2.0)) + blep::corner(after.min(2.0))
}

/// DDS 1: seven free-running phases, of which the first is the centre oscillator.
#[derive(Clone, Copy, Debug)]
pub struct Dds1 {
    phase: [u32; LANES],
    sub_half: bool,
    rng: Rng,
}

/// What the rest of the voice needs to know about one DDS 1 sample.
#[derive(Clone, Copy, Debug, Default)]
pub struct Dds1Out {
    pub out: f32,
    /// If the centre oscillator wrapped, how many samples ago it did so (`0..1`).
    pub wrapped: Option<f32>,
}

/// Block-constant description of what DDS 1 should play.
#[derive(Clone, Copy, Debug)]
pub struct Dds1Shape {
    pub wave: Dds1Wave,
    /// Levels of the stack, or nothing to hear the centre oscillator alone.
    pub stack: Option<&'static [f32; LANES]>,
}

impl Dds1 {
    pub fn new(seed: u32) -> Self {
        let mut rng = Rng::new(seed);
        let mut phase = [0; LANES];
        for p in &mut phase {
            *p = rng.next_u32();
        }
        Self {
            phase,
            sub_half: false,
            rng,
        }
    }

    /// Puts every phase back to zero, for the punchy half-super mode.
    pub fn reset_phase(&mut self) {
        self.phase = [0; LANES];
        self.sub_half = false;
    }

    /// Advances one oversampled sample.
    ///
    /// * `inc`: centre frequency in cycles per sample; may be negative.
    /// * `ratios`: frequency ratio of each lane.
    /// * `morph`: wave position in `0..=15`.
    #[inline(always)]
    pub fn tick(
        &mut self,
        shape: Dds1Shape,
        inc: f32,
        ratios: &[f32; LANES],
        morph: f32,
        waves: &Waves,
    ) -> Dds1Out {
        let inc = inc.clamp(-MAX_INC, MAX_INC);
        let before = self.phase[0];
        let centre_inc = to_inc(inc);

        let out = if shape.wave == Dds1Wave::Noise {
            self.phase[0] = before.wrapping_add(centre_inc);
            self.rng.bipolar() * 1.5
        } else if let Some(gains) = shape.stack {
            let mut dt = [0.0f32; LANES];
            for i in 0..LANES {
                dt[i] = inc * ratios[i];
                self.phase[i] = self.phase[i].wrapping_add(to_inc(dt[i]));
            }
            let mut lanes = [0.0f32; LANES];
            render_lanes(shape.wave, &self.phase, &dt, morph, waves, &mut lanes);
            let mut sum = 0.0;
            for i in 0..LANES {
                sum += lanes[i] * gains[i];
            }
            sum
        } else {
            self.phase[0] = before.wrapping_add(centre_inc);
            let mut lane = [0.0f32; 1];
            render_lanes(
                shape.wave,
                &[self.phase[0]],
                &[inc],
                morph,
                waves,
                &mut lane,
            );
            lane[0]
        };

        let now = self.phase[0];
        let wrapped = if inc > 0.0 && now < before {
            Some((unit(now) / inc).min(0.999_9))
        } else if inc < 0.0 && now > before {
            Some(((1.0 - unit(now)) / -inc).min(0.999_9))
        } else {
            None
        };
        if wrapped.is_some() {
            self.sub_half = !self.sub_half;
        }

        Dds1Out { out, wrapped }
    }

    /// Square wave locked one octave below the centre oscillator. Call after [`Dds1::tick`].
    #[inline(always)]
    pub fn sub(&self, inc: f32) -> f32 {
        let p = (unit(self.phase[0]) + if self.sub_half { 1.0 } else { 0.0 }) * 0.5;
        let q = if p >= 0.5 { p - 0.5 } else { p + 0.5 };
        let inv = 1.0 / (inc.abs() * 0.5).max(1.0e-9);
        let naive = if p < 0.5 { 1.0 } else { -1.0 };
        naive + 2.0 * (wrap_step(p, inv) - wrap_step(q, inv))
    }
}

/// Distance from `p` to the nearest multiple of one half.
#[inline(always)]
fn to_half_edge(p: f32) -> f32 {
    p.min(1.0 - p).min((p - 0.5).abs())
}

/// Evaluates one waveform for every lane. The classic shapes are polyBLEP corrected; the wave
/// slots read band-limited tables.
#[inline(always)]
fn render_lanes<const N: usize>(
    wave: Dds1Wave,
    phase: &[u32; N],
    dt: &[f32; N],
    morph: f32,
    waves: &Waves,
    out: &mut [f32; N],
) {
    let bank = waves.bank;
    match wave {
        Dds1Wave::Sine => {
            for i in 0..N {
                out[i] = wavetable::read(bank.sine(), phase[i]);
            }
        }
        // Edges are rare at musical pitches, so the corrections only run when some lane is within
        // two samples of one.
        Dds1Wave::Saw => {
            let mut nearest = 1.0f32;
            for i in 0..N {
                let p = unit(phase[i]);
                out[i] = 2.0 * p - 1.0;
                nearest = nearest.min(p.min(1.0 - p) - 2.0 * dt[i].abs());
            }
            if nearest < 0.0 {
                for i in 0..N {
                    let inv = 1.0 / dt[i].abs().max(1.0e-9);
                    out[i] -= 2.0 * wrap_step(unit(phase[i]), inv);
                }
            }
        }
        Dds1Wave::Square => {
            let mut nearest = 1.0f32;
            for i in 0..N {
                let p = unit(phase[i]);
                out[i] = if p < 0.5 { 1.0 } else { -1.0 };
                nearest = nearest.min(to_half_edge(p) - 2.0 * dt[i].abs());
            }
            if nearest < 0.0 {
                for i in 0..N {
                    let p = unit(phase[i]);
                    let q = if p >= 0.5 { p - 0.5 } else { p + 0.5 };
                    let inv = 1.0 / dt[i].abs().max(1.0e-9);
                    out[i] += 2.0 * (wrap_step(p, inv) - wrap_step(q, inv));
                }
            }
        }
        Dds1Wave::Triangle => {
            let mut nearest = 1.0f32;
            for i in 0..N {
                let p = unit(phase[i]);
                out[i] = 1.0 - 4.0 * (p - 0.5).abs();
                nearest = nearest.min(to_half_edge(p) - 2.0 * dt[i].abs());
            }
            if nearest < 0.0 {
                for i in 0..N {
                    let p = unit(phase[i]);
                    let q = if p >= 0.5 { p - 0.5 } else { p + 0.5 };
                    let d = dt[i].abs().max(1.0e-9);
                    out[i] += 8.0 * d * (wrap_corner(p, 1.0 / d) - wrap_corner(q, 1.0 / d));
                }
            }
        }
        Dds1Wave::User => {
            let table = waves.user.table(wavetable::level_for(to_inc(dt[0].abs())));
            for i in 0..N {
                out[i] = wavetable::read(table, phase[i]);
            }
        }
        Dds1Wave::Wave | Dds1Wave::Noise => {
            let pos = morph.clamp(0.0, (WAVE_COUNT - 1) as f32);
            let slot = pos as usize;
            let blend = pos - slot as f32;
            let level = wavetable::level_for(to_inc(dt[0].abs()));
            let a: &Table = bank.table(slot, level);
            if blend < 1.0e-3 {
                for i in 0..N {
                    out[i] = wavetable::read(a, phase[i]);
                }
            } else {
                let b: &Table = bank.table(slot + 1, level);
                for i in 0..N {
                    let x = wavetable::read(a, phase[i]);
                    let y = wavetable::read(b, phase[i]);
                    out[i] = x + (y - x) * blend;
                }
            }
        }
    }
}

/// DDS 2: one oscillator whose edges are corrected after the fact, so it can be hard-synced and
/// frequency modulated without knowing about edges in advance.
#[derive(Clone, Copy, Debug)]
pub struct Dds2 {
    phase: f64,
    width: f32,
    edges: EdgeBuffer,
    rng: Rng,
}

impl Dds2 {
    pub fn new(seed: u32) -> Self {
        Self {
            phase: 0.0,
            width: 0.5,
            edges: EdgeBuffer::default(),
            rng: Rng::new(seed),
        }
    }

    /// Starts a new cycle from nothing, for a voice that was silent.
    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.edges = EdgeBuffer::default();
    }

    /// Advances one oversampled sample. `sync` restarts the cycle that many samples ago.
    #[inline(always)]
    pub fn tick(
        &mut self,
        wave: Dds2Wave,
        inc: f32,
        width: f32,
        sync: Option<f32>,
        bank: &WaveBank,
    ) -> f32 {
        if wave == Dds2Wave::Noise {
            let n = self.rng.bipolar() * 1.5;
            return self.edges.push(n);
        }
        let inc = inc.clamp(-MAX_INC, MAX_INC);
        let new_width = if wave == Dds2Wave::Pulse {
            width.clamp(0.02, 0.98)
        } else {
            0.5
        };

        match sync {
            None => self.advance(wave, inc, 1.0, 0.0, new_width),
            Some(age) => {
                self.advance(wave, inc, 1.0 - age, age, new_width);
                let from = value(wave, self.phase as f32, new_width, bank);
                let to = value(wave, 0.0, new_width, bank);
                self.edges.add_step(age, to - from);
                let bend = slope(wave, 0.0) - slope(wave, self.phase as f32);
                if bend != 0.0 {
                    self.edges.add_corner(age, bend * inc);
                }
                self.phase = 0.0;
                self.advance(wave, inc, age, 0.0, new_width);
            }
        }

        let naive = value(wave, self.phase as f32, self.width, bank);
        self.edges.push(naive)
    }

    /// Moves the phase for part of a sample, registering every edge crossed. `tail` is the time
    /// left between the end of this segment and the current sample.
    #[inline(always)]
    fn advance(&mut self, wave: Dds2Wave, inc: f32, duration: f32, tail: f32, new_width: f32) {
        let p0 = self.phase as f32;
        let travel = inc * duration;
        let end = self.phase + travel as f64;
        let wrapped = end - end.floor();
        let p1 = wrapped as f32;
        let w0 = self.width;
        self.phase = wrapped;
        self.width = new_width;

        if wave == Dds2Wave::Sine {
            return;
        }

        let speed = inc.abs().max(1.0e-9);
        // Time since the phase wrapped, if it did.
        let wrap_age = if end >= 1.0 {
            Some(p1 / speed + tail)
        } else if end < 0.0 {
            Some((1.0 - p1) / speed + tail)
        } else {
            None
        };
        let forward = inc >= 0.0;

        match wave {
            Dds2Wave::Saw => {
                if let Some(age) = wrap_age {
                    self.edges
                        .add_step(age.min(1.0), if forward { -2.0 } else { 2.0 });
                }
            }
            Dds2Wave::Square | Dds2Wave::Pulse => {
                let mut high = p0 < w0;
                if let Some(age) = wrap_age {
                    // Segment up to the wrap.
                    if high == forward {
                        let gap = if forward { 1.0 - w0 } else { w0 };
                        self.edges.add_step(
                            (age + gap / speed).min(1.0),
                            if forward { -2.0 } else { 2.0 },
                        );
                    }
                    self.edges
                        .add_step(age.min(1.0), if forward { 2.0 } else { -2.0 });
                    high = forward;
                    let now_high = p1 < new_width;
                    if now_high != high {
                        let past = (p1 - new_width).abs();
                        self.edges.add_step(
                            (past / speed + tail).min(1.0),
                            if now_high { 2.0 } else { -2.0 },
                        );
                    }
                } else {
                    let now_high = p1 < new_width;
                    if now_high != high {
                        // The edge itself may be moving, so solve for when the two met.
                        let d0 = p0 - w0;
                        let d1 = p1 - new_width;
                        let when = (d0 / (d0 - d1)).clamp(0.0, 1.0);
                        self.edges.add_step(
                            (1.0 - when) * duration + tail,
                            if now_high { 2.0 } else { -2.0 },
                        );
                    }
                }
            }
            Dds2Wave::Triangle => {
                if let Some(age) = wrap_age {
                    self.edges.add_corner(age.min(1.0), 8.0 * speed);
                }
                let crossed_top = if wrap_age.is_none() {
                    (p0 < 0.5) != (p1 < 0.5)
                } else if forward {
                    p0 < 0.5 || p1 >= 0.5
                } else {
                    p0 >= 0.5 || p1 < 0.5
                };
                if crossed_top {
                    let past = if forward { p1 - 0.5 } else { 0.5 - p1 };
                    let past = if past < 0.0 { past + 1.0 } else { past };
                    self.edges
                        .add_corner((past / speed + tail).min(1.0), -8.0 * speed);
                }
            }
            Dds2Wave::Sine | Dds2Wave::Noise => {}
        }
    }
}

#[inline(always)]
fn value(wave: Dds2Wave, p: f32, width: f32, bank: &WaveBank) -> f32 {
    match wave {
        Dds2Wave::Sine => {
            let phase = (p as f64 * 4_294_967_296.0) as u64 as u32;
            wavetable::read(bank.sine(), phase)
        }
        Dds2Wave::Saw => 2.0 * p - 1.0,
        Dds2Wave::Square | Dds2Wave::Pulse => {
            if p < width {
                1.0
            } else {
                -1.0
            }
        }
        Dds2Wave::Triangle => 1.0 - 4.0 * (p - 0.5).abs(),
        Dds2Wave::Noise => 0.0,
    }
}

/// Slope in units per cycle, for the shapes where a sync reset bends the wave.
#[inline(always)]
fn slope(wave: Dds2Wave, p: f32) -> f32 {
    match wave {
        Dds2Wave::Sine => std::f32::consts::TAU * (std::f32::consts::TAU * p).cos(),
        Dds2Wave::Triangle => {
            if p < 0.5 {
                4.0
            } else {
                -4.0
            }
        }
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wavetable::UserWave;

    const ONE: [f32; LANES] = [1.0; LANES];

    #[test]
    fn dds1_pitch_is_exact() {
        let bank = WaveBank::shared();
        let waves = Waves {
            bank: &bank,
            user: &UserWave::default(),
        };
        let mut osc = Dds1::new(1);
        osc.reset_phase();
        let shape = Dds1Shape {
            wave: Dds1Wave::Saw,
            stack: None,
        };
        let wraps = (0..192_000)
            .filter(|_| {
                osc.tick(shape, 440.0 / 192_000.0, &ONE, 0.0, &waves)
                    .wrapped
                    .is_some()
            })
            .count();
        assert!((439..=440).contains(&wraps), "{wraps}");
    }

    #[test]
    fn both_oscillators_agree() {
        // The look-ahead and after-the-fact edge corrections must give the same wave.
        let bank = WaveBank::shared();
        let waves = Waves {
            bank: &bank,
            user: &UserWave::default(),
        };
        let inc = 1234.5 / 192_000.0;
        for (a, b) in [
            (Dds1Wave::Saw, Dds2Wave::Saw),
            (Dds1Wave::Square, Dds2Wave::Square),
            (Dds1Wave::Triangle, Dds2Wave::Triangle),
        ] {
            let mut one = Dds1::new(3);
            one.reset_phase();
            let mut two = Dds2::new(3);
            let mut first = Vec::new();
            let mut second = Vec::new();
            for _ in 0..2000 {
                let shape = Dds1Shape {
                    wave: a,
                    stack: None,
                };
                first.push(one.tick(shape, inc, &ONE, 0.0, &waves).out);
                second.push(two.tick(b, inc, 0.5, None, &bank));
            }
            for n in 200..1990 {
                let diff = (first[n] - second[n + 2]).abs();
                assert!(diff < 2.0e-3, "{a:?} differs by {diff} at {n}");
            }
        }
    }

    #[test]
    fn through_zero_stays_bounded() {
        let bank = WaveBank::shared();
        for wave in [
            Dds2Wave::Saw,
            Dds2Wave::Square,
            Dds2Wave::Triangle,
            Dds2Wave::Pulse,
        ] {
            let mut osc = Dds2::new(5);
            for n in 0..50_000 {
                let m = (n as f32 * 0.031).sin();
                let w = 0.5 + 0.45 * (n as f32 * 0.0071).sin();
                let sync = (n % 97 == 0).then_some(0.37);
                let x = osc.tick(wave, 0.3 * m, w, sync, &bank);
                assert!(x.is_finite() && x.abs() < 2.5, "{wave:?} {x}");
            }
        }
    }
}
