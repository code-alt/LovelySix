//! Sixteen original single-cycle waves, stored as one band-limited table per octave.
//!
//! The waves are computed from formulas at start-up. Nothing is sampled from hardware.

use std::f64::consts::PI;
use std::sync::{Arc, OnceLock};

use crate::fft::fft;

pub const WAVE_COUNT: usize = 16;
pub const TABLE_BITS: u32 = 12;
pub const TABLE_LEN: usize = 1 << TABLE_BITS;
/// Level `k` holds `1024 >> k` harmonics.
pub const LEVELS: usize = 11;
const MAX_HARMONIC: usize = 1024;
const SOURCE_LEN: usize = 16_384;

/// One extra point lets linear interpolation read past the end without wrapping.
pub type Table = [f32; TABLE_LEN + 1];

pub const WAVE_NAMES: [&str; WAVE_COUNT] = [
    "Drawbar", "Reed", "Glass", "Ah", "Oh", "Comb", "Bell", "Nasal", "Choir", "Fifths", "Swarm",
    "Hollow", "Metal", "Fold", "Steps", "Shard",
];

pub struct WaveBank {
    tables: Vec<Table>,
    sine: Box<Table>,
}

impl WaveBank {
    /// The bank is identical for every instance, so it is built once and shared.
    pub fn shared() -> Arc<WaveBank> {
        static BANK: OnceLock<Arc<WaveBank>> = OnceLock::new();
        BANK.get_or_init(|| Arc::new(WaveBank::build())).clone()
    }

    fn build() -> Self {
        let mut tables = Vec::with_capacity(WAVE_COUNT * LEVELS);
        for slot in 0..WAVE_COUNT {
            let (re, im) = spectrum(slot);
            let mut scale = 0.0;
            for level in 0..LEVELS {
                let wave = synthesise(&re, &im, MAX_HARMONIC >> level);
                if level == 0 {
                    // Every level shares the scale of the full-bandwidth wave, so the loudness
                    // does not jump between octaves.
                    let peak = wave.iter().fold(0.0f64, |m, x| m.max(x.abs()));
                    let rms = (wave.iter().map(|x| x * x).sum::<f64>() / wave.len() as f64).sqrt();
                    scale = (0.62 / rms).min(1.25 / peak);
                }
                let mut table = [0.0f32; TABLE_LEN + 1];
                for (dst, src) in table.iter_mut().zip(wave.iter()) {
                    *dst = (src * scale) as f32;
                }
                table[TABLE_LEN] = table[0];
                tables.push(table);
            }
        }

        let mut sine = Box::new([0.0f32; TABLE_LEN + 1]);
        for (i, x) in sine.iter_mut().enumerate() {
            *x = (2.0 * PI * i as f64 / TABLE_LEN as f64).sin() as f32;
        }

        Self { tables, sine }
    }

    #[inline(always)]
    pub fn sine(&self) -> &Table {
        &self.sine
    }

    #[inline(always)]
    pub fn table(&self, slot: usize, level: usize) -> &Table {
        &self.tables[slot.min(WAVE_COUNT - 1) * LEVELS + level.min(LEVELS - 1)]
    }
}

/// Picks the brightest table whose harmonics stay below the oversampled Nyquist frequency.
///
/// `inc` is the phase increment as a fraction of 2^32.
#[inline(always)]
pub fn level_for(inc: u32) -> usize {
    let bits = 32 - inc.leading_zeros() as i32;
    (bits - 21).clamp(0, LEVELS as i32 - 1) as usize
}

/// Linear-interpolated lookup with a 32-bit phase.
#[inline(always)]
pub fn read(table: &Table, phase: u32) -> f32 {
    const FRAC_BITS: u32 = 32 - TABLE_BITS;
    let idx = (phase >> FRAC_BITS) as usize;
    let frac = (phase & ((1 << FRAC_BITS) - 1)) as f32 * (1.0 / (1u32 << FRAC_BITS) as f32);
    let a = table[idx];
    a + (table[idx + 1] - a) * frac
}

fn synthesise(re: &[f64], im: &[f64], harmonics: usize) -> Vec<f64> {
    let mut r = vec![0.0; TABLE_LEN];
    let mut i = vec![0.0; TABLE_LEN];
    for h in 1..=harmonics.min(MAX_HARMONIC) {
        r[h] = re[h] * 0.5;
        i[h] = im[h] * 0.5;
        r[TABLE_LEN - h] = re[h] * 0.5;
        i[TABLE_LEN - h] = -im[h] * 0.5;
    }
    fft(&mut r, &mut i, true);
    r
}

/// Harmonics `1..=1024` of one slot. `(0, -a)` is a sine of amplitude `a`.
fn spectrum(slot: usize) -> (Vec<f64>, Vec<f64>) {
    let mut re = vec![0.0; MAX_HARMONIC + 1];
    let mut im = vec![0.0; MAX_HARMONIC + 1];
    // Fixed pseudo-random phases keep the dense waves from being one tall spike.
    let scatter = |h: usize| 2.0 * PI * ((h * h * 37 + h * 101) % 256) as f64 / 256.0;
    let bump = |h: f64, centre: f64, width: f64| (-((h - centre) / width).powi(2)).exp();

    match slot {
        13 => return analyse(|x| (3.6 * (2.0 * PI * x).sin() + 0.4).sin()),
        14 => return analyse(|x| ((2.0 * PI * x).sin() * 4.0).round() / 4.0),
        15 => {
            return analyse(|x| {
                let window = 1.0 - x;
                (2.0 * ((x * 2.73) % 1.0) - 1.0) * (0.35 + 0.65 * window)
            })
        }
        _ => {}
    }

    for h in 1..=MAX_HARMONIC {
        let n = h as f64;
        let odd = h % 2 == 1;
        let (amp, phase) = match slot {
            0 => {
                let bar = match h {
                    1 => 1.0,
                    2 => 0.8,
                    3 => 0.55,
                    4 => 0.5,
                    6 => 0.3,
                    8 => 0.28,
                    12 => 0.12,
                    16 => 0.1,
                    _ => 0.0,
                };
                (bar, 0.0)
            }
            1 => (
                if odd { 1.0 / n } else { 0.12 / n } * (1.0 + 3.0 * bump(n, 7.0, 2.6)),
                0.0,
            ),
            2 => (
                match h {
                    1 => 1.0,
                    5 => 0.42,
                    11 => 0.3,
                    17 => 0.2,
                    23 => 0.14,
                    31 => 0.09,
                    _ => 0.0,
                },
                0.0,
            ),
            3 => (
                (1.0 / n)
                    * (0.25
                        + 3.2 * bump(n, 5.0, 1.8)
                        + 2.6 * bump(n, 9.0, 2.0)
                        + 2.4 * bump(n, 20.0, 3.5)),
                0.0,
            ),
            4 => (
                (1.0 / n)
                    * (0.5
                        + 2.8 * bump(n, 3.0, 1.2)
                        + 1.8 * bump(n, 6.0, 1.6)
                        + 0.9 * bump(n, 19.0, 3.0)),
                0.0,
            ),
            5 => (
                if h % 4 == 0 {
                    0.0
                } else {
                    (PI * n / 4.0).sin().abs() / n.powf(0.8)
                },
                0.0,
            ),
            6 => (
                if h % 3 == 1 {
                    (-(n - 1.0) / 14.0).exp() * if h == 1 { 1.0 } else { 0.5 }
                } else {
                    0.0
                },
                scatter(h) * 0.5,
            ),
            7 => ((PI * n * 0.11).sin().abs() / n * 2.2, 0.0),
            8 => (
                (1.0 / n) * (1.0 + 1.5 * bump(n, 12.0, 5.0)),
                if h == 1 { 0.0 } else { scatter(h) },
            ),
            9 => (
                if h % 2 == 0 || h % 3 == 0 {
                    1.6 / n
                } else if h == 1 {
                    0.7
                } else {
                    0.15 / n
                },
                0.0,
            ),
            10 => (
                if h == 1 {
                    0.6
                } else {
                    0.32 * (-(n - 2.0) / 40.0).exp()
                },
                if h == 1 { 0.0 } else { scatter(h) },
            ),
            11 => (
                if odd {
                    1.0 / (n * n) + 0.09 * bump(n, 17.0, 4.0)
                } else {
                    0.0
                },
                0.0,
            ),
            _ => (
                (if h == 1 { 0.8 } else { 0.0 })
                    + 0.5 * bump(n, 7.0, 0.9)
                    + 0.42 * bump(n, 13.0, 1.1)
                    + 0.36 * bump(n, 22.0, 1.4)
                    + 0.25 * bump(n, 37.0, 1.8),
                if h == 1 { 0.0 } else { scatter(h) },
            ),
        };
        re[h] = amp * phase.sin();
        im[h] = -amp * phase.cos();
    }
    (re, im)
}

/// Samples a time-domain shape densely, then keeps only the harmonics the tables can hold.
fn analyse(shape: impl Fn(f64) -> f64) -> (Vec<f64>, Vec<f64>) {
    let mut re: Vec<f64> = (0..SOURCE_LEN)
        .map(|i| shape(i as f64 / SOURCE_LEN as f64))
        .collect();
    let mut im = vec![0.0; SOURCE_LEN];
    fft(&mut re, &mut im, false);
    let k = 2.0 / SOURCE_LEN as f64;
    let mut out_re = vec![0.0; MAX_HARMONIC + 1];
    let mut out_im = vec![0.0; MAX_HARMONIC + 1];
    for h in 1..=MAX_HARMONIC {
        out_re[h] = re[h] * k;
        out_im[h] = im[h] * k;
    }
    (out_re, out_im)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_finite_and_levelled() {
        let bank = WaveBank::shared();
        for slot in 0..WAVE_COUNT {
            for level in 0..LEVELS {
                let t = bank.table(slot, level);
                assert!(
                    t.iter().all(|x| x.is_finite() && x.abs() < 2.0),
                    "{slot}/{level}"
                );
                assert_eq!(t[0], t[TABLE_LEN]);
            }
            let rms =
                (bank.table(slot, 0).iter().map(|x| x * x).sum::<f32>() / TABLE_LEN as f32).sqrt();
            assert!((0.2..0.7).contains(&rms), "{} rms {rms}", WAVE_NAMES[slot]);
        }
    }

    #[test]
    fn harmonics_stay_below_nyquist() {
        for note in 0..128 {
            let dt = crate::math::note_to_hz(note as f32) / 192_000.0;
            let level = level_for((dt as f64 * 4_294_967_296.0) as u32);
            let top = (MAX_HARMONIC >> level) as f32 * dt;
            assert!(
                top <= 0.5 || level == LEVELS - 1,
                "note {note} reaches {top}"
            );
        }
    }
}
