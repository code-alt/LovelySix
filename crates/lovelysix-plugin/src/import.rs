//! Brings waveform and patch files in, away from the interface and audio threads.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use lovelysix_dsp::seq::Transport;
use lovelysix_dsp::{NoteId, SynthLayer};
use serde_json::Value;

use crate::params::{Preview, SynthParams};
use crate::preset::{self, Preset};
use crate::super6::{self, Refusal};
use crate::waves::{self, Library, Wave};

/// Files looked at in one go.
const MOST: usize = 20_000;

/// What came of an import.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// Waveforms added, and those that were there before.
    pub waves: usize,
    pub known: usize,
    pub patches: usize,
    /// Patches that play a waveform nobody has imported.
    pub waiting: usize,
    /// The hardware slots of those waveforms.
    pub missing: BTreeSet<u8>,
    /// Patch files that could not be read or stored.
    pub failed: usize,
    /// Why the last unusable file was turned down.
    pub trouble: Option<String>,
}

impl Report {
    pub fn text(&self) -> String {
        let some = |n: usize, what: &str| match n {
            1 => format!("1 {what}"),
            n => format!("{n} {what}s"),
        };
        let mut parts = Vec::new();
        if self.waves > 0 {
            parts.push(format!("{} added.", some(self.waves, "waveform")));
        }
        if self.known > 0 {
            let verb = if self.known == 1 { "was" } else { "were" };
            let known = some(self.known, "waveform");
            parts.push(format!("{known} {verb} in the library already."));
        }
        if self.patches > 0 {
            parts.push(format!(
                "{} added.",
                some(self.patches, "patch").replace("patchs", "patches")
            ));
        }
        if self.waiting > 0 {
            let who = match self.waiting {
                1 => "1 patch was left out: it plays".to_string(),
                n => format!("{n} patches were left out: they play"),
            };
            let slots: Vec<String> = self.missing.iter().map(u8::to_string).collect();
            let slots = match &slots[..] {
                [] => "waveforms that are".to_string(),
                [one] => format!("waveform {one}, which is"),
                [many @ .., last] => {
                    format!("waveforms {} and {last}, which are", many.join(", "))
                }
            };
            parts.push(format!(
                "{who} {slots} not in your library. Import the waveforms first, then the patches again."
            ));
        }
        if let Some(why) = self.trouble.as_ref().filter(|_| self.failed > 0) {
            if self.failed > 1 || !parts.is_empty() {
                let count = some(self.failed, "patch").replace("patchs", "patches");
                parts.push(format!("{count} could not be imported: {why}."));
            }
        }
        if parts.is_empty() {
            parts.push(match &self.trouble {
                Some(why) => format!("Nothing imported: {why}."),
                None => {
                    "Nothing imported. LovelySix reads .ws6 and single-cycle .wav waveforms and \
                         .s6 patches."
                        .to_string()
                }
            });
        }
        parts.join(" ")
    }

    /// Whether everything that was found could be used.
    pub fn is_clean(&self) -> bool {
        self.waiting + self.failed == 0 && self.waves + self.known + self.patches > 0
    }
}

/// Files done and files to do.
#[derive(Default)]
pub struct Progress {
    done: AtomicUsize,
    total: AtomicUsize,
}

/// An import on its way.
pub struct Job {
    thread: Option<JoinHandle<Option<Report>>>,
    progress: Arc<Progress>,
}

/// What the file dialog should ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Files,
    Folder,
}

impl Job {
    fn spawn(work: impl FnOnce(&Progress) -> Option<Report> + Send + 'static) -> Self {
        let progress = Arc::new(Progress::default());
        let shared = progress.clone();
        let thread = std::thread::Builder::new()
            .name("lovelysix-import".to_string())
            .spawn(move || work(&shared));
        Self {
            thread: thread.ok(),
            progress,
        }
    }

    /// Imports files, and folders with everything in them.
    pub fn files(paths: Vec<PathBuf>) -> Self {
        Self::spawn(move |progress| Some(run(&paths, progress)))
    }

    /// Lets the user pick first.
    pub fn ask(what: Ask) -> Self {
        Self::spawn(move |progress| Some(run(&dialog(what)?, progress)))
    }

    /// Files done and in total, once it is known what to import.
    pub fn progress(&self) -> Option<(usize, usize)> {
        let total = self.progress.total.load(Relaxed);
        (total > 0).then(|| (self.progress.done.load(Relaxed), total))
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// The outcome of a finished job, or `None` if the user picked nothing.
    pub fn finish(mut self) -> Option<Report> {
        self.thread.take()?.join().unwrap_or_else(|_| {
            Some(Report {
                trouble: Some("the import stopped unexpectedly".to_string()),
                ..Report::default()
            })
        })
    }
}

/// Whether there is a dialog to pick files with. Everywhere else they can be dropped on the panel.
pub const HAS_DIALOG: bool = cfg!(windows);

#[cfg(windows)]
fn dialog(what: Ask) -> Option<Vec<PathBuf>> {
    let dialog = rfd::FileDialog::new();
    match what {
        Ask::Files => dialog
            .set_title("Import waveforms and patches")
            .add_filter("Waveforms and patches", &["ws6", "wav", "s6"])
            .pick_files(),
        Ask::Folder => dialog
            .set_title("Import every waveform and patch in a folder")
            .pick_folder()
            .map(|folder| vec![folder]),
    }
}

#[cfg(not(windows))]
fn dialog(_: Ask) -> Option<Vec<PathBuf>> {
    None
}

/// Imports files and folders: the waveforms first, so that patches among them find theirs.
pub fn run(paths: &[PathBuf], progress: &Progress) -> Report {
    let mut report = Report::default();
    let (mut drawn, mut patches) = (Vec::new(), Vec::new());
    for path in paths {
        let whole = path.is_dir();
        let files = if whole {
            waves::files(path, MOST)
        } else {
            vec![path.clone()]
        };
        for file in files {
            let kind = file.extension().unwrap_or_default().to_string_lossy();
            match kind.to_lowercase().as_str() {
                "ws6" | "wav" => drawn.push((file, whole)),
                "s6" => patches.push(file),
                _ if !whole => report.trouble = Some(problem(&file, "not a waveform or patch")),
                _ => {}
            }
        }
    }
    let patches = targets(patches);
    let total = drawn.len() + patches.len();
    progress.total.store(total, Relaxed);

    let mut library = Library::open();
    for (path, whole) in drawn {
        match Wave::read(&path).and_then(|wave| library.add(wave)) {
            Ok(true) => report.waves += 1,
            Ok(false) => report.known += 1,
            // A folder may hold any number of recordings. Nobody asked for those.
            Err(why) if !whole || report.trouble.is_none() => {
                report.trouble = Some(problem(&path, &why));
            }
            Err(_) => {}
        }
        progress.done.fetch_add(1, Relaxed);
    }

    // Matching the loudness means playing every patch, so share the work.
    let next = AtomicUsize::new(0);
    let shared = Mutex::new(report);
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get());
    // Leave room for whatever is playing at the moment.
    let workers = (workers / 2).clamp(1, 8).min(patches.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let params = SynthParams::default();
                while let Some((path, name)) = patches.get(next.fetch_add(1, Relaxed)) {
                    let result = patch(path, name, &library, &params);
                    let Ok(mut report) = shared.lock() else {
                        return;
                    };
                    match result {
                        Ok(()) => report.patches += 1,
                        Err(Trouble::Needs(slot)) => {
                            report.waiting += 1;
                            // A wave made for this patch alone comes from no slot.
                            if (1..=16).contains(&slot) {
                                report.missing.insert(slot);
                            }
                        }
                        Err(Trouble::File(why)) => {
                            report.failed += 1;
                            report.trouble = Some(problem(path, &why));
                        }
                    }
                    progress.done.fetch_add(1, Relaxed);
                }
            });
        }
    });
    shared.into_inner().unwrap_or_default()
}

enum Trouble {
    Needs(u8),
    File(String),
}

fn problem(path: &Path, why: &str) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    format!("{name} is {why}")
}

/// Gives every patch a name that no other of its collection has. The hardware tells two of the same
/// name apart by their buttons, the list here by a number: "Lead", "Lead 2".
fn targets(mut patches: Vec<PathBuf>) -> Vec<(PathBuf, String)> {
    // Always in the same order, so that importing them again gives them the same names.
    patches.sort();
    patches.dedup();
    let mut taken = HashSet::new();
    let named = patches.into_iter().map(|path| {
        let pack = super6::collection(&path).to_lowercase();
        let (title, _) = super6::title(&path);
        let mut name = title.clone();
        let mut count = 1;
        let file = |name: &str| preset::safe_name(name).unwrap_or_default().to_lowercase();
        while !taken.insert((pack.clone(), file(&name))) {
            count += 1;
            name = format!("{title} {count}");
        }
        (path, name)
    });
    named.collect()
}

fn patch(path: &Path, name: &str, library: &Library, params: &SynthParams) -> Result<(), Trouble> {
    let bytes = std::fs::read(path).map_err(|e| Trouble::File(format!("unreadable ({e})")))?;
    let mut preset = super6::convert(&bytes, path, library).map_err(|r| match r {
        Refusal::NeedsWave(slot) => Trouble::Needs(slot),
        Refusal::NotAPatch => Trouble::File("not a patch".to_string()),
        Refusal::UnknownLayout => {
            Trouble::File("a kind of patch file this version cannot read".to_string())
        }
    })?;
    preset.name = name.to_string();
    match_loudness(&mut preset, params, library);
    preset::save_imported(&preset, &super6::earlier_name(path))
        .map(|_| ())
        .map_err(Trouble::File)
}

/// Loudest 0.4 seconds of a chord, and the highest peak, both in decibels.
pub fn loudness(preset: &Preset, params: &SynthParams, library: &Library) -> (f32, f32) {
    const RATE: f32 = 48_000.0;
    const WINDOW: usize = 19_200;
    let (values, _) = preset.values(params);
    let engine = params.engine(&Preview(&values));
    let mut layer = SynthLayer::new(RATE, 6);
    if let Some(wave) = preset.wave.as_ref().and_then(|w| library.find(&w.id)) {
        drop(layer.set_user_wave(wave.prepare()));
    }
    layer.set_params(&engine);
    layer.snap_params();
    for note in [48, 55, 60, 64] {
        layer.note_on(NoteId::new(0, note), 0.8);
    }
    // Long enough for a slow pad to arrive.
    let held = (2.0 + 1.5 * engine.env2.attack).min(6.0);
    let len = (held * RATE) as usize;
    let (mut left, mut right) = (vec![0.0; len], vec![0.0; len]);
    layer.process(&mut left, &mut right, &Transport::default());

    let peak = left
        .iter()
        .chain(&right)
        .fold(0.0f32, |m, x| m.max(x.abs()));
    let power = |i: usize| (left[i] * left[i] + right[i] * right[i]) * 0.5;
    let mut sum = 0.0f64;
    let mut most = 0.0f64;
    for i in 0..len {
        sum += power(i) as f64;
        if i >= WINDOW {
            sum -= power(i - WINDOW) as f64;
        }
        most = most.max(sum);
    }
    let db = |x: f32| 20.0 * x.max(1.0e-9).log10();
    (db(((most / WINDOW as f64) as f32).sqrt()), db(peak))
}

/// Sets the amplifier level so that a converted patch is about as loud as the built-in ones.
fn match_loudness(preset: &mut Preset, params: &SynthParams, library: &Library) {
    const GOAL: f32 = -19.0;
    const CEILING: f32 = -3.0;
    let level = |p: &Preset| p.params.get("vca_level").and_then(Value::as_f64);
    // One round may not be enough: the filter drive bends the level, and may have to be switched on.
    for _ in 0..3 {
        let (body, peak) = loudness(preset, params, library);
        if body < -90.0 {
            return;
        }
        let drive = preset.params.get("vcf_drive");
        let full = level(preset).is_some_and(|l| l >= 1.0);
        if full && body < GOAL - 5.0 && peak < -12.0 && drive == Some(&Value::from("OFF")) {
            // The amplifier alone cannot make it loud enough.
            preset
                .params
                .insert("vcf_drive".to_string(), Value::from("1"));
            continue;
        }
        let gain = (GOAL - body).min(CEILING - peak);
        let now = level(preset).unwrap_or(0.5);
        let new = (now * 10f64.powf(gain as f64 / 20.0)).clamp(0.02, 1.0);
        let new = (new * 1.0e4).round() / 1.0e4;
        preset
            .params
            .insert("vca_level".to_string(), Value::from(new));
        if gain.abs() < 0.5 {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::super6::tests::sample;

    /// Points the library and the preset folder somewhere else for the rest of the process.
    fn scratch() -> PathBuf {
        let folder = std::env::temp_dir().join(format!("lovelysix-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("source")).unwrap();
        std::env::set_var("LOVELYSIX_WAVES", folder.join("waveforms"));
        std::env::set_var("LOVELYSIX_PRESETS", folder.join("presets"));
        folder
    }

    /// The only test here that touches the environment.
    #[test]
    fn waveforms_have_to_come_before_the_patches_that_play_them() {
        let folder = scratch();
        let source = folder.join("source");
        let plain = sample();
        let mut drawn = sample();
        drawn[0x60 + 0x860] = 3;
        let banks = source.join("banks").join("b1");
        let waves = source.join("Test Pack").join("waveforms");
        std::fs::create_dir_all(&banks).unwrap();
        std::fs::create_dir_all(&waves).unwrap();
        std::fs::write(banks.join("p1_Plain_XY.s6"), &plain).unwrap();
        std::fs::write(banks.join("p2_Drawn_XY.s6"), &drawn).unwrap();
        std::fs::write(banks.join("p3_Broken.s6"), b"SUPER6").unwrap();
        std::fs::write(source.join("notes.txt"), b"read me").unwrap();
        let wave = &drawn[0x4D80..0x4D80 + 8_192];
        std::fs::write(waves.join("w3_Ramp_XY.ws6"), wave).unwrap();

        // Patches first: the one with its own waveform is refused.
        let bring = |path: &Path| run(&[path.to_path_buf()], &Progress::default());
        let report = bring(&source.join("banks"));
        assert_eq!((report.patches, report.waiting), (1, 1));
        assert_eq!(report.missing, [3].into());
        assert!(report.trouble.unwrap().contains("p3_Broken"));
        assert_eq!(preset::imported().len(), 1);

        // Waveforms, then patches.
        assert_eq!(bring(&source.join("Test Pack")).waves, 1);
        let report = bring(&source.join("banks"));
        assert_eq!((report.patches, report.waiting), (2, 0));
        let presets = preset::imported();
        let list = |presets: &[Preset]| -> Vec<(String, String)> {
            let both = |p: &Preset| (p.pack.clone(), p.name.clone());
            presets.iter().map(both).collect()
        };
        let of = |pack: &str, name: &str| (pack.to_string(), name.to_string());
        assert_eq!(
            list(&presets),
            [of("source", "Drawn"), of("source", "Plain")]
        );
        let library = Library::open();
        assert_eq!(library.waves.len(), 1);
        assert_eq!(library.waves[0].name, "03 Ramp");
        assert_eq!(library.waves[0].pack, "Test Pack");
        assert_eq!(presets[0].wave.as_ref().unwrap().id, library.waves[0].id);

        // Both ended up at a usable level.
        let params = SynthParams::default();
        for p in &presets {
            let (body, peak) = loudness(p, &params, &library);
            assert!(
                (-21.0..=-17.0).contains(&body) || peak > -4.5,
                "{body} {peak}"
            );
        }

        // Everything in one folder works in one go, and nothing is stored twice.
        std::fs::remove_dir_all(folder.join("presets")).unwrap();
        std::fs::remove_dir_all(folder.join("waveforms")).unwrap();
        let report = bring(&source);
        assert_eq!((report.waves, report.patches, report.waiting), (1, 2, 0));
        let report = bring(&source);
        assert_eq!((report.waves, report.known, report.patches), (0, 1, 2));
        assert_eq!(preset::imported().len(), 2);

        // The same buttons and names in another collection replace nothing. Within one, a number
        // keeps them apart, the same one every time.
        let other = folder.join("Other Pack");
        for bank in ["b1", "c1"] {
            std::fs::create_dir_all(other.join(bank)).unwrap();
            std::fs::write(other.join(bank).join("p1_Plain_XY.s6"), &plain).unwrap();
        }
        let all = [
            of("Other Pack", "Plain"),
            of("Other Pack", "Plain 2"),
            of("source", "Drawn"),
            of("source", "Plain"),
        ];
        for _ in 0..2 {
            assert_eq!(bring(&other).patches, 2);
            assert_eq!(list(&preset::imported()), all);
        }

        // What an earlier version stored stays, without its bank, until it is imported again.
        let store = folder.join("presets").join("Imported");
        std::fs::remove_dir_all(&store).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        for name in ["Plain", "Other"] {
            let mut old = Preset::new(name);
            old.notes = "Converted from Super 6 patch B1. Plays the waveform X.".to_string();
            std::fs::write(store.join(format!("B1 {name}.json")), old.to_json()).unwrap();
        }
        let old = preset::imported();
        assert_eq!(list(&old), [of("", "Other"), of("", "Plain")]);
        let notes = "Converted from a Super 6 patch. Plays the waveform X.";
        assert_eq!(old[0].notes, notes);
        bring(&banks.join("p1_Plain_XY.s6"));
        let new = list(&preset::imported());
        assert_eq!(new, [of("source", "Plain"), of("", "Other")]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn reports_read_like_sentences() {
        let mut report = Report::default();
        assert!(report.text().starts_with("Nothing imported. "));
        report.trouble = Some("a.wav is silent".to_string());
        assert_eq!(report.text(), "Nothing imported: a.wav is silent.");
        report.waves = 48;
        report.patches = 1;
        assert_eq!(report.text(), "48 waveforms added. 1 patch added.");
        assert!(report.is_clean());
        report = Report {
            patches: 31,
            waiting: 33,
            missing: [7, 10].into(),
            ..Report::default()
        };
        assert_eq!(
            report.text(),
            "31 patches added. 33 patches were left out: they play waveforms 7 and 10, which are not \
             in your library. Import the waveforms first, then the patches again."
        );
        assert!(!report.is_clean());
        report = Report {
            failed: 1,
            trouble: Some("a.s6 is not a patch".to_string()),
            ..Report::default()
        };
        assert_eq!(report.text(), "Nothing imported: a.s6 is not a patch.");
        report.patches = 2;
        assert_eq!(
            report.text(),
            "2 patches added. 1 patch could not be imported: a.s6 is not a patch."
        );
        assert!(!report.is_clean());
    }
}
