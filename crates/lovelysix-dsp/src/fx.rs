//! Stereo chorus and delay. Samples are 32-bit floats, whose 24-bit mantissa matches the resolution
//! of a 24-bit effects processor.

use crate::math::{flush, lerp, one_pole_coef, tanh};
use crate::params::ChorusMode;
use crate::seq::division_at;

/// Longest delay in seconds. Synced times that would exceed it are halved until they fit.
pub const MAX_DELAY: f32 = 2.5;

/// Circular buffer with four-point interpolated reads.
struct Line {
    buf: Vec<f32>,
    pos: usize,
}

impl Line {
    fn new(samples: usize) -> Self {
        Self {
            buf: vec![0.0; samples.next_power_of_two()],
            pos: 0,
        }
    }

    #[inline(always)]
    fn write(&mut self, x: f32) {
        self.pos = (self.pos + 1) & (self.buf.len() - 1);
        self.buf[self.pos] = x;
    }

    /// Value `delay` samples before the last write (at least 1).
    #[inline(always)]
    fn read(&self, delay: f64) -> f32 {
        let delay = delay.clamp(1.0, (self.buf.len() - 4) as f64);
        let whole = delay as usize;
        let t = (delay - whole as f64) as f32;
        let mask = self.buf.len() - 1;
        let at = |back: usize| self.buf[(self.pos + self.buf.len() - back) & mask];
        let (a, b, c, d) = (at(whole - 1), at(whole), at(whole + 1), at(whole + 2));
        let c1 = 0.5 * (c - a);
        let c2 = a - 2.5 * b + 2.0 * c - 0.5 * d;
        let c3 = 0.5 * (d - a) + 1.5 * (b - c);
        ((c3 * t + c2) * t + c1) * t + b
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

/// Two cascaded one-pole low-passes.
#[derive(Clone, Copy, Default)]
struct Dull {
    a: f32,
    b: f32,
}

impl Dull {
    #[inline(always)]
    fn tick(&mut self, x: f32, coef: f32) -> f32 {
        self.a += (x - self.a) * coef;
        self.b += (self.a - self.b) * coef;
        self.b
    }

    fn settle(&mut self) {
        self.a = flush(self.a);
        self.b = flush(self.b);
    }
}

#[inline(always)]
fn triangle(p: f32) -> f32 {
    let p = p - p.floor();
    1.0 - 4.0 * (p - 0.5).abs()
}

/// Bucket-brigade style chorus. Each ear has its own delay line, and the two sweep in opposite
/// directions, so a binaural signal stays binaural.
///
/// * I: one slow, shallow sweep.
/// * II: two taps, quicker and denser.
/// * I + II: three taps with a slow sweep and a fast shimmer, like a string-machine ensemble.
pub struct Chorus {
    lines: [Line; 2],
    into: [Dull; 2],
    out: [Dull; 2],
    slow: f32,
    fast: f32,
    /// Fade of each mode, so switching never clicks.
    fade: [f32; 3],
    fade_coef: f32,
    dull_coef: f32,
    rate: f32,
}

impl Chorus {
    pub fn new(rate: f32) -> Self {
        Self {
            lines: [
                Line::new((0.02 * rate) as usize),
                Line::new((0.02 * rate) as usize),
            ],
            into: Default::default(),
            out: Default::default(),
            slow: 0.0,
            fast: 0.0,
            fade: [0.0; 3],
            fade_coef: one_pole_coef(0.02, rate),
            dull_coef: 1.0 - (-std::f32::consts::TAU * 11_000.0 / rate).exp(),
            rate,
        }
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], mode: ChorusMode) {
        let goal = match mode {
            ChorusMode::Off => [0.0, 0.0, 0.0],
            ChorusMode::One => [1.0, 0.0, 0.0],
            ChorusMode::Two => [0.0, 1.0, 0.0],
            ChorusMode::Both => [0.0, 0.0, 1.0],
        };
        if mode == ChorusMode::Off && self.fade.iter().all(|f| *f < 1.0e-5) {
            self.fade = [0.0; 3];
            // Keep the lines fed so switching on does not play stale audio.
            for (l, r) in left.iter().zip(right.iter()) {
                self.lines[0].write(*l);
                self.lines[1].write(*r);
            }
            return;
        }
        let ms = self.rate * 0.001;
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            for (f, g) in self.fade.iter_mut().zip(goal) {
                *f += (g - *f) * self.fade_coef;
            }
            let slow_hz = 0.51 * self.fade[0] + 0.86 * self.fade[1] + 0.62 * self.fade[2];
            self.slow = (self.slow + slow_hz / self.rate).fract();
            self.fast = (self.fast + 5.9 / self.rate).fract();
            let amount = (self.fade[0] + self.fade[1] + self.fade[2]).min(1.0);

            for (ear, x) in [l, r].into_iter().enumerate() {
                let sign = if ear == 0 { 1.0 } else { -1.0 };
                // The charge buckets saturate softly.
                let dry = *x;
                let fed = self.into[ear].tick(dry, self.dull_coef);
                self.lines[ear].write(tanh(fed * 0.8) * 1.25);
                let tap = |phase: f32, depth: f32, shimmer: f32| {
                    let sweep = sign * depth * triangle(self.slow + phase);
                    let quick = shimmer * triangle(self.fast + phase);
                    self.lines[ear].read(((3.9 + sweep + quick) * ms) as f64)
                };
                let mut wet = 0.0;
                if self.fade[0] > 1.0e-5 {
                    wet += self.fade[0] * tap(0.0, 1.55, 0.0);
                }
                if self.fade[1] > 1.0e-5 {
                    wet += self.fade[1] * 0.75 * (tap(0.0, 1.9, 0.0) + tap(0.38, 1.4, 0.0));
                }
                if self.fade[2] > 1.0e-5 {
                    let sum = tap(0.0, 1.7, 0.16) + tap(0.333, 1.7, 0.16) + tap(0.667, 1.7, 0.16);
                    wet += self.fade[2] * 0.66 * sum;
                }
                let wet = self.out[ear].tick(wet, self.dull_coef);
                *x = dry * lerp(1.0, 0.72, amount) + wet * 0.72;
            }
        }
        for ear in 0..2 {
            self.into[ear].settle();
            self.out[ear].settle();
        }
    }

    pub fn clear(&mut self) {
        self.lines.iter_mut().for_each(Line::clear);
        self.into = Default::default();
        self.out = Default::default();
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DelaySettings {
    pub seconds: f32,
    pub feedback: f32,
    pub level: f32,
    pub freeze: bool,
}

/// Stereo delay whose repeats darken and saturate. Moving the time bends the pitch, like tape.
pub struct Delay {
    lines: [Line; 2],
    tone: [Dull; 2],
    low: [f32; 2],
    /// Current length. Double precision, because single would stall short of long times.
    samples: f64,
    feedback: f32,
    level: f32,
    frozen: f32,
    glide: f64,
    fade: f32,
    tone_coef: f32,
    low_coef: f32,
    rate: f32,
    jump: bool,
}

impl Delay {
    pub fn new(rate: f32) -> Self {
        let size = (MAX_DELAY * rate) as usize + 8;
        Self {
            lines: [Line::new(size), Line::new(size)],
            tone: Default::default(),
            low: [0.0; 2],
            samples: (0.35 * rate) as f64,
            feedback: 0.0,
            level: 0.0,
            frozen: 0.0,
            glide: one_pole_coef(0.09, rate) as f64,
            fade: one_pole_coef(0.01, rate),
            tone_coef: 1.0 - (-std::f32::consts::TAU * 7_500.0 / rate).exp(),
            low_coef: 1.0 - (-std::f32::consts::TAU * 60.0 / rate).exp(),
            rate,
            jump: false,
        }
    }

    pub fn process(&mut self, left: &mut [f32], right: &mut [f32], s: &DelaySettings) {
        // Whole samples, so a loop at rest is not dulled by interpolation.
        let goal = (s.seconds.clamp(0.001, MAX_DELAY) as f64 * self.rate as f64).round();
        let hold = if s.freeze { 1.0 } else { 0.0 };
        if std::mem::take(&mut self.jump) {
            self.samples = goal;
            self.feedback = s.feedback.clamp(0.0, 1.0);
            self.level = s.level.clamp(0.0, 1.0);
            self.frozen = hold;
        }
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            self.samples += (goal - self.samples) * self.glide;
            if (goal - self.samples).abs() < 0.01 {
                self.samples = goal;
            }
            self.feedback += (s.feedback.clamp(0.0, 1.0) - self.feedback) * self.fade;
            self.level += (s.level.clamp(0.0, 1.0) - self.level) * self.fade;
            self.frozen += (hold - self.frozen) * self.fade;
            let dry_gain = (2.0 - 2.0 * self.level).min(1.0);
            let wet_gain = (2.0 * self.level).min(1.0);

            for (ear, x) in [l, r].into_iter().enumerate() {
                // The write happens after the read, hence one sample less.
                let echo = self.lines[ear].read(self.samples - 1.0);
                let toned = self.tone[ear].tick(echo, self.tone_coef);
                self.low[ear] += (toned - self.low[ear]) * self.low_coef;
                let warm = tanh((toned - self.low[ear]) * 1.1 * self.feedback);
                // Frozen, the loop recirculates untouched and hears nothing new.
                let back = lerp(*x + warm, echo, self.frozen);
                self.lines[ear].write(flush(back));
                *x = *x * dry_gain + echo * wet_gain;
            }
        }
        for ear in 0..2 {
            self.tone[ear].settle();
            self.low[ear] = flush(self.low[ear]);
        }
    }

    pub fn clear(&mut self) {
        self.lines.iter_mut().for_each(Line::clear);
        self.tone = Default::default();
        self.low = [0.0; 2];
    }

    /// Takes the next settings over at once instead of gliding there.
    pub fn jump(&mut self) {
        self.jump = true;
    }
}

/// Free-running delay time for a fader position: 1 ms to 1 s, with the short times spread out.
pub fn delay_seconds(position: f32) -> f32 {
    let p = position.clamp(0.0, 1.0);
    0.001 + 0.999 * p * p
}

/// Note length for the same fader when synced, shortest at the bottom.
pub fn delay_division(position: f32) -> usize {
    division_at(1.0 - position)
}

/// Seconds for a note length, halved until it fits the delay line.
pub fn synced_delay(beats: f64, tempo: f64) -> f32 {
    let mut seconds = beats * 60.0 / tempo.max(1.0);
    while seconds > MAX_DELAY as f64 {
        seconds *= 0.5;
    }
    seconds as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_arrives_on_time() {
        let mut d = Delay::new(48_000.0);
        let s = DelaySettings {
            seconds: 0.1,
            feedback: 0.0,
            level: 1.0,
            freeze: false,
        };
        let (mut l, mut r) = (vec![0.0; 96_000], vec![0.0; 96_000]);
        d.process(&mut l, &mut r, &s);
        l.fill(0.0);
        l[0] = 1.0;
        d.process(&mut l, &mut r, &s);
        let at = (0..l.len())
            .max_by(|a, b| l[*a].abs().total_cmp(&l[*b].abs()))
            .unwrap();
        assert!((4_799..=4_801).contains(&at), "echo at {at}");
        assert!(r.iter().all(|x| x.abs() < 1.0e-6), "left leaked into right");
    }

    #[test]
    fn long_notes_are_halved_to_fit() {
        assert!((synced_delay(1.0, 120.0) - 0.5).abs() < 1.0e-6);
        assert!((synced_delay(8.0, 60.0) - 2.0).abs() < 1.0e-6);
    }
}
