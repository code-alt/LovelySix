//! Small numeric helpers used in the audio path. Everything here is allocation free.

/// Fast `2^x`. Relative error is below 3e-7 over the whole audio range.
#[inline(always)]
pub fn exp2(x: f32) -> f32 {
    let x = x.clamp(-120.0, 120.0);
    let i = x.round_ties_even();
    let f = x - i;
    let p = 1.0
        + f * (std::f32::consts::LN_2
            + f * (0.240_226_5
                + f * (0.055_504_11
                    + f * (0.009_618_129 + f * (0.001_333_355_8 + f * 0.000_154_035_3)))));
    p * f32::from_bits((((i as i32) + 127) << 23) as u32)
}

/// Four `2^x` at once; the loop vectorises.
#[inline(always)]
pub fn exp2x4(x: [f32; 4]) -> [f32; 4] {
    let mut out = [0.0; 4];
    for i in 0..4 {
        out[i] = exp2(x[i]);
    }
    out
}

/// Pade approximant of `tan(x)`, accurate to better than 1e-5 for `|x| < 1`.
#[inline(always)]
pub fn tan(x: f32) -> f32 {
    let x2 = x * x;
    x * (945.0 - 105.0 * x2 + x2 * x2) / (945.0 - 420.0 * x2 + 15.0 * x2 * x2)
}

/// `tanh(x) / x`, which is what a zero-delay solver needs to linearise a saturating stage.
#[inline(always)]
pub fn tanh_ratio(x: f32) -> f32 {
    let x2 = x * x;
    let num = 135_135.0 + x2 * (17_325.0 + x2 * (378.0 + x2));
    let den = 135_135.0 + x2 * (62_370.0 + x2 * (3_150.0 + 28.0 * x2));
    (num / den).min(1.0 / x.abs().max(1.0e-9))
}

/// Hyperbolic tangent built on [`tanh_ratio`].
#[inline(always)]
pub fn tanh(x: f32) -> f32 {
    x * tanh_ratio(x)
}

#[inline(always)]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Equal-tempered note number (fractional allowed) to Hz, A4 = 440 Hz.
#[inline(always)]
pub fn note_to_hz(note: f32) -> f32 {
    440.0 * exp2((note - 69.0) / 12.0)
}

/// Replaces values too small to hear (and denormals) with zero.
#[inline(always)]
pub fn flush(x: f32) -> f32 {
    if x.abs() < 1.0e-15 {
        0.0
    } else {
        x
    }
}

/// xorshift32. Deterministic, so renders are repeatable.
#[derive(Clone, Copy, Debug)]
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Self {
        // Scramble so that neighbouring seeds do not give neighbouring streams.
        let mut z = seed.wrapping_add(0x9E37_79B9);
        z = (z ^ (z >> 16)).wrapping_mul(0x85EB_CA6B);
        z = (z ^ (z >> 13)).wrapping_mul(0xC2B2_AE35);
        Self((z ^ (z >> 16)) | 1)
    }

    #[inline(always)]
    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform in `[-1, 1)`.
    #[inline(always)]
    pub fn bipolar(&mut self) -> f32 {
        (self.next_u32() as i32) as f32 * (1.0 / 2_147_483_648.0)
    }

    /// Uniform in `[0, 1)`.
    #[inline(always)]
    pub fn unipolar(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (1.0 / 16_777_216.0)
    }
}

/// One-pole coefficient that covers about 63% of a step in `seconds`.
pub fn one_pole_coef(seconds: f32, sample_rate: f32) -> f32 {
    1.0 - (-1.0 / (seconds * sample_rate).max(1.0)).exp()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp2_matches_std() {
        let mut x = -20.0f32;
        while x < 20.0 {
            let rel = (exp2(x) - x.exp2()).abs() / x.exp2();
            assert!(rel < 1.0e-6, "exp2({x}) off by {rel}");
            x += 0.013;
        }
    }

    #[test]
    fn tan_matches_std() {
        for i in 0..1000 {
            let x = i as f32 * 0.001;
            assert!((tan(x) - x.tan()).abs() < 2.0e-5, "tan({x})");
        }
    }

    #[test]
    fn tanh_is_bounded_and_accurate() {
        let mut x = -40.0f32;
        while x < 40.0 {
            assert!(tanh(x).abs() <= 1.0001);
            assert!((tanh(x) - x.tanh()).abs() < 1.0e-3, "tanh({x})");
            x += 0.017;
        }
    }

    #[test]
    fn note_reference() {
        assert!((note_to_hz(69.0) - 440.0).abs() < 1.0e-3);
        assert!((note_to_hz(57.0) - 220.0).abs() < 1.0e-3);
    }
}
