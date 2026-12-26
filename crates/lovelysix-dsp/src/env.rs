//! Envelope generator with analog-style curves and exact stage times.

/// Stage times in seconds; `sustain` is a level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnvSettings {
    /// Wait between the key press and the attack.
    pub delay: f32,
    pub attack: f32,
    /// Wait at the peak before the decay.
    pub hold: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    /// Repeat attack, hold and decay for as long as the key is down.
    pub looped: bool,
}

impl Default for EnvSettings {
    fn default() -> Self {
        Self {
            delay: 0.0,
            attack: 0.001,
            hold: 0.0,
            decay: 0.5,
            sustain: 1.0,
            release: 0.05,
            looped: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Idle,
    Delay,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
}

// Curvature of each segment: 0 would be a straight line.
const ATTACK_CURVE: f32 = 1.4;
const FALL_CURVE: f32 = 4.6;

#[derive(Clone, Copy, Debug)]
pub struct Envelope {
    stage: Stage,
    level: f32,
    /// Samples left in the current timed stage.
    left: f32,
    total: f32,
    goal: f32,
    asymptote: f32,
    mult: f32,
    rate: f32,
    settings: EnvSettings,
}

impl Envelope {
    pub fn new(rate: f32) -> Self {
        Self {
            stage: Stage::Idle,
            level: 0.0,
            left: 0.0,
            total: 1.0,
            goal: 0.0,
            asymptote: 0.0,
            mult: 0.0,
            rate,
            settings: EnvSettings::default(),
        }
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    pub fn level(&self) -> f32 {
        self.level
    }

    pub fn is_idle(&self) -> bool {
        self.stage == Stage::Idle
    }

    /// Applies new fader positions. A stage already in progress keeps its place and finishes in
    /// the new time.
    pub fn configure(&mut self, new: EnvSettings) {
        if new == self.settings {
            return;
        }
        let old = std::mem::replace(&mut self.settings, new);
        let (was, now, curve) = match self.stage {
            Stage::Delay => (old.delay, new.delay, 0.0),
            Stage::Attack => (old.attack, new.attack, ATTACK_CURVE),
            Stage::Hold => (old.hold, new.hold, 0.0),
            Stage::Decay => (old.decay, new.decay, FALL_CURVE),
            Stage::Release => (old.release, new.release, FALL_CURVE),
            Stage::Idle | Stage::Sustain => return,
        };
        if self.stage == Stage::Decay && old.sustain != new.sustain {
            self.goal = new.sustain;
        } else if was == now {
            return;
        }
        let done = 1.0 - (self.left / self.total).clamp(0.0, 1.0);
        let total = (now * self.rate).max(1.0);
        let left = (total * (1.0 - done)).max(1.0);
        if curve > 0.0 {
            // Only the unfinished part of the curve is left to draw.
            self.segment(left, self.goal, curve * (1.0 - done));
        }
        self.total = total;
        self.left = left;
    }

    pub fn gate_on(&mut self) {
        if self.settings.delay * self.rate >= 1.0 {
            self.stage = Stage::Delay;
            self.total = self.settings.delay * self.rate;
            self.left = self.total;
        } else {
            self.begin_attack(true);
        }
    }

    pub fn gate_off(&mut self) {
        match self.stage {
            Stage::Idle | Stage::Release => {}
            _ => {
                self.stage = Stage::Release;
                self.segment(self.settings.release * self.rate, 0.0, FALL_CURVE);
            }
        }
    }

    /// Fades to silence in `seconds`, whatever the release fader says.
    pub fn choke(&mut self, seconds: f32) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
            self.segment(seconds * self.rate, 0.0, FALL_CURVE);
        }
    }

    pub fn reset(&mut self) {
        self.stage = Stage::Idle;
        self.level = 0.0;
    }

    /// A retrigger starts from wherever the level is, and takes proportionally less time.
    fn begin_attack(&mut self, shorten: bool) {
        self.stage = Stage::Attack;
        let distance = if shorten { 1.0 - self.level } else { 1.0 };
        self.segment(
            self.settings.attack * self.rate * distance,
            1.0,
            ATTACK_CURVE,
        );
    }

    fn segment(&mut self, samples: f32, goal: f32, curve: f32) {
        let samples = samples.round().max(1.0);
        let curve = curve.max(1.0e-3);
        self.total = samples;
        self.left = samples;
        self.goal = goal;
        self.asymptote = self.level + (goal - self.level) / (1.0 - (-curve).exp());
        self.mult = (-curve / samples).exp();
    }

    /// One sample at the host rate.
    #[inline(always)]
    pub fn tick(&mut self) -> f32 {
        match self.stage {
            Stage::Idle => {}
            Stage::Sustain => {
                // Follow the fader without zipper noise.
                self.level += (self.settings.sustain - self.level) * 0.004;
            }
            Stage::Delay | Stage::Hold => {
                self.left -= 1.0;
                if self.left <= 0.0 {
                    self.next_stage();
                }
            }
            Stage::Attack | Stage::Decay | Stage::Release => {
                self.level = self.asymptote + (self.level - self.asymptote) * self.mult;
                self.left -= 1.0;
                if self.left <= 0.0 {
                    self.level = self.goal;
                    self.next_stage();
                }
            }
        }
        self.level
    }

    #[cold]
    fn next_stage(&mut self) {
        match self.stage {
            Stage::Delay => self.begin_attack(true),
            Stage::Attack if self.settings.hold * self.rate >= 1.0 => {
                self.stage = Stage::Hold;
                self.total = self.settings.hold * self.rate;
                self.left = self.total;
            }
            Stage::Attack | Stage::Hold => {
                self.stage = Stage::Decay;
                self.segment(
                    self.settings.decay * self.rate,
                    self.settings.sustain,
                    FALL_CURVE,
                );
            }
            Stage::Decay if self.settings.looped => self.begin_attack(false),
            Stage::Decay => self.stage = Stage::Sustain,
            Stage::Release => {
                self.stage = Stage::Idle;
                self.level = 0.0;
            }
            Stage::Idle | Stage::Sustain => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_last_exactly_as_long_as_set() {
        let mut e = Envelope::new(48_000.0);
        e.configure(EnvSettings {
            delay: 0.01,
            attack: 0.1,
            hold: 0.02,
            decay: 0.2,
            sustain: 0.5,
            release: 0.3,
            looped: false,
        });
        let mut lengths = Vec::new();
        e.gate_on();
        for released in [false, true] {
            if released {
                e.gate_off();
            }
            let (mut stage, mut n) = (e.stage(), 0);
            while !matches!(e.stage(), Stage::Sustain | Stage::Idle) {
                e.tick();
                n += 1;
                if e.stage() != stage {
                    lengths.push(n);
                    (stage, n) = (e.stage(), 0);
                }
            }
        }
        assert_eq!(lengths, [480, 4_800, 960, 9_600, 14_400]);
        assert_eq!(e.level(), 0.0);
    }

    #[test]
    fn retrigger_never_jumps() {
        let mut e = Envelope::new(48_000.0);
        e.configure(EnvSettings {
            attack: 0.01,
            decay: 0.05,
            sustain: 0.4,
            release: 0.2,
            ..Default::default()
        });
        let mut last = 0.0;
        for n in 0..48_000 {
            match n % 5_000 {
                0 => e.gate_on(),
                3_100 => e.gate_off(),
                _ => {}
            }
            let x = e.tick();
            assert!((x - last).abs() < 0.01, "jump of {} at {n}", x - last);
            last = x;
        }
    }

    #[test]
    fn moving_a_fader_mid_stage_never_jumps() {
        let mut e = Envelope::new(48_000.0);
        let mut s = EnvSettings {
            attack: 0.2,
            decay: 0.3,
            sustain: 0.5,
            release: 0.3,
            ..Default::default()
        };
        e.configure(s);
        e.gate_on();
        let mut last = 0.0;
        for n in 0..60_000 {
            if n % 700 == 0 {
                s.attack = 0.1 + 0.1 * ((n / 700) % 3) as f32;
                s.decay = 0.1 + 0.2 * ((n / 700) % 2) as f32;
                s.sustain = 0.3 + 0.1 * ((n / 700) % 4) as f32;
                e.configure(s);
            }
            let x = e.tick();
            assert!((x - last).abs() < 0.01, "jump of {} at {n}", x - last);
            last = x;
        }
    }
}
