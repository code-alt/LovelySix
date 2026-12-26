//! The analog-style core: overdrive, high-pass, and a four-stage low-pass modelled on the
//! behaviour of the SSI2144 (24 dB/oct, rounded resonance, sine-like self-oscillation).

use crate::math::{flush, tanh, tanh_ratio};

/// Feedback gain at which an ideal four-stage ladder starts to oscillate.
const CRITICAL_FEEDBACK: f32 = 4.0;
/// Feedback at full resonance. Slightly past critical, so oscillation starts near 90%.
const MAX_FEEDBACK: f32 = 4.7;
/// Signal level inside the ladder relative to outside. Lower is cleaner.
const PAD: f32 = 0.45;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Drive {
    #[default]
    Off,
    /// Gentle saturation; resonance no longer thins out the lows.
    One,
    /// Two saturating stages in series.
    Two,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HighPass {
    #[default]
    Off,
    Fixed,
    /// Follows the low-pass cutoff, turning the pair into a band-pass.
    Track,
}

/// Resonance fader position to ladder feedback.
#[inline(always)]
pub fn feedback(resonance: f32) -> f32 {
    let r = resonance.clamp(0.0, 1.0);
    MAX_FEEDBACK * r * (1.35 - 0.35 * r)
}

/// Voices filtered side by side.
pub const LANES: usize = 4;
pub type Lanes = [f32; LANES];

#[inline(always)]
fn each(f: impl Fn(usize) -> f32) -> Lanes {
    [f(0), f(1), f(2), f(3)]
}

/// Four independent ladders, each with four identical saturating stages inside a feedback loop.
///
/// Each stage obeys `dv/dt = w (tanh(v_in) - tanh(v))`. The loop is solved without a unit delay:
/// every `tanh(x)` is written as `x * ratio(x)`, the resulting linear system is solved exactly,
/// and the ratios are refined once with the improved estimate. That chain cannot be shortened, so
/// the four ladders run in SIMD lanes and cost about the same as one.
#[derive(Clone, Copy, Debug, Default)]
pub struct LadderBank {
    state: [Lanes; 4],
    out: [Lanes; 4],
    input: Lanes,
}

impl LadderBank {
    /// * `g`: `tan(pi * cutoff / rate)`.
    /// * `k`: loop feedback from [`feedback`].
    /// * `compensation`: how much of the resonance bass loss to restore, `0..=1`.
    #[inline(always)]
    pub fn tick(&mut self, x: &Lanes, g: &Lanes, k: &Lanes, compensation: f32) -> Lanes {
        let x = each(|i| x[i] * PAD * (1.0 + compensation * k[i]));
        // Saturation inside the stages slows them down as resonance grows. Nudging the
        // coefficient keeps the whistle on the pitch the cutoff asks for.
        let g = each(|i| g[i] * (1.0 + detune_correction(k[i])));
        let s = self.state;
        let mut v = self.out;
        let mut u = self.input;

        for _ in 0..2 {
            let mut t = each(|i| tanh_ratio(u[i]));
            let mut b = [0.0; LANES];
            let mut gain = [1.0; LANES];
            let mut gs = [[0.0; LANES]; 4];
            let mut bs = [[0.0; LANES]; 4];
            for stage in 0..4 {
                let own = each(|i| tanh_ratio(v[stage][i]));
                let a = each(|i| 1.0 / (1.0 + g[i] * own[i]));
                gs[stage] = each(|i| a[i] * g[i] * t[i]);
                bs[stage] = each(|i| a[i] * s[stage][i]);
                b = each(|i| bs[stage][i] + gs[stage][i] * b[i]);
                gain = each(|i| gain[i] * gs[stage][i]);
                t = own;
            }
            let last = each(|i| (gain[i] * x[i] + b[i]) / (1.0 + gain[i] * k[i]));
            u = each(|i| x[i] - k[i] * last[i]);
            let mut below = u;
            for stage in 0..4 {
                v[stage] = each(|i| gs[stage][i] * below[i] + bs[stage][i]);
                below = v[stage];
            }
        }

        for stage in 0..4 {
            self.state[stage] = each(|i| 2.0 * v[stage][i] - s[stage][i]);
        }
        self.out = v;
        self.input = u;
        each(|i| v[3][i] * (1.0 / PAD))
    }

    /// Empties one ladder.
    pub fn clear(&mut self, lane: usize) {
        for stage in 0..4 {
            self.state[stage][lane] = 0.0;
            self.out[stage][lane] = 0.0;
        }
        self.input[lane] = 0.0;
    }

    /// Clears values too small to matter. Call once per block.
    pub fn settle(&mut self) {
        for lane in self.state.iter_mut().chain(self.out.iter_mut()) {
            for x in lane {
                *x = if x.is_finite() { flush(*x) } else { 0.0 };
            }
        }
        for x in &mut self.input {
            *x = if x.is_finite() { flush(*x) } else { 0.0 };
        }
    }
}

/// Fraction by which to raise the coefficient so self-oscillation lands on the cutoff pitch.
#[inline(always)]
fn detune_correction(k: f32) -> f32 {
    let over = (k - CRITICAL_FEEDBACK).max(0.0);
    // Fitted to the measured pitch error of the uncorrected filter.
    over * (0.062 - 0.025 * over)
}

/// Two-pole high-pass with a Butterworth response.
#[derive(Clone, Copy, Debug, Default)]
pub struct HighPassFilter {
    a: f32,
    b: f32,
}

impl HighPassFilter {
    /// `g` is `tan(pi * cutoff / rate)`.
    #[inline(always)]
    pub fn tick(&mut self, x: f32, g: f32) -> f32 {
        const DAMP: f32 = std::f32::consts::SQRT_2;
        let hp = (x - (DAMP + g) * self.a - self.b) / (1.0 + g * (DAMP + g));
        let v1 = g * hp;
        let bp = v1 + self.a;
        self.a = v1 + bp;
        let v2 = g * bp;
        let lp = v2 + self.b;
        self.b = v2 + lp;
        hp
    }

    pub fn settle(&mut self) {
        for x in [&mut self.a, &mut self.b] {
            *x = flush(*x);
            if !x.is_finite() {
                *x = 0.0;
            }
        }
    }
}

/// Saturation in front of the low-pass. A little asymmetry adds even harmonics; the layer output
/// is DC blocked.
#[inline(always)]
pub fn overdrive(x: f32, drive: Drive) -> f32 {
    match drive {
        Drive::Off => x,
        Drive::One => tanh(1.15 * x + 0.06) * 0.98,
        Drive::Two => {
            let first = tanh(2.6 * x + 0.14);
            tanh(2.1 * first - 0.05) * 0.92
        }
    }
}

/// Share of the resonance bass loss restored in each drive mode.
#[inline(always)]
pub fn compensation(drive: Drive) -> f32 {
    match drive {
        Drive::Off => 0.22,
        Drive::One => 0.55,
        Drive::Two => 0.40,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::tan;
    use std::f32::consts::{PI, TAU};

    const RATE: f32 = 192_000.0;

    fn gain_at(freq: f32, cutoff: f32, k: f32) -> f32 {
        let g = tan(PI * cutoff / RATE);
        let mut f = LadderBank::default();
        let (mut re, mut im) = (0.0f64, 0.0f64);
        let n = 96_000;
        for i in 0..2 * n {
            let ph = TAU * ((i as f64 * freq as f64 / RATE as f64).fract() as f32);
            let y = f.tick(&[0.02 * ph.sin(); 4], &[g; 4], &[k; 4], 0.0)[2];
            if i >= n {
                re += (y * ph.sin()) as f64;
                im += (y * ph.cos()) as f64;
            }
        }
        ((re * re + im * im).sqrt() * 2.0 / n as f64) as f32 / 0.02
    }

    #[test]
    fn slope_is_24_db_per_octave() {
        let a = 20.0 * gain_at(4_000.0, 500.0, 0.0).log10();
        let b = 20.0 * gain_at(8_000.0, 500.0, 0.0).log10();
        assert!((a - b - 24.0).abs() < 0.7, "slope {} dB/oct", a - b);
    }

    #[test]
    fn cutoff_is_where_four_poles_put_it() {
        // Four cascaded poles are 12 dB down at the cutoff.
        let at = 20.0 * gain_at(1_000.0, 1_000.0, 0.0).log10();
        assert!((at + 12.04).abs() < 0.3, "{at} dB at cutoff");
    }

    #[test]
    fn survives_abuse() {
        let mut f = LadderBank::default();
        let mut rng = crate::math::Rng::new(9);
        for n in 0..200_000 {
            let fc = 20.0 * (1.0 + 1000.0 * rng.unipolar());
            let x = if n % 500 < 250 { 8.0 } else { -8.0 };
            let y = f.tick(&[x; 4], &[tan(PI * fc / RATE); 4], &[MAX_FEEDBACK; 4], 0.55);
            assert!(y.iter().all(|y| y.is_finite() && y.abs() < 60.0), "{y:?}");
        }
    }
}
