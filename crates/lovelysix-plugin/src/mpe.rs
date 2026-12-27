//! Finds out whether the notes arrive as MPE, and on which channels.
//!
//! Hosts and controllers announce MPE with registered parameter 6, the MPE configuration message.
//! Ableton Live sends it when "Enable MPE Mode" is chosen for the plugin. Those that send nothing are
//! recognised by the way they play: MPE gives every note the next channel, an ordinary keyboard
//! never does.

use lovelysix_dsp::layer::{MPE_BEND_RANGE, MPE_MEMBERS};

const CHANNELS: usize = 16;
const NOTHING: u8 = 127;
/// Notes on this many channels, not counting the first, can only be MPE.
const ROTATION: u32 = 3;

/// The parts of a registered parameter that have arrived on one channel.
#[derive(Clone, Copy)]
struct Registered {
    msb: u8,
    lsb: u8,
    /// The sender deselected the parameter after setting it.
    closed: bool,
    data: Option<u8>,
}

/// VST3 hosts send the parts of one message in any order, all at the same time. So the parts are only
/// collected here, and `settle` makes sense of them once time moves on.
pub struct Zones {
    registered: [Registered; CHANNELS],
    waiting: bool,
    /// Note channels in the zones below and above, once somebody has said so.
    announced: Option<[u8; 2]>,
    /// Channels that notes have arrived on.
    seen: u16,
    ignore: bool,
    range: f32,
}

impl Default for Zones {
    fn default() -> Self {
        let empty = Registered {
            msb: NOTHING,
            lsb: NOTHING,
            closed: false,
            data: None,
        };
        Self {
            registered: [empty; CHANNELS],
            waiting: false,
            announced: None,
            seen: 0,
            ignore: false,
            range: MPE_BEND_RANGE,
        }
    }
}

impl Zones {
    /// Takes data entry (6) and the four parameter selectors (98 to 101).
    pub fn controller(&mut self, channel: u8, cc: u8, value: u8) {
        let Some(r) = self.registered.get_mut(channel as usize) else {
            return;
        };
        match (cc, value) {
            (100 | 101, NOTHING) => r.closed = true,
            (100, v) => (r.lsb, r.closed) = (v, false),
            (101, v) => (r.msb, r.closed) = (v, false),
            (6, v) => r.data = Some(v),
            // An unregistered parameter was selected instead.
            _ => (r.msb, r.lsb) = (NOTHING, NOTHING),
        }
        self.waiting = true;
    }

    /// Acts on what has been collected. Returns whether anything changed.
    pub fn settle(&mut self) -> bool {
        if !std::mem::take(&mut self.waiting) {
            return false;
        }
        let mut changed = false;
        for channel in 0..CHANNELS {
            let r = &mut self.registered[channel];
            let (number, data) = ((r.msb, r.lsb), r.data.take());
            if std::mem::take(&mut r.closed) {
                (r.msb, r.lsb) = (NOTHING, NOTHING);
            }
            match (number, data) {
                ((0, 6), Some(size)) if channel == 0 || channel == 15 => {
                    self.announce(channel == 15, size.min(15));
                    changed = true;
                }
                // Bend range. On the first channel it is about the bender, which has a fader.
                ((0, 0), Some(semitones)) if channel != 0 => {
                    self.range = semitones as f32;
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    fn announce(&mut self, upper: bool, size: u8) {
        let mut sizes = self.announced.unwrap_or_default();
        sizes[upper as usize] = size;
        if size > 0 {
            // The zone set last takes its channels away from the other.
            let other = &mut sizes[!upper as usize];
            *other = (*other).min(14 - size.min(14));
            self.range = MPE_BEND_RANGE;
        }
        self.announced = Some(sizes);
        self.seen = 0;
        self.ignore = false;
    }

    /// Notes which channel a key press used. Returns whether that gave MPE away.
    pub fn note_on(&mut self, channel: u8) -> bool {
        if self.announced.is_some() || self.ignore || !(1..16).contains(&channel) {
            return false;
        }
        let before = self.seen.count_ones();
        self.seen |= 1 << channel;
        before < ROTATION && self.seen.count_ones() == ROTATION
    }

    /// The player does not want MPE. Holds until it is announced again.
    pub fn dismiss(&mut self) {
        self.announced = None;
        self.seen = 0;
        self.ignore = true;
    }

    /// Channels that carry one note each, as a mask. `wanted` is the panel's button.
    pub fn members(&self, wanted: bool) -> u16 {
        let [lower, upper] = self.announced.unwrap_or_default();
        let below = ((1u32 << (lower + 1)) - 2) as u16;
        let above = if upper > 0 {
            (0x7FFFu32 & !((1u32 << (15 - upper)) - 1)) as u16
        } else {
            0
        };
        match below | above {
            0 if wanted || self.seen.count_ones() >= ROTATION => MPE_MEMBERS,
            members => members,
        }
    }

    /// How far a full bend of one note goes, in semitones.
    pub fn bend_range(&self) -> f32 {
        self.range
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(z: &mut Zones, channel: u8, parts: &[(u8, u8)]) {
        for (cc, value) in parts {
            z.controller(channel, *cc, *value);
        }
        z.settle();
    }

    #[test]
    fn a_host_announces_its_zones_in_any_order() {
        let parts = [(100, 6), (101, 0), (6, 15)];
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0], [2, 0, 1]] {
            let mut z = Zones::default();
            assert_eq!(z.members(false), 0);
            send(&mut z, 0, &order.map(|i| parts[i]));
            assert_eq!(z.members(false), 0xFFFE);
        }
        let mut z = Zones::default();
        send(&mut z, 15, &[(100, 6), (101, 0), (6, 8)]);
        assert_eq!(z.members(false), 0b0111_1111_1000_0000);
        // Closing the message at once does not lose it.
        send(
            &mut z,
            0,
            &[(100, 6), (100, 127), (101, 0), (101, 127), (6, 5)],
        );
        assert_eq!(z.members(false), 0b0111_1111_1011_1110);
        // Data without a selected parameter means nothing.
        send(&mut z, 0, &[(6, 9)]);
        assert_eq!(z.members(false), 0b0111_1111_1011_1110);
        for channel in [0, 15] {
            send(&mut z, channel, &[(100, 6), (101, 0), (6, 0)]);
        }
        assert_eq!((z.members(false), z.members(true)), (0, 0xFFFE));
    }

    #[test]
    fn a_controller_may_choose_its_bend_range() {
        let mut z = Zones::default();
        send(&mut z, 0, &[(101, 0), (100, 6), (6, 15)]);
        assert_eq!(z.bend_range(), 48.0);
        send(&mut z, 0, &[(101, 0), (100, 0), (6, 2)]);
        assert_eq!(z.bend_range(), 48.0);
        send(&mut z, 1, &[(101, 0), (100, 0), (6, 24)]);
        assert_eq!(z.bend_range(), 24.0);
    }

    #[test]
    fn mpe_is_recognised_by_its_channels() {
        let mut z = Zones::default();
        for _ in 0..9 {
            assert!(!z.note_on(0) && !z.note_on(4));
        }
        assert_eq!(z.members(false), 0);
        assert!(!z.note_on(5) && z.note_on(6) && !z.note_on(7));
        assert_eq!(z.members(false), 0xFFFE);
        z.dismiss();
        for channel in 0..16 {
            assert!(!z.note_on(channel));
        }
        assert_eq!(z.members(false), 0);
        send(&mut z, 0, &[(101, 0), (100, 6), (6, 15)]);
        assert_eq!(z.members(false), 0xFFFE);
    }
}
