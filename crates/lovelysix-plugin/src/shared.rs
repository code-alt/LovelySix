//! Lock-free exchange between the audio thread, the interface and the standalone's MIDI ports.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};

const SLOTS: usize = 256;

/// A queue of short MIDI messages that any number of threads may write to and one reads.
///
/// Writing never waits. A reader that falls more than a queue length behind loses the oldest
/// messages, which with 256 slots drained every block does not happen in practice.
pub struct Inbox {
    /// Message in the low half, ticket number plus one in the high half.
    slots: [AtomicU64; SLOTS],
    head: AtomicU32,
    tail: AtomicU32,
}

impl Inbox {
    pub const fn new() -> Self {
        Self {
            slots: [const { AtomicU64::new(0) }; SLOTS],
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
        }
    }

    pub fn push(&self, message: [u8; 3]) {
        let ticket = self.head.fetch_add(1, AcqRel);
        let data = u32::from_le_bytes([message[0], message[1], message[2], 0]);
        let stamped = (ticket.wrapping_add(1) as u64) << 32 | data as u64;
        self.slots[ticket as usize % SLOTS].store(stamped, Release);
    }

    /// Takes the next message. Only one thread may read.
    pub fn pop(&self) -> Option<[u8; 3]> {
        let mut tail = self.tail.load(Relaxed);
        let behind = self.head.load(Acquire).wrapping_sub(tail);
        if behind == 0 {
            return None;
        }
        if behind as usize > SLOTS {
            tail = tail.wrapping_add(behind - SLOTS as u32);
        }
        let stamped = self.slots[tail as usize % SLOTS].load(Acquire);
        if (stamped >> 32) as u32 != tail.wrapping_add(1) {
            // Its writer has not finished yet; try again next time.
            self.tail.store(tail, Relaxed);
            return None;
        }
        self.tail.store(tail.wrapping_add(1), Relaxed);
        let [a, b, c, _] = (stamped as u32).to_le_bytes();
        Some([a, b, c])
    }

    /// Throws away whatever is waiting.
    pub fn clear(&self) {
        self.tail.store(self.head.load(Acquire), Relaxed);
    }
}

impl Default for Inbox {
    fn default() -> Self {
        Self::new()
    }
}

/// Messages from every MIDI port the standalone app has opened. Unused inside a plugin host.
pub static STANDALONE_MIDI: Inbox = Inbox::new();

/// An `f32` that threads can share.
#[derive(Default)]
pub struct Level(AtomicU32);

impl Level {
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Relaxed);
    }

    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }

    /// Raises the level; for peaks that the reader resets.
    pub fn raise(&self, v: f32) {
        if v > self.get() {
            self.set(v);
        }
    }

    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Relaxed))
    }
}

/// What the interface shows, and the notes it plays.
#[derive(Default)]
pub struct Shared {
    /// Notes from the on-screen and computer keyboards.
    pub inbox: Inbox,
    pub lfo1: Level,
    pub env1: Level,
    pub voices: AtomicU32,
    pub peak: [Level; 2],
    /// Tempo in use, from the host or the panel.
    pub tempo: Level,
    /// Set just before a preset is loaded: whatever still sounds belongs to the old one.
    pub new_patch: AtomicBool,
    /// MPE is in use, whether by the panel's button or because the host or controller asked.
    pub mpe: AtomicBool,
    /// The player has switched MPE off by hand, whatever the host asked.
    pub mpe_off: AtomicBool,
    keys: [AtomicU64; 2],
}

impl Shared {
    pub fn set_key(&self, note: u8, down: bool) {
        let bit = 1u64 << (note & 63);
        let word = &self.keys[(note >> 6) as usize & 1];
        if down {
            word.fetch_or(bit, Relaxed);
        } else {
            word.fetch_and(!bit, Relaxed);
        }
    }

    pub fn clear_keys(&self) {
        for word in &self.keys {
            word.store(0, Relaxed);
        }
    }

    /// Whether a key is held on any keyboard.
    pub fn key(&self, note: u8) -> bool {
        self.keys[(note >> 6) as usize & 1].load(Relaxed) >> (note & 63) & 1 == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_keeps_order() {
        let q = Inbox::new();
        assert_eq!(q.pop(), None);
        for round in 0..5u8 {
            for i in 0..200u8 {
                q.push([round, i, 1]);
            }
            for i in 0..200u8 {
                assert_eq!(q.pop(), Some([round, i, 1]));
            }
            assert_eq!(q.pop(), None);
        }
    }

    #[test]
    fn an_overrun_drops_the_oldest() {
        let q = Inbox::new();
        for i in 0..300u32 {
            q.push([(i >> 8) as u8, i as u8, 0]);
        }
        assert_eq!(q.pop(), Some([0, 44, 0]));
        assert_eq!(std::iter::from_fn(|| q.pop()).count(), 255);
    }

    #[test]
    fn several_writers_lose_nothing() {
        static Q: Inbox = Inbox::new();
        let writers: Vec<_> = (0..4u8)
            .map(|w| {
                std::thread::spawn(move || {
                    for i in 0..60u8 {
                        Q.push([w, i, 0]);
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let mut next = [0u8; 4];
        while let Some([w, i, _]) = Q.pop() {
            assert_eq!(i, next[w as usize]);
            next[w as usize] += 1;
        }
        assert_eq!(next, [60; 4]);
    }
}
