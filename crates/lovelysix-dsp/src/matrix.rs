//! The modulation matrix: every source can reach every destination by its own signed amount.

pub const SOURCES: usize = 10;
pub const DESTS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Source {
    Env1,
    Env2,
    Lfo1,
    Lfo2,
    Dds2,
    Velocity,
    Note,
    Touch,
    Wheel,
    Slide,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Dest {
    Pitch1,
    Pitch2,
    Detune,
    Morph,
    CrossMod,
    Width,
    Mix,
    Cutoff,
    Resonance,
    Level,
    Pan,
    Lfo1Rate,
}

pub const SOURCE_NAMES: [&str; SOURCES] = [
    "ENV 1", "ENV 2", "LFO 1", "LFO 2", "DDS 2", "VEL", "NOTE", "TOUCH", "WHEEL", "SLIDE",
];
pub const DEST_NAMES: [&str; DESTS] = [
    "DDS 1", "DDS 2", "DETUNE", "WAVE", "X-MOD", "PW", "MIX", "FREQ", "RES", "LEVEL", "PAN", "RATE",
];

/// Amounts in `-1..=1`, indexed `[source][destination]`.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Matrix(pub [[f32; DESTS]; SOURCES]);

impl Matrix {
    pub fn set(&mut self, source: Source, dest: Dest, amount: f32) {
        self.0[source as usize][dest as usize] = amount;
    }

    pub fn with(mut self, source: Source, dest: Dest, amount: f32) -> Self {
        self.set(source, dest, amount);
        self
    }
}

/// Amounts converted to engine units and smoothed, ready for the voices.
#[derive(Clone, Copy, Debug)]
pub struct Routing {
    pub gain: [[f32; DESTS]; SOURCES],
    /// Which sources reach anything at all.
    pub live: [bool; SOURCES],
}

impl Default for Routing {
    fn default() -> Self {
        Self {
            gain: [[0.0; DESTS]; SOURCES],
            live: [false; SOURCES],
        }
    }
}

/// Converts a fader amount to engine units. Wide ranges are curved so small settings stay usable.
fn scale(dest: usize, a: f32) -> f32 {
    match dest {
        // Octaves.
        0 | 1 => 4.0 * a * a * a,
        3 => 15.0 * a,
        5 => 0.48 * a,
        7 => 8.0 * a * a.abs(),
        11 => 6.0 * a,
        _ => a,
    }
}

impl Routing {
    /// Moves towards `target` by `coef` (1 jumps there).
    pub fn follow(&mut self, target: &Matrix, coef: f32) {
        for s in 0..SOURCES {
            let mut live = false;
            for d in 0..DESTS {
                let goal = scale(d, target.0[s][d]);
                let g = &mut self.gain[s][d];
                *g += (goal - *g) * coef;
                if (goal - *g).abs() < 1.0e-5 {
                    *g = goal;
                }
                live |= *g != 0.0;
            }
            self.live[s] = live;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_and_settles_exactly() {
        let mut r = Routing::default();
        let m = Matrix::default().with(Source::Wheel, Dest::Cutoff, -0.5);
        for _ in 0..200 {
            r.follow(&m, 0.2);
        }
        assert_eq!(r.gain[Source::Wheel as usize][Dest::Cutoff as usize], -2.0);
        assert!(r.live[Source::Wheel as usize] && !r.live[Source::Env1 as usize]);
        for _ in 0..200 {
            r.follow(&Matrix::default(), 0.2);
        }
        assert!(r.live.iter().all(|l| !l));
    }
}
