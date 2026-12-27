//! LFO 1 (slow drift to audio rate) and LFO 2 (performance vibrato).

use crate::blep;
use crate::math::{exp2, lerp};
use crate::params::{Lfo1Params, Lfo1Range, Lfo1Wave};
use crate::wavetable::{self, Waves};

const CYCLE: u64 = 1 << 32;

/// LFO 1 position: whole cycles in the high word, phase in the low word. Keeping the cycle count
/// lets sample-and-hold values be computed from the position, so a phase-shifted copy sees the
/// same random sequence, only later.
pub type Position = u64;

/// Rate in Hz for the LOW and WIDE ranges.
pub fn lfo1_hz(range: Lfo1Range, rate: f32) -> f32 {
    let octaves = match range {
        Lfo1Range::Low => 10.0,
        _ => 18.610,
    };
    0.05 * exp2(octaves * rate.clamp(0.0, 1.0))
}

/// Frequency ratio to the played note in the TRACK range.
pub fn lfo1_ratio(rate: f32) -> f32 {
    exp2(((rate.clamp(0.0, 1.0) - 0.5) * 120.0).round() / 12.0)
}

/// Cycles per sample to a position increment.
#[inline(always)]
pub fn to_step(cycles_per_sample: f32) -> u64 {
    (cycles_per_sample.clamp(0.0, 0.42) * CYCLE as f32) as u64
}

/// Whether a one-shot has finished, given the extra delay of the right channel.
#[inline(always)]
pub fn finished(pos: Position, offset: u64) -> bool {
    pos >= CYCLE + offset
}

#[inline(always)]
fn hold(cycle: u32, seed: u32) -> f32 {
    let mut z = cycle.wrapping_mul(0x9E37_79B9) ^ seed;
    z = (z ^ (z >> 15)).wrapping_mul(0x85EB_CA6B);
    z = (z ^ (z >> 13)).wrapping_mul(0xC2B2_AE35);
    ((z ^ (z >> 16)) as i32) as f32 * (1.0 / 2_147_483_648.0)
}

/// Value of LFO 1 at a position.
///
/// Triangle, sine, random and wave are bipolar and start at zero. Square and saw are `0..=1`.
/// Edges are polyBLEP corrected, so the LFO stays clean when it runs at audio rate.
#[inline(always)]
pub fn lfo1_value(
    params: &Lfo1Params,
    pos: Position,
    step: u64,
    seed: u32,
    morph: f32,
    waves: &Waves,
) -> f32 {
    let phase = pos as u32;
    let p = (phase >> 8) as f32 * (1.0 / 16_777_216.0);
    let edge = |p: f32| {
        let d = step as f32 * (1.0 / CYCLE as f32);
        let near = p.min(1.0 - p);
        if near < 2.0 * d {
            let inv = 1.0 / d;
            blep::step(((1.0 - p) * inv).min(2.0)) - blep::step((p * inv).min(2.0))
        } else {
            0.0
        }
    };
    match params.wave {
        Lfo1Wave::Triangle => {
            let q = if p >= 0.75 { p - 0.75 } else { p + 0.25 };
            1.0 - 4.0 * (q - 0.5).abs()
        }
        Lfo1Wave::Sine => wavetable::read(waves.bank.sine(), phase),
        Lfo1Wave::Saw => 1.0 - p + edge(p),
        Lfo1Wave::Square => {
            let q = if p >= 0.5 { p - 0.5 } else { p + 0.5 };
            (if p < 0.5 { 1.0 } else { 0.0 }) + edge(p) - edge(q)
        }
        Lfo1Wave::Random => hold((pos >> 32) as u32, seed),
        Lfo1Wave::Wave => {
            let m = morph.clamp(0.0, 15.0);
            let slot = m as usize;
            let level = wavetable::level_for(step as u32);
            let a = wavetable::read(waves.bank.table(slot, level), phase);
            let b = wavetable::read(waves.bank.table(slot + 1, level), phase);
            lerp(a, b, m - slot as f32)
        }
        Lfo1Wave::User => {
            let level = wavetable::level_for(step as u32);
            wavetable::read(waves.user.table(level), phase)
        }
    }
}

/// Whether a waveform swings around zero (as opposed to `0..=1`).
#[inline(always)]
pub fn is_bipolar(wave: Lfo1Wave) -> bool {
    !matches!(wave, Lfo1Wave::Saw | Lfo1Wave::Square)
}

/// How far an LFO has faded in, `age` seconds after the key press.
#[inline(always)]
pub fn fade_in(age: f32, delay: f32) -> f32 {
    if delay < 1.0e-3 {
        1.0
    } else {
        ((age - delay) / (0.05 + 0.4 * delay)).clamp(0.0, 1.0)
    }
}

/// LFO 2 for one voice: a triangle with a fade-in after each key press.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lfo2 {
    phase: f32,
    age: f32,
}

impl Lfo2 {
    pub fn restart(&mut self, phase: f32) {
        self.phase = phase;
        self.age = 0.0;
    }

    /// One host-rate sample. `seconds` is the sample period.
    #[inline(always)]
    pub fn tick(&mut self, hz: f32, delay: f32, seconds: f32) -> f32 {
        self.phase += hz * seconds;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        self.age += seconds;
        let fade = fade_in(self.age, delay);
        triangle(self.phase) * fade
    }
}

/// A triangle that starts at zero and rises. `phase` is below 1.
#[inline(always)]
pub fn triangle(phase: f32) -> f32 {
    let q = if phase >= 0.75 {
        phase - 0.75
    } else {
        phase + 0.25
    };
    1.0 - 4.0 * (q - 0.5).abs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::LayerParams;
    use crate::wavetable::{UserWave, WaveBank};

    #[test]
    fn ranges_reach_their_ends() {
        assert!((lfo1_hz(Lfo1Range::Low, 0.0) - 0.05).abs() < 1.0e-4);
        assert!((lfo1_hz(Lfo1Range::Low, 1.0) - 51.2).abs() < 0.1);
        assert!((lfo1_hz(Lfo1Range::Wide, 1.0) - 20_000.0).abs() < 60.0);
        assert!((lfo1_ratio(0.5) - 1.0).abs() < 1.0e-6);
        assert!((lfo1_ratio(0.6) - 2.0).abs() < 1.0e-5);
    }

    #[test]
    fn shapes_stay_in_range() {
        let (bank, user) = (WaveBank::shared(), UserWave::default());
        let waves = Waves {
            bank: &bank,
            user: &user,
        };
        let mut p = LayerParams::default().lfo1;
        for (wave, low, high) in [
            (Lfo1Wave::Triangle, -1.0, 1.0),
            (Lfo1Wave::Sine, -1.0, 1.0),
            (Lfo1Wave::Saw, 0.0, 1.0),
            (Lfo1Wave::Square, 0.0, 1.0),
            (Lfo1Wave::Random, -1.0, 1.0),
        ] {
            p.wave = wave;
            let step = to_step(0.0013);
            let mut pos = 0;
            for _ in 0..5_000 {
                let x = lfo1_value(&p, pos, step, 7, 0.0, &waves);
                assert!(x > low - 0.01 && x < high + 0.01, "{wave:?} {x}");
                pos += step;
            }
        }
    }

    #[test]
    fn shifted_random_is_the_same_sequence_later() {
        let (bank, user) = (WaveBank::shared(), UserWave::default());
        let waves = Waves {
            bank: &bank,
            user: &user,
        };
        let mut p = LayerParams::default().lfo1;
        p.wave = Lfo1Wave::Random;
        let half = CYCLE / 2;
        for i in 0..50u64 {
            let pos = i * CYCLE + CYCLE / 4;
            let a = lfo1_value(&p, pos + CYCLE, 1, 7, 0.0, &waves);
            let b = lfo1_value(&p, pos + half + half, 1, 7, 0.0, &waves);
            assert_eq!(a, b);
        }
    }
}
