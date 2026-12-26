//! Decimation from the oversampled voice rate back to the host rate.

use crate::BLOCK;

pub const MAX_FACTOR: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Oversampling {
    #[default]
    X4,
    X8,
}

impl Oversampling {
    #[inline(always)]
    pub fn factor(self) -> usize {
        match self {
            Oversampling::X4 => 4,
            Oversampling::X8 => 8,
        }
    }
}

/// Linear-phase half-band low-pass that drops every second sample.
struct HalfBand {
    /// Non-zero taps on one side of the centre, nearest first.
    taps: Vec<f32>,
    history: Vec<f32>,
    centre: usize,
}

impl HalfBand {
    fn new(length: usize, max_input: usize) -> Self {
        assert_eq!(length % 4, 3);
        let centre = (length - 1) / 2;
        const BETA: f64 = 10.0;
        let window = |i: f64| {
            let r = i / (centre as f64 + 1.0);
            bessel_i0(BETA * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(BETA)
        };
        let mut taps: Vec<f64> = (0..length.div_ceil(4))
            .map(|k| {
                let n = (2 * k + 1) as f64;
                let sinc = (std::f64::consts::FRAC_PI_2 * n).sin() / (std::f64::consts::PI * n);
                sinc * window(n)
            })
            .collect();
        let sum: f64 = taps.iter().sum();
        for t in &mut taps {
            *t *= 0.25 / sum;
        }
        Self {
            taps: taps.into_iter().map(|t| t as f32).collect(),
            history: vec![0.0; length - 1 + max_input],
            centre,
        }
    }

    /// Reads `2 * n` samples from the front of `data` and writes `n` back to the front.
    #[inline]
    fn process(&mut self, data: &mut [f32], n: usize) {
        let keep = 2 * self.centre;
        self.history[keep..keep + 2 * n].copy_from_slice(&data[..2 * n]);
        for j in 0..n {
            let window = &self.history[2 * j..2 * j + keep + 1];
            let mut acc = 0.5 * window[self.centre];
            for (k, t) in self.taps.iter().enumerate() {
                let d = 2 * k + 1;
                acc += t * (window[self.centre - d] + window[self.centre + d]);
            }
            data[j] = acc;
        }
        self.history.copy_within(2 * n..2 * n + keep, 0);
    }

    fn reset(&mut self) {
        self.history.fill(0.0);
    }
}

/// Three half-band stages; 4x oversampling skips the first.
pub struct Decimator {
    stages: [HalfBand; 3],
}

impl Default for Decimator {
    fn default() -> Self {
        Self::new()
    }
}

impl Decimator {
    pub fn new() -> Self {
        Self {
            stages: [
                HalfBand::new(19, BLOCK * 8),
                HalfBand::new(23, BLOCK * 4),
                // Steep: passes 20 kHz and removes everything that would fold below it.
                HalfBand::new(103, BLOCK * 2),
            ],
        }
    }

    /// Reduces `n * factor` samples at the front of `data` to `n`.
    #[inline]
    pub fn process(&mut self, data: &mut [f32], n: usize, factor: Oversampling) {
        if factor == Oversampling::X8 {
            self.stages[0].process(data, n * 4);
        }
        self.stages[1].process(data, n * 2);
        self.stages[2].process(data, n);
    }

    pub fn reset(&mut self) {
        for s in &mut self.stages {
            s.reset();
        }
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let mut k = 1.0;
    while term > sum * 1.0e-16 {
        term *= (x / (2.0 * k)).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(freq: f64, os: Oversampling) -> f64 {
        let factor = os.factor();
        let rate = 48_000.0 * factor as f64;
        let mut d = Decimator::new();
        let mut peak = 0.0f64;
        let mut n = 0u64;
        let mut buf = vec![0.0f32; BLOCK * factor];
        for block in 0..400 {
            for x in buf.iter_mut() {
                *x = (std::f64::consts::TAU * (n as f64 * freq / rate).fract()).sin() as f32;
                n += 1;
            }
            d.process(&mut buf, BLOCK, os);
            if block > 10 {
                peak = buf[..BLOCK].iter().fold(peak, |m, x| m.max(x.abs() as f64));
            }
        }
        20.0 * peak.max(1.0e-9).log10()
    }

    #[test]
    fn passes_audio_and_stops_images() {
        for os in [Oversampling::X4, Oversampling::X8] {
            for f in [100.0, 5_000.0, 15_001.0, 19_001.0] {
                assert!(
                    response(f, os).abs() < 0.1,
                    "{f} Hz {:?}: {}",
                    os,
                    response(f, os)
                );
            }
            for f in [29_001.0, 47_001.0, 77_001.0, 95_001.0] {
                assert!(
                    response(f, os) < -85.0,
                    "{f} Hz {:?}: {}",
                    os,
                    response(f, os)
                );
            }
        }
    }
}
