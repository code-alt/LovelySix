//! Decides which voices play which notes.
//!
//! Voices form *units*. In binaural mode a unit is the pair `(2n, 2n + 1)`, one voice per ear;
//! otherwise it is a single voice. The normal pool of twelve voices gives six binaural notes or
//! twelve mono ones, and the doubled pool gives twelve or twenty-four.

use crate::params::{UnisonShape, VoiceMode};

/// Voices in the normal pool.
pub const NORMAL_VOICES: usize = 12;
/// Voices in the doubled pool.
pub const VOICES: usize = 2 * NORMAL_VOICES;
const STACK: usize = 24;

/// Identifies a note. `voice_id` comes from hosts that number their notes; `-1` means unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteId {
    pub channel: u8,
    pub note: u8,
    pub voice_id: i32,
}

impl NoteId {
    pub fn new(channel: u8, note: u8) -> Self {
        Self {
            channel,
            note,
            voice_id: -1,
        }
    }

    /// Whether an incoming event addresses this note.
    #[inline]
    pub fn matches(&self, other: &NoteId) -> bool {
        if self.voice_id >= 0 && other.voice_id >= 0 {
            self.voice_id == other.voice_id
        } else {
            self.note == other.note && self.channel == other.channel
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Unit {
    pub id: NoteId,
    /// The key is down.
    pub gate: bool,
    /// The key is up but the sustain pedal holds the note.
    pub pedal: bool,
    /// Still making sound.
    pub sounding: bool,
    started: u32,
}

impl Unit {
    /// Order in which units were last started; higher is newer.
    pub fn started(&self) -> u32 {
        self.started
    }

    const EMPTY: Unit = Unit {
        id: NoteId {
            channel: 0,
            note: 0,
            voice_id: -1,
        },
        gate: false,
        pedal: false,
        sounding: false,
        started: 0,
    };
}

#[derive(Clone, Copy, Debug)]
pub struct Held {
    pub id: NoteId,
    pub velocity: f32,
}

pub struct Allocator {
    units: [Unit; VOICES],
    binaural: bool,
    double: bool,
    clock: u32,
    next: usize,
    held: [Held; STACK],
    held_len: usize,
}

impl Allocator {
    pub fn new(binaural: bool, double: bool) -> Self {
        Self {
            units: [Unit::EMPTY; VOICES],
            binaural,
            double,
            clock: 0,
            next: 0,
            held: [Held {
                id: NoteId {
                    channel: 0,
                    note: 0,
                    voice_id: -1,
                },
                velocity: 0.0,
            }; STACK],
            held_len: 0,
        }
    }

    pub fn reset(&mut self, binaural: bool, double: bool) {
        *self = Self::new(binaural, double);
    }

    pub fn is_binaural(&self) -> bool {
        self.binaural
    }

    /// Number of notes that can sound at once.
    pub fn unit_count(&self) -> usize {
        let pool = if self.double { VOICES } else { NORMAL_VOICES };
        self.units_in(pool)
    }

    /// Units a full unison stack uses. The doubled pool does not make it thicker, so a patch sounds
    /// the same with either.
    pub fn stack_size(&self) -> usize {
        self.units_in(NORMAL_VOICES)
    }

    fn units_in(&self, voices: usize) -> usize {
        if self.binaural {
            voices / 2
        } else {
            voices
        }
    }

    /// The voices belonging to a unit.
    #[inline]
    pub fn voices_of(&self, unit: usize) -> std::ops::Range<usize> {
        if self.binaural {
            unit * 2..unit * 2 + 2
        } else {
            unit..unit + 1
        }
    }

    /// The unit a voice belongs to.
    #[inline]
    pub fn unit_of(&self, voice: usize) -> usize {
        if self.binaural {
            voice / 2
        } else {
            voice
        }
    }

    pub fn unit(&self, unit: usize) -> &Unit {
        &self.units[unit]
    }

    pub fn unit_mut(&mut self, unit: usize) -> &mut Unit {
        &mut self.units[unit]
    }

    /// Chooses a unit for a new note: the same note again, then a silent unit, then the oldest
    /// released one, then the oldest of all.
    pub fn pick(&mut self, id: NoteId) -> usize {
        let count = self.unit_count();
        let repeat = (0..count).find(|&u| {
            let unit = &self.units[u];
            unit.sounding && (unit.gate || unit.pedal) && unit.id.matches(&id)
        });
        let choice = repeat
            .or_else(|| {
                (0..count)
                    .map(|i| (self.next + i) % count)
                    .find(|&u| !self.units[u].sounding)
            })
            .or_else(|| {
                (0..count)
                    .filter(|&u| !self.units[u].gate && !self.units[u].pedal)
                    .min_by_key(|&u| self.units[u].started)
            })
            .or_else(|| (0..count).min_by_key(|&u| self.units[u].started))
            .unwrap_or(0);
        self.next = (choice + 1) % count;
        self.claim(choice, id);
        choice
    }

    /// Marks a unit as playing `id`.
    pub fn claim(&mut self, unit: usize, id: NoteId) {
        self.clock = self.clock.wrapping_add(1);
        self.units[unit] = Unit {
            id,
            gate: true,
            pedal: false,
            sounding: true,
            started: self.clock,
        };
    }

    /// Keys currently down, oldest first.
    pub fn held(&self) -> &[Held] {
        &self.held[..self.held_len]
    }

    pub fn push_held(&mut self, id: NoteId, velocity: f32) {
        self.remove_held(&id);
        if self.held_len == STACK {
            self.held.copy_within(1.., 0);
            self.held_len -= 1;
        }
        self.held[self.held_len] = Held { id, velocity };
        self.held_len += 1;
    }

    pub fn remove_held(&mut self, id: &NoteId) {
        if let Some(i) = self.held().iter().position(|h| h.id.matches(id)) {
            self.held.copy_within(i + 1..self.held_len, i);
            self.held_len -= 1;
        }
    }

    /// Follows a slide from one note to another.
    pub fn rename_held(&mut self, from: &NoteId, to: NoteId) {
        for h in &mut self.held[..self.held_len] {
            if h.id.matches(from) {
                h.id = to;
            }
        }
    }

    pub fn clear_held(&mut self) {
        self.held_len = 0;
    }
}

/// How many units a unison note uses, and the interval of each in semitones.
pub fn unison_layout(shape: UnisonShape, units: usize) -> (usize, [f32; VOICES]) {
    let pattern: [f32; 6] = match shape {
        UnisonShape::Three | UnisonShape::Six => [0.0; 6],
        UnisonShape::Octave => [0.0, 12.0, 0.0, 12.0, 0.0, 12.0],
        UnisonShape::OctaveFifth => [0.0, 7.0, 12.0, 0.0, 7.0, 12.0],
        UnisonShape::MajorChord => [0.0, 4.0, 7.0, 12.0, 0.0, 7.0],
    };
    let count = if shape == UnisonShape::Three {
        units / 2
    } else {
        units
    };
    let mut out = [0.0; VOICES];
    for (i, x) in out.iter_mut().enumerate() {
        *x = pattern[i % 6];
    }
    (count, out)
}

pub fn is_mono(mode: VoiceMode) -> bool {
    matches!(
        mode,
        VoiceMode::Solo | VoiceMode::Legato | VoiceMode::Unison
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_pairs_or_twelve_singles() {
        let mut a = Allocator::new(true, false);
        let mut seen = Vec::new();
        for n in 0..6 {
            let u = a.pick(NoteId::new(0, 60 + n));
            seen.extend(a.voices_of(u));
        }
        seen.sort_unstable();
        assert_eq!(seen, (0..12).collect::<Vec<_>>());
        // The seventh note takes the oldest unit.
        assert_eq!(a.pick(NoteId::new(0, 80)), 0);

        let mut a = Allocator::new(false, false);
        let mut units: Vec<usize> = (0..12).map(|n| a.pick(NoteId::new(0, 40 + n))).collect();
        units.sort_unstable();
        assert_eq!(units, (0..12).collect::<Vec<_>>());
    }

    #[test]
    fn the_doubled_pool_plays_twice_as_many() {
        for (binaural, notes) in [(true, 12), (false, 24)] {
            let mut a = Allocator::new(binaural, true);
            let mut seen = Vec::new();
            for n in 0..notes {
                let u = a.pick(NoteId::new(0, 40 + n));
                seen.extend(a.voices_of(u));
            }
            seen.sort_unstable();
            assert_eq!(seen, (0..24).collect::<Vec<_>>());
            assert_eq!(a.pick(NoteId::new(0, 100)), 0);
            assert_eq!(a.stack_size(), Allocator::new(binaural, false).unit_count());
        }
    }

    #[test]
    fn released_units_are_stolen_first() {
        let mut a = Allocator::new(true, false);
        for n in 0..6 {
            a.pick(NoteId::new(0, 60 + n));
        }
        a.unit_mut(3).gate = false;
        assert_eq!(a.pick(NoteId::new(0, 90)), 3);
    }

    #[test]
    fn held_stack_keeps_order() {
        let mut a = Allocator::new(true, false);
        for n in [60, 64, 67] {
            a.push_held(NoteId::new(0, n), 1.0);
        }
        a.remove_held(&NoteId::new(0, 64));
        let notes: Vec<u8> = a.held().iter().map(|h| h.id.note).collect();
        assert_eq!(notes, [60, 67]);
    }
}
