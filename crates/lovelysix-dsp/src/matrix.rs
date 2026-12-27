//! The modulation matrix: every source can reach every destination by its own signed amount.

pub const SOURCES: usize = 13;
pub const DESTS: usize = 34;
/// The first destinations follow their sources sample by sample. The others move faders whose exact
/// timing nobody hears, so they are worked out once per block.
pub const FAST: usize = 12;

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
    /// Expression pedal.
    Pedal,
    /// The bender left of its middle, `-1..=0`. A positive amount lowers, as on the hardware.
    BendLeft,
    /// The bender right of its middle, `0..=1`.
    BendRight,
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

    Env1Delay,
    Env1Attack,
    Env1Decay,
    Env1Sustain,
    Env1Release,
    Env2Attack,
    Env2Decay,
    Env2Sustain,
    Env2Release,
    Glide,

    PitchLfo1,
    VcfEnv,
    VcfLfo1,
    VcfDds2,
    VcaLfo1,
    Lfo1Delay,
    LfoPhase,
    Lfo2Rate,
    Lfo2Delay,
    DelayTime,
    DelayFeedback,
    DelayLevel,
}

pub const SOURCE_NAMES: [&str; SOURCES] = [
    "ENV 1", "ENV 2", "LFO 1", "LFO 2", "DDS 2", "VEL", "NOTE", "TOUCH", "WHEEL", "SLIDE", "PEDAL",
    "BEND L", "BEND R",
];
pub const DEST_NAMES: [&str; DESTS] = [
    "DDS 1", "DDS 2", "DETUNE", "WAVE", "X-MOD", "PW", "MIX", "FREQ", "RES", "LEVEL", "PAN",
    "RATE", "E1 DLY", "E1 A", "E1 D", "E1 S", "E1 R", "E2 A", "E2 D", "E2 S", "E2 R", "GLIDE",
    "DDS L1", "VCF ENV", "VCF L1", "VCF D2", "VCA L1", "L1 DLY", "PHASE", "L2 RATE", "L2 DLY",
    "D TIME", "D FEED", "D LEVEL",
];

/// Amounts in `-1..=1`, indexed `[source][destination]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix(pub [[f32; DESTS]; SOURCES]);

impl Default for Matrix {
    fn default() -> Self {
        Self([[0.0; DESTS]; SOURCES])
    }
}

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
    /// Which sources reach any of the fast destinations, and any of the slow ones.
    pub live: [bool; SOURCES],
    pub slow: [bool; SOURCES],
    /// Everything has arrived at these amounts.
    settled: Option<Matrix>,
}

impl Default for Routing {
    fn default() -> Self {
        Self {
            gain: [[0.0; DESTS]; SOURCES],
            live: [false; SOURCES],
            slow: [false; SOURCES],
            settled: None,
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
        // The rest is measured in fader travel: 1 is from one end to the other.
        _ => a,
    }
}

impl Routing {
    /// Moves towards `target` by `coef` (1 jumps there).
    pub fn follow(&mut self, target: &Matrix, coef: f32) {
        if self.settled.as_ref() == Some(target) {
            return;
        }
        let mut settled = true;
        for s in 0..SOURCES {
            let mut live = [false; 2];
            for d in 0..DESTS {
                let goal = scale(d, target.0[s][d]);
                let g = &mut self.gain[s][d];
                *g += (goal - *g) * coef;
                if (goal - *g).abs() < 1.0e-5 {
                    *g = goal;
                }
                settled &= *g == goal;
                live[(d >= FAST) as usize] |= *g != 0.0;
            }
            [self.live[s], self.slow[s]] = live;
        }
        self.settled = settled.then_some(*target);
    }

    /// Whether any slow destination is in use.
    pub fn is_slow(&self) -> bool {
        self.slow.contains(&true)
    }

    /// What all sources together do to one destination.
    pub fn sum(&self, values: &[f32; SOURCES], dest: Dest) -> f32 {
        let d = dest as usize;
        (0..SOURCES).map(|s| values[s] * self.gain[s][d]).sum()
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

    #[test]
    fn knows_slow_routes_from_fast_ones() {
        let mut r = Routing::default();
        r.follow(
            &Matrix::default().with(Source::Pedal, Dest::DelayTime, 0.5),
            1.0,
        );
        assert!(r.is_slow() && r.live.iter().all(|l| !l));
        let mut values = [0.0; SOURCES];
        values[Source::Pedal as usize] = 0.5;
        assert_eq!(r.sum(&values, Dest::DelayTime), 0.25);
        assert_eq!(Dest::Env1Delay as usize, FAST);
        assert_eq!(Dest::DelayLevel as usize, DESTS - 1);
        assert_eq!(Source::BendRight as usize, SOURCES - 1);
    }
}
