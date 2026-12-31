//! Turns patch files of the Super 6 (`.s6`) into LovelySix presets.
//!
//! The format is not published. What is read here was worked out by comparing files with panel
//! readings that owners have posted, so expect a close relative of the original sound rather than
//! a copy: the filter, the effects and the reach of some controls differ. No patch data is part of
//! this program.
//!
//! A file holds six nearly identical copies of the patch, one per voice pair, which differ only in
//! calibration. The first one is used. After them come the effects and copies of the waves in use.
//! Newer firmware writes the same and adds something at the end, which is not needed here.

use std::collections::BTreeMap;
use std::path::Path;

use lovelysix_dsp::seq::DIVISIONS;
use serde_json::Value;

use crate::preset::{Preset, Route, WaveRef};
use crate::waves::{fingerprint, numbered, pack, unsigned, words, Library};

/// Bytes up to the end of the waves. The file may go on after them.
const SIZE: usize = 36_224;
/// Bytes in one copy of the patch.
const COPY: usize = 3_200;
const PATCH: usize = 0x60;
const BINAURAL: usize = 0x4B60;
const UNISON: usize = 0x4B61;
const CHORUS: usize = 0x4B62;
const DELAY: usize = 0x4B80;
const TEMPO: usize = 0x4B96;
const DDS1_WAVE: usize = 0x4D80;
const LFO1_WAVE: usize = 0x6D80;
/// Pitch and cutoff steps per octave.
const OCTAVE: f64 = 2_048.0;
/// How far LFO 1 and DDS 2 swing, compared with the envelopes and the bender. Patches with cross
/// modulation show it: it raises the pitch of DDS 1, and their authors tuned DDS 2 up to match. A
/// quarter fits what they did, and turns wild vibratos into ordinary ones.
const SWING: f64 = 0.25;
/// TUNE of DDS 2 in unison, where the plain patches of every author gather, and its reach.
const IN_TUNE: f64 = 16_082.0;
const TUNE_SEMITONES: f64 = 10.08;

/// Synced LFO 1 cycles in beats, longest at the bottom of the fader.
const CYCLES: [f64; 16] = [
    32.0, 16.0, 8.0, 4.0, 2.0, 1.5, 1.333, 1.0, 0.75, 0.667, 0.5, 0.375, 0.333, 0.25, 0.1875, 0.167,
];

#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// The patch plays a wave the library does not have, in this slot of the hardware.
    NeedsWave(u8),
    NotAPatch,
    /// A patch, but its settings are not where they are expected.
    UnknownLayout,
}

struct File<'a>(&'a [u8]);

impl File<'_> {
    /// The patch has a header with the size of everything up to the waves, and that of a copy.
    fn open(bytes: &[u8]) -> Result<File<'_>, Refusal> {
        let head = bytes.get(PATCH..PATCH + 0x30).ok_or(Refusal::NotAPatch)?;
        if !head.starts_with(b"SUPER6 PATCH") {
            return Err(Refusal::NotAPatch);
        }
        let size = |at: usize| {
            let low = u16::from_le_bytes([head[at], head[at + 1]]) as usize;
            low | (u16::from_le_bytes([head[at + 2], head[at + 3]]) as usize) << 16
        };
        if bytes.len() < SIZE || size(0x28) != SIZE || size(0x2C) != COPY {
            return Err(Refusal::UnknownLayout);
        }
        Ok(File(bytes))
    }

    fn word(&self, at: usize) -> f64 {
        i16::from_le_bytes([self.0[at], self.0[at + 1]]) as f64
    }

    /// A fader or matrix amount as `-1..=1`.
    fn part(&self, at: usize) -> f64 {
        self.word(PATCH + at) / 32_767.0
    }

    fn octaves(&self, at: usize) -> f64 {
        self.word(PATCH + at) / OCTAVE
    }

    /// The reach of LFO 1 or DDS 2 in octaves.
    fn swing(&self, at: usize) -> f64 {
        self.octaves(at) * SWING
    }

    fn switch(&self, at: usize) -> u8 {
        self.0[PATCH + at]
    }

    fn on(&self, at: usize) -> bool {
        self.switch(at) == 1
    }

    fn tempo(&self) -> f64 {
        let tempo = self.word(TEMPO) / 64.0;
        if tempo < 1.0 {
            120.0
        } else {
            tempo
        }
    }

    fn wave(&self, at: usize) -> Vec<i16> {
        words(&self.0[at..at + 8_192]).collect()
    }
}

/// Collects the converted settings.
#[derive(Default)]
struct Sheet {
    params: BTreeMap<String, Value>,
    matrix: Vec<Route>,
}

impl Sheet {
    fn number(&mut self, id: &str, value: f64) {
        let value = (value * 1.0e4).round() / 1.0e4;
        self.params.insert(id.to_string(), Value::from(value));
    }

    fn fader(&mut self, id: &str, value: f64) {
        self.number(id, value.clamp(0.0, 1.0));
    }

    fn whole(&mut self, id: &str, value: i64) {
        self.params.insert(id.to_string(), Value::from(value));
    }

    fn label(&mut self, id: &str, label: &str) {
        self.params.insert(id.to_string(), Value::from(label));
    }

    fn toggle(&mut self, id: &str, on: bool) {
        self.params.insert(id.to_string(), Value::Bool(on));
    }

    /// Picks a label by switch position; a position beyond the list counts as the first.
    fn pick(&mut self, id: &str, position: u8, labels: &[&str]) {
        let label = labels.get(position as usize).unwrap_or(&labels[0]);
        self.label(id, label);
    }

    fn route(&mut self, from: &str, to: &str, amount: f64) {
        let amount = amount.clamp(-1.0, 1.0) as f32;
        if amount.abs() < 0.005 {
            return;
        }
        match self
            .matrix
            .iter_mut()
            .find(|r| r.from == from && r.to == to)
        {
            Some(r) => r.amount = (r.amount + amount).clamp(-1.0, 1.0),
            None => self.matrix.push(Route {
                from: from.to_string(),
                to: to.to_string(),
                amount: (amount * 1.0e4).round() / 1.0e4,
            }),
        }
    }

    /// Sets a depth in octaves on a fader that reaches `full` with the given curve. What is left
    /// over goes through the matrix.
    fn depth(&mut self, id: &str, octaves: f64, full: f64, curve: i32, extra: &[(&str, &str)]) {
        self.fader(id, root(octaves / full, curve));
        let rest = octaves - full;
        if rest > 0.05 {
            for (from, to) in extra {
                let amount = if *to == "FREQ" {
                    root(rest / 8.0, 2)
                } else {
                    root(rest / 4.0, 3)
                };
                self.route(from, to, amount);
            }
        }
    }
}

/// The fader position whose `power` gives `x`.
fn root(x: f64, power: i32) -> f64 {
    x.max(0.0).powf(1.0 / power as f64)
}

/// Envelope and glide faders: 1 ms to 10 s, a decade per quarter.
fn seconds(position: f64) -> f64 {
    0.001 * 10f64.powf(4.0 * position.clamp(0.0, 1.0))
}

/// The fader position of the closest note length.
fn division(beats: f64) -> f64 {
    let off = |b: f64| (b / beats.max(1.0e-3)).ln().abs();
    let best = (0..DIVISIONS.len())
        .min_by(|a, b| off(DIVISIONS[*a].1).total_cmp(&off(DIVISIONS[*b].1)))
        .unwrap_or(0);
    (best as f64 + 0.5) / DIVISIONS.len() as f64
}

/// The TIME fader of the delay: curved, or note lengths at a tempo.
fn delay_fader(seconds: f64, tempo: Option<f64>) -> f64 {
    match tempo {
        Some(tempo) => 1.0 - division(seconds * tempo / 60.0),
        None => root((seconds - 0.001) / 0.999, 2),
    }
}

/// Which oscillators a pair of switches or depths points at.
fn targets(one: bool, two: bool) -> Option<(&'static str, &'static [&'static str])> {
    match (one, two) {
        (true, true) => Some(("BOTH", &["DDS 1", "DDS 2"])),
        (true, false) => Some(("DDS 1", &["DDS 1"])),
        (false, true) => Some(("DDS 2", &["DDS 2"])),
        (false, false) => None,
    }
}

/// Whether a folder is only a drawer of the hardware's memory, such as "a1" or "patch_banks".
fn is_bank(folder: &str) -> bool {
    let folder = folder.to_lowercase();
    matches!(
        folder.as_bytes(),
        [b'a'..=b'h'] | [b'a'..=b'h', b'1'..=b'2']
    ) || ["patch", "patches", "bank", "banks"].contains(&folder.as_str())
        || folder.starts_with("patch_banks")
}

/// What to call a patch, and its author's initials. `p4_Test_Pad_XY.s6` becomes "Test Pad" by "XY".
pub fn title(path: &Path) -> (String, String) {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let title = numbered(&stem, 'p').map_or(&*stem, |(_, rest)| rest);
    let name = unsigned(title).replace('_', " ").trim().to_string();
    let author = title.strip_prefix(unsigned(title)).unwrap_or_default();
    let name = if name.is_empty() {
        "Patch".to_string()
    } else {
        name
    };
    (name, author.trim_matches('_').to_string())
}

/// The collection a patch belongs to: the closest folder that has a name of its own.
pub fn collection(path: &Path) -> String {
    pack(path, is_bank)
}

/// The file name versions up to 0.2.0 gave a patch: bank and button of the hardware, then its name.
pub fn earlier_name(path: &Path) -> String {
    let place = || {
        let folder = path.parent()?.file_name()?.to_string_lossy().to_uppercase();
        let stem = path.file_stem()?.to_string_lossy();
        let (button, _) = numbered(&stem, 'p')?;
        let mut folder = folder.chars();
        let bank = folder.next().filter(|c| ('A'..='H').contains(c))?;
        let single = ["", "1"].contains(&folder.as_str());
        (single && (1..=8).contains(&button)).then(|| format!("{bank}{button} "))
    };
    place().unwrap_or_default() + &title(path).0
}

/// Whether most of a cycle is its fundamental or noise-free; tells noise from a drawn wave.
fn is_noise(points: &[i16]) -> bool {
    // Neighbouring points of a wave are close together, those of noise are not.
    let energy: f64 = points.iter().map(|p| (*p as f64).powi(2)).sum();
    let steps: f64 = points
        .windows(2)
        .map(|w| (w[1] as f64 - w[0] as f64).powi(2))
        .sum();
    steps > energy
}

/// Converts one file. `path` supplies the name and the collection.
pub fn convert(bytes: &[u8], path: &Path, library: &Library) -> Result<Preset, Refusal> {
    let f = File::open(bytes)?;
    let mut s = Sheet::default();

    // DDS 1.
    let points = f.wave(DDS1_WAVE);
    let code = f.switch(0x860);
    let mut wave = None;
    let shape = match code {
        17 => "SINE",
        18 => "SAW",
        19 => "SQUARE",
        20 => "TRI",
        21 if is_noise(&points) => "NOISE",
        _ => {
            let found = library.find(&fingerprint(&points));
            wave = Some(WaveRef::of(found.ok_or(Refusal::NeedsWave(code))?));
            "USER"
        }
    };
    s.label("dds1_wave", shape);
    // The second lowest of the six ranges is where basses are, and the third where strings are, so
    // the footages sound an octave higher there than their names say here.
    let keys = f.switch(0x883) as i64 - 2;
    let first = f.switch(0x86C) as i64 - 2;
    let shift = keys.clamp(-3 - first, 2 - first);
    let octave = (first + shift).clamp(-3, 2);
    s.whole("dds1_range", octave);
    s.pick("dds1_super", f.switch(0x861), &["OFF", "HALF", "FULL"]);
    let spread = f.part(0x8CC);
    s.fader("dds1_detune", spread);

    // DDS 2. Its lowest range makes it an LFO, or a sub oscillator of DDS 1.
    let waves = ["SINE", "SAW", "SQUARE", "TRI", "NOISE", "PULSE"];
    s.pick("dds2_wave", f.switch(0x866), &waves);
    s.number("dds2_width", (0.5 + 0.5 * spread.max(0.0)).min(0.98));
    s.pick("dds2_mode", f.switch(0x867), &["NORM", "X-FADE", "SYNC"]);
    let tune = f.word(PATCH + 0x8B4);
    if f.switch(0x86D) == 0 {
        s.label("dds2_range", "LFO");
        s.number("dds2_tune", (tune - 16_384.0) / 16_384.0 * 12.0);
        if f.on(0x870) {
            s.label("dds2_mode", "X-FADE");
        }
    } else {
        let wanted = f.switch(0x86D) as i64 + shift;
        let range = wanted.clamp(0, 4);
        s.pick("dds2_range", range as u8, &["32'", "16'", "8'", "4'", "2'"]);
        let tune = (tune - IN_TUNE) / 16_384.0 * TUNE_SEMITONES;
        // An octave beyond the switch may fit on the tuning, which keeps the interval.
        let whole = tune + 12.0 * (wanted - range) as f64;
        s.number("dds2_tune", if whole.abs() <= 12.0 { whole } else { tune });
    }
    s.fader("mix", f.part(0x8B0));

    // DDS modulation.
    if let Some((label, all)) = targets(f.on(0x876), f.on(0x877)) {
        s.label("mod_target", label);
        let pairs = |from| all.iter().map(|to| (from, *to)).collect::<Vec<_>>();
        let env = f.octaves(0x660).abs().max(f.octaves(0x662).abs());
        s.depth("mod_env1", env, 4.0, 2, &pairs("ENV 1"));
        s.depth("mod_lfo1", f.swing(0x088), 4.0, 3, &pairs("LFO 1"));
    }
    let width = f.part(0x8A6);
    let source = match (f.on(0x878), f.on(0x879)) {
        (true, true) => Some("BOTH"),
        (true, false) => Some("LFO 1"),
        (false, true) => Some("ENV 1"),
        (false, false) => None,
    };
    if let Some(source) = source {
        s.label("mod_spread", source);
        s.fader("mod_pwm", width);
        s.fader("mod_swm", width);
    }
    s.fader("mod_cross", root(f.swing(0x0D4) / 4.0, 2));

    // LFO 1.
    let sync = f.on(0x888);
    s.toggle("sync", sync);
    let kind = f.switch(0x895);
    let own = f.wave(LFO1_WAVE);
    let shapes = ["TRI", "SQUARE", "S+H", "SAW", "SINE", "SINE"];
    s.pick("lfo1_wave", kind, &shapes);
    if wave.is_some() && own == points {
        s.label("lfo1_wave", "WAVE");
    }
    let rate = f.part(0x8C4);
    if kind < 4 {
        s.label("lfo1_range", "LOW");
        if sync {
            let step = ((rate * 16.0) as usize).min(15);
            s.fader("lfo1_rate", division(CYCLES[step]));
        } else {
            s.fader("lfo1_rate", f.octaves(0x0BA) / 10.0);
        }
        let mode = match (f.on(0x872), f.on(0x873)) {
            (true, _) => "RESET",
            (_, true) => "ONCE",
            _ => "FREE",
        };
        s.label("lfo1_mode", mode);
    } else {
        if kind == 4 {
            s.label("lfo1_range", "WIDE");
            // 20 Hz to 20 kHz on a scale that starts at 0.05 Hz.
            s.fader("lfo1_rate", (8.644 + 9.966 * rate) / 18.61);
        } else {
            s.label("lfo1_range", "TRACK");
            let semitones = f.octaves(0x0BA) * 12.0 - 24.0 + 12.0 * shift as f64;
            s.fader("lfo1_rate", 0.5 + semitones / 120.0);
        }
        let audio = match (f.on(0x872), f.on(0x873)) {
            (true, _) => "DDS 2",
            (_, true) => "DDS 1",
            _ => "OFF",
        };
        s.label("lfo1_audio", audio);
    }
    let slow = |x: f64| if x < 0.02 { 0.0 } else { seconds(x).min(5.0) };
    s.number("lfo1_delay", slow(f.part(0x0BC)));
    s.fader("lfo1_phase", f.part(0x0C0));

    // LFO 2 and the bender. Both can point at one oscillator only.
    let first = !f.on(0x89C);
    let second = !f.on(0x89D);
    let (target, _) = targets(first, second).unwrap_or(("BOTH", &[]));
    s.label("lfo2_target", target);
    s.label("bend_target", target);
    let hz = 0.05 * 2f64.powf(9.966 * f.word(PATCH + 0x0C4) / 24_576.0);
    s.number("lfo2_rate", hz.clamp(0.1, 50.0));
    s.number("lfo2_delay", slow(f.part(0x0C6)));
    let vibrato = f.octaves(0x560).abs().max(f.octaves(0x562).abs());
    s.fader("lfo2_pitch", root(vibrato, 3));
    s.fader("lfo2_vcf", root(f.octaves(0x564) / 4.0, 2));
    let trigger = match (f.on(0x894), f.on(0x892) && f.on(0x893)) {
        (true, _) => "ON",
        (_, true) => "W+TOUCH",
        _ => "WHEEL",
    };
    s.label("lfo2_trigger", trigger);
    let bend = f.octaves(0x360).abs().max(f.octaves(0x362).abs()) * 12.0;
    s.whole("bend_range", bend.round().clamp(0.0, 24.0) as i64);
    s.fader("bend_vcf", root(f.octaves(0x364) / 4.0, 2));

    // Filter. Key tracking turns around another note there than here.
    let key = f.switch(0x87E);
    let pivot = match key {
        1 => 0.65,
        2 => 0.2,
        _ => 0.0,
    };
    let cutoff = 8.176 * 2f64.powf(f.octaves(0x8B6) + pivot);
    s.number("vcf_cutoff", cutoff.clamp(20.0, 20_000.0));
    s.fader("vcf_res", f.part(0x080));
    s.pick("vcf_drive", f.switch(0x87B), &["OFF", "1", "2"]);
    let high_pass = match (f.on(0x89B), f.on(0x89A)) {
        (true, _) => "TRACK",
        (_, true) => "MANUAL",
        _ => "OFF",
    };
    s.label("hpf_mode", high_pass);
    // The manual puts the usual setting, a little above the middle, at about 500 Hz.
    let high_pass = 500.0 * 2f64.powf(9.966 * (f.part(0x8D0) - 0.53));
    s.number("hpf_cutoff", high_pass.clamp(20.0, 8_000.0));
    s.pick("vcf_key", key, &["OFF", "HALF", "FULL"]);
    let sweep = f.octaves(0x8B8);
    let source: Option<(_, &[_])> = match (f.on(0x87C), f.on(0x87D)) {
        (true, true) => Some(("BOTH", &[("ENV 1", "FREQ"), ("ENV 2", "FREQ")])),
        (true, false) => Some(("ENV 1", &[("ENV 1", "FREQ")])),
        (false, true) => Some(("ENV 2", &[("ENV 2", "FREQ")])),
        (false, false) => None,
    };
    if let Some((label, extra)) = source {
        s.label("vcf_env_source", label);
        s.depth("vcf_env", sweep, 8.0, 1, extra);
    }
    let wobble = f.swing(0x098);
    s.depth("vcf_lfo1", wobble, 5.0, 2, &[("LFO 1", "FREQ")]);
    let growl = f.swing(0x0DC);
    s.depth("vcf_dds2", growl, 5.0, 2, &[("DDS 2", "FREQ")]);

    // Amplifier and envelopes. The level is matched by ear later on.
    s.pick("vca_env", f.switch(0x880), &["ENV 2", "GATE", "GATE+R"]);
    s.number("vca_level", 0.5);
    s.fader("vca_lfo1", f.word(PATCH + 0x0A8) / 12_370.0);
    s.pick("vca_dyn", f.switch(0x87F), &["OFF", "HALF", "FULL"]);
    for (name, [a, d, sustain, r]) in [
        ("env1", [0x8BC, 0x8BE, 0x0B2, 0x8AC]),
        ("env2", [0x8C0, 0x8C2, 0x094, 0x8AE]),
    ] {
        s.number(&format!("{name}_attack"), seconds(f.part(a)));
        s.number(&format!("{name}_decay"), seconds(f.part(d)));
        s.fader(&format!("{name}_sustain"), f.part(sustain));
        s.number(&format!("{name}_release"), seconds(f.part(r)));
    }
    s.number("env1_delay", slow(f.part(0x0B6)));
    s.pick("env1_mode", f.switch(0x881), &["NORM", "INV", "LOOP"]);
    s.pick("env1_key", f.switch(0x882), &["OFF", "HALF", "FULL"]);

    // Voices.
    let modes = ["POLY 1", "SOLO", "LEGATO", "UNISON", "POLY 2"];
    s.pick("voice_mode", f.switch(0x898), &modes);
    s.pick("unison", f.0[UNISON], &["3", "6", "OCT", "5TH", "MAJ"]);
    s.fader("drift", f.part(0x8CE));
    // The modes that play one note at a time are always binaural there.
    let single = (1..=3).contains(&f.switch(0x898));
    s.toggle("binaural", f.0[BINAURAL] == 1 || single);
    let glide = f.part(0x8BA);
    s.number(
        "glide",
        if glide < 0.02 {
            0.0
        } else {
            seconds(glide).min(5.0)
        },
    );

    // Arpeggiator. Sequences are separate files on the hardware, so one that would play a sequence
    // plays the keys instead.
    let tempo = f.tempo();
    s.number(
        "seq_tempo",
        (tempo.clamp(30.0, 300.0) * 10.0).round() / 10.0,
    );
    let mode = f.switch(0x88C);
    s.pick("seq_mode", mode, &["UP", "DOWN", "UP/DN", "RAND"]);
    s.toggle("seq_on", f.on(0x88D) && mode < 4);
    s.toggle("seq_hold", f.on(0x88E) && f.on(0x88D) && mode < 4);
    s.whole("seq_range", (f.switch(0x88A) / 12 + 1).min(4) as i64);
    s.whole("seq_swing", f.switch(0x88B).min(4) as i64);

    // Effects.
    s.pick("chorus", f.0[CHORUS], &["OFF", "I", "II", "I+II"]);
    s.fader("delay_level", f.word(DELAY) / 32_767.0);
    let time = f.word(DELAY + 2).max(33.0) / 32_767.0;
    s.fader("delay_time", delay_fader(time, sync.then_some(tempo)));
    s.fader("delay_feedback", (f.word(DELAY + 4) / 32_767.0).min(0.96));

    let lost = matrix(&f, &mut s);

    // Names and origin.
    let (name, author) = title(path);
    let mut notes = "Converted from a Super 6 patch.".to_string();
    if let Some(wave) = &wave {
        notes += &format!(" Plays the waveform {}.", wave.name);
    }
    match lost {
        0 => {}
        1 => notes += " One of its modulation routings has no counterpart here.",
        n => notes += &format!(" {n} of its modulation routings have no counterpart here."),
    }
    let mut preset = Preset::new(&name);
    preset.category = "Imported".to_string();
    preset.author = author;
    preset.notes = notes;
    preset.pack = collection(path);
    preset.params = s.params;
    preset.matrix = s.matrix;
    preset.wave = wave;
    Ok(preset)
}

/// Carries over the modulation matrix. Returns how many routings had to be left out.
fn matrix(f: &File, s: &mut Sheet) -> usize {
    const SOURCES: [&str; 8] = [
        "DDS 2", "LFO 2", "ENV 1", "VEL", "TOUCH", "PEDAL", "BEND L", "BEND R",
    ];
    /// What an amount adds up with: the setting itself, or octaves behind a curved fader.
    enum Law {
        /// As far as the fader travels.
        Travel,
        /// Octaves the fader starts from, those at its end, and its curve.
        Octaves(f64, f64, i32),
        /// The same for the depth of LFO 1 or DDS 2.
        Swing(f64, f64, i32),
    }
    use Law::*;
    let pulse = s.params.get("dds2_wave") == Some(&Value::from("PULSE"));
    let sync = f.on(0x888);
    let echo = f.word(DELAY + 2).max(33.0) / 32_767.0;
    let time_fader = |seconds| delay_fader(seconds, sync.then(|| f.tempo()));
    let mut lost = 0;
    for row in (0x900..0xC00).step_by(16) {
        // Some targets have two rows, one for their button and one for their fader. Only one of the
        // two is in use.
        let to: Option<(&str, Law)> = match row {
            0x910 | 0x9F0 => Some(("X-MOD", Swing(f.swing(0x0D4), 4.0, 2))),
            0x920 | 0xB10 => Some(("E1 D", Travel)),
            0x930 | 0xB70 => Some(("E2 R", Travel)),
            0x940 | 0xB90 => Some(("RES", Travel)),
            0x960 | 0xAB0 => Some(("D FEED", Travel)),
            0x970 | 0x9A0 => Some(("PHASE", Travel)),
            0x990 => Some(("L1 DLY", Travel)),
            0x9B0 => Some(("DDS L1", Swing(f.swing(0x088), 4.0, 3))),
            0x9D0 => Some(("DETUNE", Travel)),
            0xA80 => Some(("MIX", Travel)),
            0xA90 => Some(("D LEVEL", Travel)),
            0xB00 => Some(("E1 A", Travel)),
            0xB20 => Some(("E1 S", Travel)),
            0xB30 => Some(("E1 R", Travel)),
            0xB40 => Some(("E2 A", Travel)),
            0xB50 => Some(("E2 D", Travel)),
            0xB60 => Some(("E2 S", Travel)),
            0xBA0 => Some(("VCF ENV", Octaves(f.octaves(0x8B8), 8.0, 1))),
            0xBB0 => Some(("VCF L1", Swing(f.swing(0x098), 5.0, 2))),
            0xBC0 => Some(("VCF D2", Swing(f.swing(0x0DC), 5.0, 2))),
            0xBD0 => Some(("LEVEL", Travel)),
            0xBE0 => Some(("VCA L1", Octaves(f.octaves(0x0A8), 12_370.0 / OCTAVE, 1))),
            0xBF0 => Some(("E1 DLY", Travel)),
            _ => None,
        };
        for (column, from) in SOURCES.into_iter().enumerate() {
            let amount = f.part(row + 2 * column);
            if amount.abs() < 0.01 {
                continue;
            }
            let signed = |x: f64, power: i32| root(x.abs(), power) * x.signum();
            // The left half of the bender counts downwards.
            let end = if from == "BEND L" { -1.0 } else { 1.0 };
            let own = if from == "DDS 2" { SWING } else { 1.0 };
            let octaves = 16.0 * amount * own;
            let law = to.as_ref().map(|(_, law)| law);
            let (to, amount) = match (row, &to) {
                // Sources reach this one with different strength.
                (0x900 | 0x980, _) => {
                    let reach = match from {
                        "TOUCH" => 0.25,
                        "PEDAL" => 0.5,
                        _ => 1.0,
                    };
                    ("RATE", octaves * reach / 6.0)
                }
                (0xB80, _) => ("FREQ", signed(octaves / 8.0, 2)),
                (0x950 | 0xAA0, _) => {
                    let goal = (echo + end * amount * amount.abs()).clamp(0.001, 1.0);
                    ("D TIME", (time_fader(goal) - time_fader(echo)) * end)
                }
                (_, Some((to, Travel))) => (*to, amount),
                (_, Some((to, Octaves(start, full, curve) | Swing(start, full, curve)))) => {
                    let at = |x: f64| root(x / full, *curve).min(1.0);
                    let swings = matches!(law, Some(Swing(..)));
                    let octaves = if swings { octaves * SWING } else { octaves };
                    (*to, (at(start + end * octaves) - at(*start)) * end)
                }
                _ => {
                    lost += 1;
                    continue;
                }
            };
            s.route(from, to, amount);
            if row == 0x9D0 && pulse {
                s.route(from, "PW", amount);
            }
        }
    }
    lost
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::params::{Preview, SynthParams};
    use crate::waves::Wave;
    use std::sync::Arc;

    fn put(file: &mut [u8], at: usize, value: i16) {
        file[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    /// A made-up patch file: a saw through a half-open filter.
    pub(crate) fn sample() -> Vec<u8> {
        let mut file = vec![0; SIZE];
        for copy in 0..6 {
            let at = PATCH + COPY * copy;
            file[at..at + 12].copy_from_slice(b"SUPER6 PATCH");
            file[at + 0x28..at + 0x2C].copy_from_slice(&(SIZE as u32).to_le_bytes());
            file[at + 0x2C..at + 0x30].copy_from_slice(&(COPY as u32).to_le_bytes());
        }
        let set = [
            (0x860, 18),
            (0x86C, 3),
            (0x866, 1),
            (0x86D, 3),
            (0x883, 2),
            (0x861, 2),
            (0x87C, 1),
            (0x898, 0),
        ];
        for (at, value) in set {
            file[PATCH + at] = value;
        }
        for (at, value) in [
            (0x8B4, 16_384),
            (0x8B0, 16_384),
            (0x8B6, 14_000),
            (0x8B8, 8_192),
            (0x094, 26_000),
            (0x8C0, 8_000),
            (0x8AE, 16_000),
        ] {
            put(&mut file, PATCH + at, value);
        }
        file[BINAURAL] = 1;
        put(&mut file, TEMPO, 120 * 64);
        for i in 0..4_096 {
            put(
                &mut file,
                DDS1_WAVE + 2 * i,
                (i as i32 * 15 - 30_000) as i16,
            );
        }
        file
    }

    fn check(preset: &Preset) {
        let params = SynthParams::default();
        let (values, problems) = preset.values(&params);
        assert!(problems.is_empty(), "{problems:?}");
        params.engine(&Preview(&values));
    }

    #[test]
    fn a_plain_patch_needs_no_waves() {
        let path: std::path::PathBuf = ["banks", "c1", "p4_Test_Pad_XY.s6"].iter().collect();
        let preset = convert(&sample(), &path, &Library::default()).unwrap();
        check(&preset);
        assert_eq!(preset.name, "Test Pad");
        assert_eq!(preset.author, "XY");
        assert_eq!(preset.pack, "Mine");
        assert_eq!(preset.params["dds1_wave"], "SAW");
        assert_eq!(preset.params["dds2_range"], "4'");
        assert_eq!(preset.wave, None);
        assert_eq!(preset.params["hpf_mode"], "OFF");
    }

    #[test]
    fn both_oscillators_stay_together() {
        let pitch = |one: u8, two: u8, keys: u8, tune: i16| {
            let mut file = sample();
            file[PATCH + 0x86C] = one;
            file[PATCH + 0x86D] = two;
            file[PATCH + 0x883] = keys;
            put(&mut file, PATCH + 0x8B4, tune);
            let preset = convert(&file, Path::new("x.s6"), &Library::default()).unwrap();
            check(&preset);
            let p = &preset.params;
            let feet = ["32'", "16'", "8'", "4'", "2'"];
            let two = feet.iter().position(|f| p["dds2_range"] == *f).unwrap();
            let two = 12.0 * (two as f64 - 2.0) + p["dds2_tune"].as_f64().unwrap();
            (12.0 * p["dds1_range"].as_f64().unwrap(), two)
        };
        // The same footage and TUNE in the middle is unison, wherever the keyboard is.
        for keys in 0..5 {
            for range in 1..=5 {
                let (one, two) = pitch(range, range, keys, 16_082);
                assert!((one - two).abs() < 0.01, "{range} {keys}: {one} {two}");
            }
        }
        assert_eq!(pitch(2, 2, 2, 16_082).0, 0.0);
        assert_eq!(pitch(1, 1, 1, 16_082).0, -24.0);
        // A fifth, as patches called that have it.
        let (one, two) = pitch(2, 2, 2, 27_600);
        assert!((two - one - 7.0).abs() < 0.2, "{one} {two}");
    }

    #[test]
    fn oscillators_and_lfo_swing_less_than_envelopes() {
        let mut file = sample();
        file[PATCH + 0x876] = 1;
        file[PATCH + 0x877] = 1;
        // An octave as stored is a vibrato of three semitones.
        put(&mut file, PATCH + 0x088, 2_048);
        put(&mut file, PATCH + 0x0D4, 8_192);
        let preset = convert(&file, Path::new("x.s6"), &Library::default()).unwrap();
        let octaves = |id: &str, power: i32| 4.0 * preset.params[id].as_f64().unwrap().powi(power);
        assert!((octaves("mod_lfo1", 3) - 0.25).abs() < 0.001);
        assert!((octaves("mod_cross", 2) - 1.0).abs() < 0.001);
    }

    #[test]
    fn high_pass_and_drift_arrive() {
        let mut file = sample();
        put(&mut file, PATCH + 0x8CE, 6_553);
        put(&mut file, PATCH + 0x8D0, 17_367);
        for (at, mode) in [(0x89A, "MANUAL"), (0x89B, "TRACK")] {
            file[PATCH + at] = 1;
            let preset = convert(&file, Path::new("x.s6"), &Library::default()).unwrap();
            check(&preset);
            assert_eq!(preset.params["hpf_mode"], mode);
            let hz = preset.params["hpf_cutoff"].as_f64().unwrap();
            assert!((490.0..510.0).contains(&hz), "{hz}");
            assert_eq!(preset.params["drift"], 0.2);
        }
    }

    #[test]
    fn collections_have_names_and_banks_do_not() {
        let path = |p: &str| p.split('/').collect::<std::path::PathBuf>();
        for (at, name) in [
            ("Some Pack/a1/p1_LO BRASS.s6", "Some Pack"),
            ("Some Pack/patch_banks_a/H2/p1_x.s6", "Some Pack"),
            ("Some Pack/p1_x.s6", "Some Pack"),
            ("Downloads/b1/p1_x.s6", "Mine"),
            ("patch_banks/b1/p1_x.s6", "Mine"),
        ] {
            assert_eq!(collection(&path(at)), name, "{at}");
        }
        assert_eq!(earlier_name(&path("x/c1/p4_Test_Pad_XY.s6")), "C4 Test Pad");
        assert_eq!(earlier_name(&path("x/c2/p4_Test_Pad_XY.s6")), "Test Pad");
        assert_eq!(title(&path("a1/p3_.s6")).0, "Patch");
    }

    #[test]
    fn newer_firmware_adds_bytes_at_the_end() {
        let path = Path::new("x.s6");
        let library = Library::default();
        let old = sample();
        let mut new = old.clone();
        new[..8].copy_from_slice(b"yourname");
        new.resize(36_416, 0x25);
        let expected = convert(&old, path, &library).unwrap();
        assert_eq!(convert(&new, path, &library).unwrap(), expected);

        // Too short, or laid out differently: better no sound than a wrong one.
        for (at, value) in [(PATCH + 0x28, 0), (PATCH + 0x2C, 0)] {
            let mut odd = new.clone();
            odd[at] = value;
            odd[at + 1] = 0x10;
            let refused = convert(&odd, path, &library);
            assert_eq!(refused, Err(Refusal::UnknownLayout));
        }
        let refused = convert(&old[..SIZE - 1], path, &library);
        assert_eq!(refused, Err(Refusal::UnknownLayout));
    }

    #[test]
    fn a_drawn_wave_has_to_be_imported_first() {
        let mut file = sample();
        file[PATCH + 0x860] = 7;
        let path = Path::new("x.s6");
        let mut library = Library::default();
        let refused = convert(&file, path, &library).unwrap_err();
        assert_eq!(refused, Refusal::NeedsWave(7));

        let wave = Wave::new("07 Ramp", "Test", File(&file).wave(DDS1_WAVE)).unwrap();
        let id = wave.id.clone();
        library.waves.push(Arc::new(wave));
        let preset = convert(&file, path, &library).unwrap();
        check(&preset);
        assert_eq!(preset.params["dds1_wave"], "USER");
        assert_eq!(preset.wave.unwrap().id, id);
    }

    #[test]
    fn deep_modulation_spills_into_the_matrix() {
        let mut file = sample();
        put(&mut file, PATCH + 0x8B8, 32_767);
        // The pedal adds two octaves of cross modulation, a target nobody has seen in use is lost.
        put(&mut file, PATCH + 0x91A, 16_384);
        put(&mut file, PATCH + 0xA2A, 9_000);
        let preset = convert(&file, Path::new("x.s6"), &Library::default()).unwrap();
        check(&preset);
        assert_eq!(preset.params["vcf_env"], 1.0);
        let amount = |from: &str, to: &str| {
            let route = preset.matrix.iter().find(|r| r.from == from && r.to == to);
            route.map(|r| r.amount).unwrap_or_default()
        };
        assert!(amount("ENV 1", "FREQ") > 0.98);
        assert!((amount("PEDAL", "X-MOD") - 0.5f32.sqrt()).abs() < 0.01);
        assert!(preset.notes.contains("One of its"));
    }

    #[test]
    fn both_halves_of_the_bender_arrive() {
        let mut file = sample();
        // A second of delay modulation from a quarter second, down on the left and up on the right.
        put(&mut file, DELAY + 2, 8_192);
        put(&mut file, PATCH + 0x95C, 16_384);
        put(&mut file, PATCH + 0x95E, 16_384);
        put(&mut file, PATCH + 0xB1C, -8_192);
        put(&mut file, PATCH + 0x8CC, 20_000);
        put(&mut file, PATCH + 0x0C0, 10_000);
        put(&mut file, PATCH + 0x0B6, 16_384);
        let preset = convert(&file, Path::new("x.s6"), &Library::default()).unwrap();
        check(&preset);
        let amount = |from: &str, to: &str| {
            let route = preset.matrix.iter().find(|r| r.from == from && r.to == to);
            route.map(|r| r.amount).unwrap_or_default()
        };
        // Left: from 0.5 of the fader to 0. Right: from 0.5 to the root of a half.
        assert!((amount("BEND L", "D TIME") - 0.5).abs() < 0.01);
        assert!((amount("BEND R", "D TIME") - 0.207).abs() < 0.01);
        assert!((amount("BEND L", "E1 D") + 0.25).abs() < 0.01);

        // In step with the clock the same bends lead to other note lengths, in the same direction.
        let mut synced = file.clone();
        synced[PATCH + 0x888] = 1;
        let synced = convert(&synced, Path::new("x.s6"), &Library::default()).unwrap();
        for from in ["BEND L", "BEND R"] {
            let route = synced
                .matrix
                .iter()
                .find(|r| r.from == from && r.to == "D TIME");
            assert!(route.is_some_and(|r| r.amount > 0.0), "{from}");
        }

        assert_eq!(preset.params["dds1_detune"], 0.6104);
        assert_eq!(preset.params["lfo1_phase"], 0.3052);
        assert_eq!(preset.params["env1_delay"], 0.1);
        assert!(!preset.notes.contains("counterpart"));
    }

    #[test]
    fn any_bytes_convert_or_are_refused() {
        let mut seed = 7u32;
        for _ in 0..200 {
            let mut file = sample();
            for at in (PATCH + 0x60..PATCH + 3_200).chain(BINAURAL..BINAURAL + 0x40) {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                file[at] = (seed >> 24) as u8;
            }
            if let Ok(preset) = convert(&file, Path::new("x.s6"), &Library::default()) {
                check(&preset);
            }
        }
        assert_eq!(
            convert(b"SUPER6", Path::new("x"), &Library::default()),
            Err(Refusal::NotAPatch)
        );
    }

    #[test]
    fn note_lengths_find_their_neighbour() {
        for (beats, name) in [
            (1.0, "1/4"),
            (0.243, "1/16"),
            (32.0, "4/1"),
            (0.1875, "1/16T"),
        ] {
            let at = (division(beats) * DIVISIONS.len() as f64) as usize;
            assert_eq!(DIVISIONS[at].0, name);
        }
    }
}
