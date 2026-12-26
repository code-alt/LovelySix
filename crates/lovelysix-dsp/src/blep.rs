//! Four-point polyBLEP and polyBLAMP residuals.
//!
//! A naive waveform is wrong only near its steps and corners. Adding these residuals around each
//! one replaces the infinitely sharp edge with a cubic B-spline edge, which removes most aliasing.

/// Correction for a unit step, `a` samples away from it (`0 <= a < 2`). Add it before the step
/// and subtract it after.
#[inline(always)]
pub fn step(a: f32) -> f32 {
    let near = 0.5 + a * (-4.0 + a * a * (2.0 - 0.75 * a)) * (1.0 / 6.0);
    let b = (2.0 - a).max(0.0);
    let b2 = b * b;
    let far = b2 * b2 * (1.0 / 24.0);
    if a < 1.0 {
        near
    } else {
        far
    }
}

/// Correction for a unit change of slope (per sample), `a` samples away. Same sign on both sides.
#[inline(always)]
pub fn corner(a: f32) -> f32 {
    let a2 = a * a;
    let near = 7.0 / 30.0 - 0.5 * a + a2 * (1.0 / 3.0 + a2 * (-1.0 / 12.0 + a * (1.0 / 40.0)));
    let b = (2.0 - a).max(0.0);
    let b2 = b * b;
    let far = b2 * b2 * b * (1.0 / 120.0);
    if a < 1.0 {
        near
    } else {
        far
    }
}

/// Lets an oscillator correct samples it has already produced, at the cost of two samples of
/// delay at the oversampled rate.
#[derive(Clone, Copy, Default, Debug)]
pub struct EdgeBuffer {
    buf: [f32; 4],
}

impl EdgeBuffer {
    /// Registers a jump of `height` that happened `age` samples before the current one.
    #[inline(always)]
    pub fn add_step(&mut self, age: f32, height: f32) {
        self.buf[0] += height * step(2.0 - age);
        self.buf[1] += height * step(1.0 - age);
        self.buf[2] -= height * step(age);
        self.buf[3] -= height * step(1.0 + age);
    }

    /// Registers a change of slope (per sample) that happened `age` samples ago.
    #[inline(always)]
    pub fn add_corner(&mut self, age: f32, slope: f32) {
        self.buf[0] += slope * corner(2.0 - age);
        self.buf[1] += slope * corner(1.0 - age);
        self.buf[2] += slope * corner(age);
        self.buf[3] += slope * corner(1.0 + age);
    }

    /// Adds the naive value of the current sample and returns the finished sample from two ago.
    #[inline(always)]
    pub fn push(&mut self, naive: f32) -> f32 {
        self.buf[2] += naive;
        let out = self.buf[0];
        self.buf = [self.buf[1], self.buf[2], self.buf[3], 0.0];
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn residuals_are_continuous() {
        assert!((step(0.0) - 0.5).abs() < 1.0e-6);
        assert!((step(0.9999) - step(1.0001)).abs() < 1.0e-3);
        assert!(step(2.0).abs() < 1.0e-6);
        assert!((corner(0.0) - 7.0 / 30.0).abs() < 1.0e-6);
        assert!((corner(0.9999) - corner(1.0001)).abs() < 1.0e-3);
        assert!(corner(2.0).abs() < 1.0e-6);
    }

    #[test]
    fn step_ends_at_its_height() {
        let mut e = EdgeBuffer::default();
        let mut out = Vec::new();
        for n in 0..12 {
            if n == 5 {
                e.add_step(0.3, 1.0);
            }
            out.push(e.push(if n >= 5 { 1.0 } else { 0.0 }));
        }
        assert!(out[..4].iter().all(|x| x.abs() < 1.0e-6));
        assert!(out[9..].iter().all(|x| (x - 1.0).abs() < 1.0e-6));
        assert!(out.windows(2).all(|w| w[1] >= w[0] - 1.0e-6));
    }
}
