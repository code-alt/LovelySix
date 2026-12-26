//! Measurements on rendered audio.

use rustfft::{num_complex::Complex, FftPlanner};

/// Seven-term Blackman-Harris window. Side lobes sit below -160 dB, so leakage never hides aliasing.
fn window(i: usize, n: usize) -> f64 {
    const A: [f64; 7] = [
        0.271_051_400_693_42,
        0.433_297_939_234_48,
        0.218_122_999_543_11,
        0.065_925_446_388_03,
        0.010_811_742_098_37,
        0.000_776_584_825_22,
        0.000_013_887_217_35,
    ];
    let x = std::f64::consts::TAU * i as f64 / n as f64;
    A.iter()
        .enumerate()
        .map(|(k, a)| if k % 2 == 0 { *a } else { -*a } * (k as f64 * x).cos())
        .sum()
}

/// Power per FFT bin of the last power-of-two stretch of `signal`.
pub struct Spectrum {
    pub power: Vec<f64>,
    pub hz_per_bin: f64,
}

impl Spectrum {
    pub fn of(signal: &[f32], rate: f32) -> Self {
        let n = if signal.len().is_power_of_two() {
            signal.len()
        } else {
            signal.len().next_power_of_two() / 2
        };
        let tail = &signal[signal.len() - n..];
        let mut buf: Vec<Complex<f64>> = tail
            .iter()
            .enumerate()
            .map(|(i, x)| Complex::new(*x as f64 * window(i, n), 0.0))
            .collect();
        FftPlanner::new().plan_fft_forward(n).process(&mut buf);
        Self {
            power: buf[..n / 2].iter().map(|c| c.norm_sqr()).collect(),
            hz_per_bin: rate as f64 / n as f64,
        }
    }

    pub fn band(&self, low: f64, high: f64) -> f64 {
        let a = (low / self.hz_per_bin).ceil().max(0.0) as usize;
        let b = ((high / self.hz_per_bin) as usize).min(self.power.len());
        self.power.get(a..b).map_or(0.0, |s| s.iter().sum())
    }

    /// Splits the audible band into energy on multiples of `f0` and everything else.
    pub fn split_harmonics(&self, f0: f64, top: f64) -> (f64, f64) {
        const LOBE: f64 = 9.0;
        let (mut on, mut off) = (0.0, 0.0);
        let first = (20.0 / self.hz_per_bin) as usize;
        let last = ((top / self.hz_per_bin) as usize).min(self.power.len());
        for i in first..last {
            let f = i as f64 * self.hz_per_bin;
            let nearest = (f / f0).round() * f0;
            if (f - nearest).abs() <= LOBE * self.hz_per_bin {
                on += self.power[i];
            } else {
                off += self.power[i];
            }
        }
        (on, off)
    }

    /// Frequency of the strongest component, refined between bins.
    pub fn peak_hz(&self) -> f64 {
        let i = (2..self.power.len() - 1)
            .max_by(|a, b| self.power[*a].total_cmp(&self.power[*b]))
            .unwrap_or(2);
        let (a, b, c) = (
            self.power[i - 1].max(1e-300).ln(),
            self.power[i].max(1e-300).ln(),
            self.power[i + 1].max(1e-300).ln(),
        );
        let shift = 0.5 * (a - c) / (a - 2.0 * b + c);
        (i as f64 + shift) * self.hz_per_bin
    }
}

pub fn db(power_ratio: f64) -> f64 {
    10.0 * power_ratio.max(1.0e-30).log10()
}

/// Energy that is not on a harmonic of `f0`, relative to the energy that is, below 20 kHz.
pub fn alias_db(signal: &[f32], rate: f32, f0: f64) -> f64 {
    let (on, off) = Spectrum::of(signal, rate).split_harmonics(f0, 20_000.0);
    db(off / on)
}

/// Total harmonic distortion of a tone at `f0`, as a percentage.
pub fn thd_percent(signal: &[f32], rate: f32, f0: f64) -> f64 {
    let s = Spectrum::of(signal, rate);
    let w = 9.0 * s.hz_per_bin;
    let fundamental = s.band(f0 - w, f0 + w);
    let mut rest = 0.0;
    let mut k = 2.0;
    while k * f0 < 20_000.0 {
        rest += s.band(k * f0 - w, k * f0 + w);
        k += 1.0;
    }
    100.0 * (rest / fundamental).sqrt()
}

/// Pearson correlation between two channels: 1 is mono, 0 is unrelated, -1 is inverted.
pub fn correlation(a: &[f32], b: &[f32]) -> f64 {
    let n = a.len().min(b.len()) as f64;
    let mean = |x: &[f32]| x.iter().map(|v| *v as f64).sum::<f64>() / n;
    let (ma, mb) = (mean(a), mean(b));
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (*x as f64 - ma, *y as f64 - mb);
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    ab / (aa * bb).sqrt().max(1.0e-30)
}

pub fn rms(signal: &[f32]) -> f64 {
    (signal.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / signal.len().max(1) as f64).sqrt()
}

pub fn peak(signal: &[f32]) -> f32 {
    signal.iter().fold(0.0, |m, x| m.max(x.abs()))
}

pub fn cents(measured: f64, wanted: f64) -> f64 {
    1200.0 * (measured / wanted).log2()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(f: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (std::f64::consts::TAU * f * i as f64 / 48_000.0).sin() as f32)
            .collect()
    }

    #[test]
    fn a_pure_tone_has_no_aliasing_or_distortion() {
        let x = tone(1_661.2, 1 << 16);
        assert!(alias_db(&x, 48_000.0, 1_661.2) < -120.0);
        assert!(thd_percent(&x, 48_000.0, 1_661.2) < 1.0e-4);
        assert!((Spectrum::of(&x, 48_000.0).peak_hz() - 1_661.2).abs() < 0.01);
    }

    #[test]
    fn aliasing_is_seen_when_it_is_there() {
        let a = tone(1_661.2, 1 << 16);
        let b = tone(2_900.0, 1 << 16);
        let x: Vec<f32> = a.iter().zip(&b).map(|(a, b)| a + 0.001 * b).collect();
        assert!((alias_db(&x, 48_000.0, 1_661.2) + 60.0).abs() < 0.2);
    }

    #[test]
    fn correlation_reference_points() {
        let a = tone(440.0, 48_000);
        let inv: Vec<f32> = a.iter().map(|x| -x).collect();
        assert!((correlation(&a, &a) - 1.0).abs() < 1.0e-9);
        assert!((correlation(&a, &inv) + 1.0).abs() < 1.0e-9);
        assert!(correlation(&a, &tone(557.0, 48_000)).abs() < 0.01);
    }
}
