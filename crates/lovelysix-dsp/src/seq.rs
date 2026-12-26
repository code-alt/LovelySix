//! Arpeggiator and 64-step sequencer.
//!
//! Time is measured in beats. The layer asks how many samples remain until something happens and
//! cuts its blocks there, so every step lands on the exact sample.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};

use crate::math::Rng;

pub const STEPS: usize = 64;
/// Notes per step.
pub const CHORD: usize = 6;
/// Channel number used for notes the sequencer plays, outside the MIDI range.
pub const SEQ_CHANNEL: u8 = 16;
pub const NO_STEP: u32 = u32::MAX;

const KEYS: usize = 16;
const NORMAL_VELOCITY: f32 = 0.64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SeqMode {
    #[default]
    Up,
    Down,
    UpDown,
    Random,
    Sequence,
}

/// Note lengths in beats, longest first. Shared by the sequencer, LFO 1 and the delay.
pub const DIVISIONS: [(&str, f64); 18] = [
    ("4/1", 16.0),
    ("2/1", 8.0),
    ("1/1", 4.0),
    ("1/2.", 3.0),
    ("1/2", 2.0),
    ("1/2T", 4.0 / 3.0),
    ("1/4.", 1.5),
    ("1/4", 1.0),
    ("1/4T", 2.0 / 3.0),
    ("1/8.", 0.75),
    ("1/8", 0.5),
    ("1/8T", 1.0 / 3.0),
    ("1/16.", 0.375),
    ("1/16", 0.25),
    ("1/16T", 1.0 / 6.0),
    ("1/32", 0.125),
    ("1/32T", 1.0 / 12.0),
    ("1/64", 0.0625),
];

/// Picks a division from a fader, longest at 0.
pub fn division_at(position: f32) -> usize {
    ((position.clamp(0.0, 1.0) * DIVISIONS.len() as f32) as usize).min(DIVISIONS.len() - 1)
}

#[derive(Clone, Copy, Debug)]
pub struct SeqParams {
    pub on: bool,
    pub mode: SeqMode,
    /// Octaves covered by the arpeggiator, `1..=4`.
    pub range: u32,
    pub hold: bool,
    /// Beats per minute when running from the internal clock.
    pub tempo: f32,
    /// Follow the host's tempo and song position.
    pub external: bool,
    /// Index into [`DIVISIONS`].
    pub division: usize,
    /// 0 is straight, 4 is a full triplet shuffle.
    pub swing: u32,
    /// Note length as a fraction of a step.
    pub gate: f32,
}

impl Default for SeqParams {
    fn default() -> Self {
        Self {
            on: false,
            mode: SeqMode::Up,
            range: 1,
            hold: false,
            tempo: 120.0,
            external: true,
            division: 13,
            swing: 0,
            gate: 0.5,
        }
    }
}

const SWING: [f64; 5] = [0.0, 0.10, 0.18, 0.26, 1.0 / 3.0];

/// One sequencer step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Step {
    pub notes: [u8; CHORD],
    pub count: usize,
    /// Hold into the next step; different notes slide.
    pub tie: bool,
    pub accent: bool,
    pub rest: bool,
}

impl Step {
    pub fn note(note: u8) -> Self {
        Self {
            notes: [note, 0, 0, 0, 0, 0],
            count: 1,
            ..Self::default()
        }
    }

    fn pack(&self) -> u64 {
        let mut bits = 0u64;
        for (i, n) in self.notes.iter().enumerate() {
            bits |= ((*n & 127) as u64) << (7 * i);
        }
        bits | (self.count.min(CHORD) as u64) << 42
            | (self.tie as u64) << 45
            | (self.accent as u64) << 46
            | (self.rest as u64) << 47
    }

    fn unpack(bits: u64) -> Self {
        let mut notes = [0; CHORD];
        for (i, n) in notes.iter_mut().enumerate() {
            *n = (bits >> (7 * i)) as u8 & 127;
        }
        Self {
            notes,
            count: ((bits >> 42) as usize & 7).min(CHORD),
            tie: bits >> 45 & 1 == 1,
            accent: bits >> 46 & 1 == 1,
            rest: bits >> 47 & 1 == 1,
        }
    }
}

/// The recorded sequence. Each step fits in one atomic word, so the audio thread and the editor
/// can both read and write it without locks.
pub struct Pattern {
    steps: [AtomicU64; STEPS],
    length: AtomicU32,
    recording: AtomicBool,
    cursor: AtomicU32,
    playing: AtomicU32,
}

impl Default for Pattern {
    fn default() -> Self {
        Self {
            steps: std::array::from_fn(|_| AtomicU64::new(0)),
            length: AtomicU32::new(16),
            recording: AtomicBool::new(false),
            cursor: AtomicU32::new(0),
            playing: AtomicU32::new(NO_STEP),
        }
    }
}

impl Pattern {
    pub fn step(&self, i: usize) -> Step {
        Step::unpack(self.steps[i % STEPS].load(Relaxed))
    }

    pub fn set_step(&self, i: usize, step: Step) {
        self.steps[i % STEPS].store(step.pack(), Relaxed);
    }

    pub fn length(&self) -> usize {
        self.length.load(Relaxed).clamp(1, STEPS as u32) as usize
    }

    pub fn set_length(&self, n: usize) {
        self.length.store(n.clamp(1, STEPS) as u32, Relaxed);
    }

    pub fn clear(&self) {
        for s in &self.steps {
            s.store(0, Relaxed);
        }
        self.set_length(16);
        self.set_cursor(0);
    }

    pub fn is_recording(&self) -> bool {
        self.recording.load(Relaxed)
    }

    pub fn set_recording(&self, on: bool) {
        self.recording.store(on, Relaxed);
    }

    /// Step that the next recorded chord goes to.
    pub fn cursor(&self) -> usize {
        self.cursor.load(Relaxed) as usize % STEPS
    }

    pub fn set_cursor(&self, i: usize) {
        self.cursor.store((i % STEPS) as u32, Relaxed);
    }

    /// Step sounding now, if the sequencer is running.
    pub fn playing(&self) -> Option<usize> {
        let i = self.playing.load(Relaxed);
        (i != NO_STEP).then_some(i as usize)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SeqEvent {
    On {
        note: u8,
        velocity: f32,
    },
    Off {
        note: u8,
    },
    /// Move a sounding note to another pitch without restarting it.
    Slide {
        from: u8,
        to: u8,
    },
}

/// Fixed-size event list, so firing a step never allocates.
#[derive(Clone, Copy, Debug)]
pub struct Events {
    list: [SeqEvent; 4 * CHORD],
    len: usize,
}

impl Events {
    fn new() -> Self {
        Self {
            list: [SeqEvent::Off { note: 0 }; 4 * CHORD],
            len: 0,
        }
    }

    fn push(&mut self, e: SeqEvent) {
        if self.len < self.list.len() {
            self.list[self.len] = e;
            self.len += 1;
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = SeqEvent> + '_ {
        self.list[..self.len].iter().copied()
    }
}

#[derive(Clone, Copy, Debug)]
struct Key {
    note: u8,
    velocity: f32,
    down: bool,
}

/// Host transport at the start of a block.
#[derive(Clone, Copy, Debug, Default)]
pub struct Transport {
    pub tempo: Option<f64>,
    pub playing: bool,
    pub beats: Option<f64>,
}

pub struct SeqArp {
    keys: [Key; KEYS],
    key_count: usize,
    running: bool,
    /// Position in beats, and how far one sample moves it.
    now: f64,
    per_sample: f64,
    /// Whether `now` comes from the host's song position.
    locked: bool,
    grid: i64,
    /// Steps fired since the start.
    count: u64,
    sounding: [u8; CHORD],
    sounding_count: usize,
    off_at: f64,
    tied: bool,
    transpose: i32,
    params: SeqParams,
    rng: Rng,
    recorded: Step,
    record_down: u32,
}

impl SeqArp {
    pub fn new(seed: u32) -> Self {
        Self {
            keys: [Key {
                note: 0,
                velocity: 0.0,
                down: false,
            }; KEYS],
            key_count: 0,
            running: false,
            now: 0.0,
            per_sample: 0.0,
            locked: false,
            grid: 0,
            count: 0,
            sounding: [0; CHORD],
            sounding_count: 0,
            off_at: f64::MAX,
            tied: false,
            transpose: 0,
            params: SeqParams::default(),
            rng: Rng::new(seed),
            recorded: Step::default(),
            record_down: 0,
        }
    }

    pub fn is_on(&self) -> bool {
        self.params.on
    }

    /// Forgets every key. Notes still sounding are released on the next step check.
    pub fn reset(&mut self, pattern: &Pattern) {
        self.key_count = 0;
        self.record_down = 0;
        if self.is_running() {
            self.stop(pattern);
        }
    }

    pub fn is_running(&self) -> bool {
        self.running || self.sounding_count > 0
    }

    fn step_beats(&self) -> f64 {
        DIVISIONS[self.params.division.min(DIVISIONS.len() - 1)].1
    }

    fn start_of(&self, grid: i64) -> f64 {
        let length = self.step_beats();
        let late = if grid.rem_euclid(2) == 1 {
            SWING[self.params.swing.min(4) as usize]
        } else {
            0.0
        };
        (grid as f64 + late) * length
    }

    fn start(&mut self) {
        self.running = true;
        self.count = 0;
        if self.locked {
            // A key a touch behind the beat still catches it.
            self.grid = (self.now / self.step_beats() - 0.12).ceil() as i64;
        } else {
            self.now = 0.0;
            self.grid = 0;
        }
    }

    fn stop(&mut self, pattern: &Pattern) {
        self.running = false;
        self.tied = false;
        self.off_at = f64::MIN;
        pattern.playing.store(NO_STEP, Relaxed);
    }

    /// Applies new settings; call once per block before [`SeqArp::sync`].
    pub fn configure(&mut self, new: &SeqParams, pattern: &Pattern) {
        let old = std::mem::replace(&mut self.params, *new);
        if old.division != new.division && self.running {
            self.grid = (self.now / self.step_beats()).floor() as i64 + 1;
        }
        let any_down = self.keys[..self.key_count].iter().any(|k| k.down);
        if !new.on || (old.mode == SeqMode::Sequence) != (new.mode == SeqMode::Sequence) {
            if !new.on && old.on {
                self.key_count = 0;
            }
            if self.running && (!new.on || self.key_count == 0) {
                self.stop(pattern);
            }
        }
        if old.hold && !new.hold {
            self.drop_released();
            if self.running && !any_down {
                self.stop(pattern);
            }
        }
        // HOLD alone runs the sequence, untransposed until a key says otherwise.
        if new.on && new.hold && new.mode == SeqMode::Sequence && !self.running {
            self.start();
        }
        if self.running && self.key_count == 0 && new.mode != SeqMode::Sequence {
            self.stop(pattern);
        }
    }

    /// Aligns the clock with the host. `rate` is the sample rate. Returns the tempo in use.
    pub fn sync(&mut self, host: &Transport, rate: f32) -> f64 {
        let follow = self.params.external;
        let tempo = match host.tempo {
            Some(t) if follow && t > 1.0 => t,
            _ => self.params.tempo.clamp(20.0, 400.0) as f64,
        };
        self.per_sample = tempo / 60.0 / rate as f64;
        match host.beats {
            Some(beats) if follow && host.playing => {
                let jumped = !self.locked || (beats - self.now).abs() > 0.02;
                self.now = beats;
                self.locked = true;
                if jumped && self.running {
                    self.grid = (beats / self.step_beats() - 1.0e-6).ceil() as i64;
                    self.off_at = self.off_at.min(beats);
                }
            }
            _ => self.locked = false,
        }
        tempo
    }

    pub fn key_on(&mut self, note: u8, velocity: f32) {
        if self.params.hold && !self.keys[..self.key_count].iter().any(|k| k.down) {
            self.key_count = 0;
        }
        self.transpose = note as i32 - 60;
        match self.keys[..self.key_count]
            .iter_mut()
            .find(|k| k.note == note)
        {
            Some(k) => {
                k.down = true;
                k.velocity = velocity;
            }
            None if self.key_count < KEYS => {
                self.keys[self.key_count] = Key {
                    note,
                    velocity,
                    down: true,
                };
                self.key_count += 1;
            }
            None => {}
        }
        if !self.running {
            self.start();
        }
    }

    pub fn key_off(&mut self, note: u8, pattern: &Pattern) {
        for k in &mut self.keys[..self.key_count] {
            if k.note == note {
                k.down = false;
            }
        }
        if !self.params.hold {
            self.drop_released();
            if self.key_count == 0 && self.running {
                self.stop(pattern);
            }
        }
    }

    fn drop_released(&mut self) {
        let mut kept = 0;
        for i in 0..self.key_count {
            if self.keys[i].down {
                self.keys[kept] = self.keys[i];
                kept += 1;
            }
        }
        self.key_count = kept;
    }

    /// Collects a chord while recording; it is written when the last key comes up.
    pub fn record_on(&mut self, note: u8) {
        if self.record_down == 0 {
            self.recorded = Step::default();
        }
        self.record_down += 1;
        let r = &mut self.recorded;
        if r.count < CHORD && !r.notes[..r.count].contains(&note) {
            r.notes[r.count] = note;
            r.count += 1;
        }
    }

    pub fn record_off(&mut self, pattern: &Pattern) {
        if self.record_down == 0 {
            return;
        }
        self.record_down -= 1;
        if self.record_down == 0 && self.recorded.count > 0 {
            let at = pattern.cursor();
            let old = pattern.step(at);
            pattern.set_step(
                at,
                Step {
                    tie: old.tie,
                    accent: old.accent,
                    ..self.recorded
                },
            );
            if at >= pattern.length() {
                pattern.set_length(at + 1);
            }
            pattern.set_cursor(at + 1);
        }
    }

    pub fn abandon_recording(&mut self) {
        self.record_down = 0;
    }

    /// Samples until the next event, at least 1. Rounds the same way [`SeqArp::fire`] does.
    pub fn until_next(&self) -> usize {
        let mut next = f64::MAX;
        if self.running {
            next = self.start_of(self.grid);
        }
        if self.sounding_count > 0 {
            next = next.min(self.off_at);
        }
        if next == f64::MAX || self.per_sample <= 0.0 {
            return usize::MAX;
        }
        ((next - self.now) / self.per_sample - 0.5).ceil().max(1.0) as usize
    }

    pub fn advance(&mut self, samples: usize) {
        self.now += self.per_sample * samples as f64;
    }

    /// Everything due at the current sample.
    pub fn fire(&mut self, pattern: &Pattern) -> Events {
        let mut events = Events::new();
        let slack = self.per_sample * 0.5;
        if self.sounding_count > 0 && self.now + slack >= self.off_at {
            self.release(&mut events);
        }
        if self.running && self.now + slack >= self.start_of(self.grid) {
            if self.params.mode == SeqMode::Sequence {
                self.play_sequence(pattern, &mut events);
            } else {
                self.play_arpeggio(&mut events);
            }
            self.grid += 1;
            self.count += 1;
        }
        events
    }

    fn release(&mut self, events: &mut Events) {
        for n in &self.sounding[..self.sounding_count] {
            events.push(SeqEvent::Off { note: *n });
        }
        self.sounding_count = 0;
        self.tied = false;
        self.off_at = f64::MAX;
    }

    fn play_arpeggio(&mut self, events: &mut Events) {
        if self.key_count == 0 {
            return;
        }
        let mut keys = self.keys;
        let keys = &mut keys[..self.key_count];
        keys.sort_unstable_by_key(|k| k.note);
        let n = keys.len() as u64 * self.params.range.clamp(1, 4) as u64;
        let i = match self.params.mode {
            SeqMode::Down => n - 1 - self.count % n,
            SeqMode::UpDown => {
                let period = (2 * n).saturating_sub(2).max(1);
                let i = self.count % period;
                if i < n {
                    i
                } else {
                    period - i
                }
            }
            SeqMode::Random => self.rng.next_u32() as u64 % n,
            SeqMode::Up | SeqMode::Sequence => self.count % n,
        };
        let key = keys[(i % keys.len() as u64) as usize];
        let note = (key.note as u64 + 12 * (i / keys.len() as u64)).min(127) as u8;
        self.release(events);
        events.push(SeqEvent::On {
            note,
            velocity: key.velocity,
        });
        self.sounding[0] = note;
        self.sounding_count = 1;
        self.off_at =
            self.start_of(self.grid) + self.params.gate.clamp(0.02, 1.0) as f64 * self.step_beats();
    }

    fn play_sequence(&mut self, pattern: &Pattern, events: &mut Events) {
        let length = pattern.length() as i64;
        // Under a running host the pattern stays glued to the song position.
        let index = if self.locked {
            self.grid.rem_euclid(length)
        } else {
            (self.count % length as u64) as i64
        };
        let step = pattern.step(index as usize);
        pattern.playing.store(index as u32, Relaxed);
        if step.rest || step.count == 0 {
            self.release(events);
            return;
        }

        let velocity = if step.accent { 1.0 } else { NORMAL_VELOCITY };
        let mut notes = [0u8; CHORD];
        for i in 0..step.count {
            notes[i] = (step.notes[i] as i32 + self.transpose).clamp(0, 127) as u8;
        }
        let carried = if self.tied { self.sounding_count } else { 0 };
        if carried == 0 {
            self.release(events);
        }
        for i in 0..carried.max(step.count) {
            match (i < carried, i < step.count) {
                (true, true) if self.sounding[i] != notes[i] => {
                    events.push(SeqEvent::Slide {
                        from: self.sounding[i],
                        to: notes[i],
                    });
                }
                (true, false) => events.push(SeqEvent::Off {
                    note: self.sounding[i],
                }),
                (false, true) => events.push(SeqEvent::On {
                    note: notes[i],
                    velocity,
                }),
                _ => {}
            }
        }
        self.sounding = notes;
        self.sounding_count = step.count;
        self.tied = step.tie;
        self.off_at = if step.tie {
            f64::MAX
        } else {
            self.start_of(self.grid) + self.params.gate.clamp(0.02, 1.0) as f64 * self.step_beats()
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs for `beats` at 120 BPM and lists `(sample, event)`.
    fn run(s: &mut SeqArp, pattern: &Pattern, beats: f64) -> Vec<(usize, SeqEvent)> {
        s.sync(&Transport::default(), 48_000.0);
        let total = (beats * 24_000.0) as usize;
        let (mut at, mut log) = (0, Vec::new());
        while at < total {
            log.extend(s.fire(pattern).iter().map(|e| (at, e)));
            let n = s.until_next().min(total - at);
            s.advance(n);
            at += n;
        }
        log
    }

    fn ons(log: &[(usize, SeqEvent)]) -> Vec<(usize, u8)> {
        log.iter()
            .filter_map(|(t, e)| {
                if let SeqEvent::On { note, .. } = e {
                    Some((*t, *note))
                } else {
                    None
                }
            })
            .collect()
    }

    fn arp(mode: SeqMode, range: u32) -> SeqArp {
        let mut s = SeqArp::new(1);
        s.configure(
            &SeqParams {
                on: true,
                mode,
                range,
                ..Default::default()
            },
            &Pattern::default(),
        );
        for n in [64, 60, 67] {
            s.key_on(n, 0.9);
        }
        s
    }

    #[test]
    fn step_survives_packing() {
        let s = Step {
            notes: [1, 127, 60, 0, 99, 3],
            count: 6,
            tie: true,
            accent: false,
            rest: true,
        };
        assert_eq!(Step::unpack(s.pack()), s);
    }

    #[test]
    fn arpeggio_orders() {
        let p = Pattern::default();
        let notes = |m, r| -> Vec<u8> {
            ons(&run(&mut arp(m, r), &p, 2.0))
                .iter()
                .map(|x| x.1)
                .collect()
        };
        assert_eq!(notes(SeqMode::Up, 1), [60, 64, 67, 60, 64, 67, 60, 64]);
        assert_eq!(notes(SeqMode::Down, 1)[..4], [67, 64, 60, 67]);
        assert_eq!(notes(SeqMode::UpDown, 1)[..6], [60, 64, 67, 64, 60, 64]);
        assert_eq!(notes(SeqMode::Up, 2)[..6], [60, 64, 67, 72, 76, 79]);
    }

    #[test]
    fn steps_land_on_exact_samples_with_swing() {
        let p = Pattern::default();
        let mut s = arp(SeqMode::Up, 1);
        s.configure(
            &SeqParams {
                on: true,
                swing: 4,
                ..Default::default()
            },
            &p,
        );
        let times: Vec<usize> = ons(&run(&mut s, &p, 1.0)).iter().map(|x| x.0).collect();
        // Sixteenths are 6000 samples at 120 BPM; off-beats are a third of a step late.
        assert_eq!(times, [0, 8_000, 12_000, 20_000]);
    }

    #[test]
    fn ties_slide_and_rests_are_silent() {
        let p = Pattern::default();
        p.set_length(4);
        p.set_step(
            0,
            Step {
                tie: true,
                ..Step::note(60)
            },
        );
        p.set_step(1, Step::note(67));
        p.set_step(
            2,
            Step {
                rest: true,
                ..Step::note(70)
            },
        );
        p.set_step(
            3,
            Step {
                accent: true,
                ..Step::note(72)
            },
        );
        let mut s = SeqArp::new(1);
        s.configure(
            &SeqParams {
                on: true,
                mode: SeqMode::Sequence,
                ..Default::default()
            },
            &p,
        );
        s.key_on(62, 1.0);
        let log = run(&mut s, &p, 0.99);
        assert_eq!(
            log,
            [
                (
                    0,
                    SeqEvent::On {
                        note: 62,
                        velocity: NORMAL_VELOCITY
                    }
                ),
                (6_000, SeqEvent::Slide { from: 62, to: 69 }),
                (9_000, SeqEvent::Off { note: 69 }),
                (
                    18_000,
                    SeqEvent::On {
                        note: 74,
                        velocity: 1.0
                    }
                ),
                (21_000, SeqEvent::Off { note: 74 }),
            ]
        );
    }

    #[test]
    fn hold_latches_and_a_new_chord_replaces_it() {
        let p = Pattern::default();
        let mut s = SeqArp::new(1);
        s.configure(
            &SeqParams {
                on: true,
                hold: true,
                ..Default::default()
            },
            &p,
        );
        s.key_on(60, 1.0);
        s.key_off(60, &p);
        assert_eq!(ons(&run(&mut s, &p, 1.0)).len(), 4);
        s.key_on(72, 1.0);
        s.key_off(72, &p);
        assert!(ons(&run(&mut s, &p, 1.0)).iter().all(|x| x.1 == 72));
        s.configure(
            &SeqParams {
                on: true,
                ..Default::default()
            },
            &p,
        );
        assert!(ons(&run(&mut s, &p, 1.0)).is_empty());
    }

    #[test]
    fn follows_the_host_position() {
        let p = Pattern::default();
        let mut s = SeqArp::new(1);
        s.configure(
            &SeqParams {
                on: true,
                ..Default::default()
            },
            &p,
        );
        let host = |b| Transport {
            tempo: Some(120.0),
            playing: true,
            beats: Some(b),
        };
        s.sync(&host(3.1), 48_000.0);
        s.key_on(60, 1.0);
        // The next sixteenth after beat 3.1 is at 3.25.
        assert_eq!(s.until_next(), 3_600);
    }

    #[test]
    fn records_chords_step_by_step() {
        let p = Pattern::default();
        let mut s = SeqArp::new(1);
        for chord in [&[60u8, 64][..], &[65]] {
            for n in chord {
                s.record_on(*n);
            }
            for _ in chord {
                s.record_off(&p);
            }
        }
        assert_eq!((p.step(0).count, p.step(0).notes[1]), (2, 64));
        assert_eq!(
            (p.step(1).count, p.step(1).notes[0], p.cursor()),
            (1, 65, 2)
        );
    }
}
