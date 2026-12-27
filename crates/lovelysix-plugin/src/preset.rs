//! JSON presets: 96 built in, plus whatever is in the user's preset folder.
//!
//! A preset lists only parameters; anything it leaves out loads at its default. Master volume, MPE,
//! oversampling and the voice count describe the setup rather than the sound, so presets never touch
//! them.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use lovelysix_dsp::matrix::{DEST_NAMES, SOURCE_NAMES};
use nih_plug::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::params::{SynthParams, Wave1};
use crate::sequence::SequenceData;
use crate::waves::Wave;

const FORMAT: &str = "lovelysix-preset";
const SETUP: [&str; 4] = ["volume", "mpe", "quality", "voice_count"];

/// One modulation matrix amount, by the names printed on the panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub from: String,
    pub to: String,
    pub amount: f32,
}

/// The imported wave a preset plays. The wave itself stays in the library.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaveRef {
    pub name: String,
    pub id: String,
}

impl WaveRef {
    pub fn of(wave: &Wave) -> Self {
        Self {
            name: wave.name.clone(),
            id: wave.id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub format: String,
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub notes: String,
    /// Switch positions by label, on/off as booleans, everything else as plain numbers.
    #[serde(default)]
    pub params: BTreeMap<String, Value>,
    #[serde(default)]
    pub matrix: Vec<Route>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<SequenceData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave: Option<WaveRef>,
    /// The collection an imported patch came with, which is also the folder it is kept in.
    #[serde(skip)]
    pub pack: String,
}

/// Turns a stored value into a normalized parameter value.
fn normalize(ptr: ParamPtr, value: &Value) -> Option<f32> {
    // SAFETY: every caller got `ptr` from a `SynthParams` it still borrows.
    let normalized = unsafe {
        match value {
            Value::Bool(on) => *on as u8 as f32,
            Value::Number(n) => ptr.preview_normalized(n.as_f64()? as f32),
            Value::String(label) => match ptr {
                ParamPtr::EnumParam(_) => {
                    // The parser also takes numbers and ignores case; insist on a real label.
                    let n = ptr.string_to_normalized_value(label)?;
                    if ptr.normalized_value_to_string(n, false) != *label {
                        return None;
                    }
                    n
                }
                _ => ptr.string_to_normalized_value(label)?,
            },
            _ => return None,
        }
    };
    (0.0..=1.0).contains(&normalized).then_some(normalized)
}

/// Rounds to what a person would type, so files stay readable.
fn tidy(x: f32) -> f64 {
    if x == 0.0 {
        return 0.0;
    }
    let digits = 5 - x.abs().log10().floor() as i32;
    let scale = 10f64.powi(digits.clamp(0, 8));
    (x as f64 * scale).round() / scale
}

impl Preset {
    /// An empty one: every control at its default.
    pub fn new(name: &str) -> Self {
        Self {
            format: FORMAT.to_string(),
            version: 1,
            name: name.to_string(),
            category: String::new(),
            author: String::new(),
            notes: String::new(),
            params: BTreeMap::new(),
            matrix: Vec::new(),
            sequence: None,
            wave: None,
            pack: String::new(),
        }
    }

    pub fn parse(json: &str) -> Result<Self, String> {
        let preset: Preset = serde_json::from_str(json).map_err(|e| e.to_string())?;
        if preset.format != FORMAT {
            return Err(format!("not a LovelySix preset: {}", preset.format));
        }
        if preset.version != 1 {
            return Err("made by a newer version of LovelySix".to_string());
        }
        Ok(preset)
    }

    pub fn to_json(&self) -> String {
        // Plain data with string keys always serializes.
        serde_json::to_string_pretty(self).unwrap_or_default() + "\n"
    }

    /// Records the current panel.
    pub fn capture(params: &SynthParams, name: &str) -> Self {
        let mut values = BTreeMap::new();
        for (id, ptr, _) in params.param_map() {
            if SETUP.contains(&id.as_str()) || id.starts_with("mx_") {
                continue;
            }
            // SAFETY: `params` outlives this loop.
            let value = unsafe {
                match ptr {
                    ParamPtr::BoolParam(_) => Value::Bool(ptr.unmodulated_plain_value() > 0.5),
                    ParamPtr::EnumParam(_) => Value::String(
                        ptr.normalized_value_to_string(ptr.unmodulated_normalized_value(), false),
                    ),
                    ParamPtr::IntParam(_) => Value::from(ptr.unmodulated_plain_value() as i64),
                    ParamPtr::FloatParam(_) => Value::from(tidy(ptr.unmodulated_plain_value())),
                }
            };
            values.insert(id, value);
        }
        let mut matrix = Vec::new();
        for (s, row) in params.matrix.cells.iter().enumerate() {
            for (d, cell) in row.iter().enumerate() {
                let amount = cell.unmodulated_plain_value();
                if amount.abs() > 1.0e-4 {
                    matrix.push(Route {
                        from: SOURCE_NAMES[s].to_string(),
                        to: DEST_NAMES[d].to_string(),
                        amount: (amount * 1.0e4).round() / 1.0e4,
                    });
                }
            }
        }
        let sequence = SequenceData::read(&params.sequence.0);
        let wave = match params.dds1.wave.value() {
            Wave1::User => params.wave.0.chosen(),
            _ => None,
        };
        Self {
            category: "User".to_string(),
            params: values,
            matrix,
            sequence: (!sequence.steps.is_empty()).then_some(sequence),
            wave: wave.map(|w| WaveRef::of(&w)),
            ..Self::new(name)
        }
    }

    /// Normalized values for every parameter this preset mentions, and a list of the entries that
    /// make no sense to this version.
    pub fn values(&self, params: &SynthParams) -> (HashMap<ParamPtr, f32>, Vec<String>) {
        let ids: HashMap<String, ParamPtr> = params
            .param_map()
            .into_iter()
            .filter(|(id, _, _)| !SETUP.contains(&id.as_str()) && !id.starts_with("mx_"))
            .map(|(id, ptr, _)| (id, ptr))
            .collect();
        let (mut values, mut problems) = (HashMap::new(), Vec::new());
        for (id, value) in &self.params {
            let Some(ptr) = ids.get(id) else {
                problems.push(format!("unknown parameter {id}"));
                continue;
            };
            match normalize(*ptr, value) {
                Some(n) => {
                    values.insert(*ptr, n);
                }
                None => problems.push(format!("{id} cannot be {value}")),
            }
        }
        for route in &self.matrix {
            let source = SOURCE_NAMES.iter().position(|n| *n == route.from);
            let dest = DEST_NAMES.iter().position(|n| *n == route.to);
            match (source, dest) {
                (Some(s), Some(d)) if route.amount.abs() <= 1.0 => {
                    let cell = &params.matrix.cells[s][d];
                    values.insert(cell.as_ptr(), cell.preview_normalized(route.amount));
                }
                _ => problems.push(format!("bad route {} > {}", route.from, route.to)),
            }
        }
        (values, problems)
    }

    /// Moves every control to this preset, telling the host about each one that changes, and
    /// replaces the step pattern and the imported wave. A preset without one leaves it empty.
    ///
    /// `wave` is the one the preset refers to, if it does.
    pub fn load(&self, params: &SynthParams, wave: Option<Arc<Wave>>, host: &dyn GuiContext) {
        params.wave.0.choose(wave);
        let (values, problems) = self.values(params);
        for problem in problems {
            nih_log!("Preset {}: {problem}", self.name);
        }
        for (id, ptr, _) in params.param_map() {
            if SETUP.contains(&id.as_str()) {
                continue;
            }
            // SAFETY: `params` is the plugin's own parameter object, which `host` also knows.
            unsafe {
                let default = ptr.default_normalized_value();
                let goal = values.get(&ptr).copied().unwrap_or(default);
                if (ptr.unmodulated_normalized_value() - goal).abs() > 1.0e-6 {
                    host.raw_begin_set_parameter(ptr);
                    host.raw_set_parameter_normalized(ptr, goal);
                    host.raw_end_set_parameter(ptr);
                }
            }
        }
        let pattern = &params.sequence.0;
        pattern.set_recording(false);
        match &self.sequence {
            Some(sequence) => sequence.write(pattern),
            None => pattern.clear(),
        }
        if let Ok(mut name) = params.preset_name.write() {
            name.clone_from(&self.name);
        }
    }
}

macro_rules! presets {
    ($($file:literal)+) => { [$(include_str!(concat!("../presets/", $file, ".json"))),+] };
}

/// The built-in presets in banks of sixteen, best first within each release: A to C, then D to F.
pub const FACTORY: [&str; 96] = presets![
    // Bank A
    "wide-open-sky"
    "glass-tide"
    "northern-lamp"
    "velvet-tines"
    "clockwork-garden"
    "two-rooms"
    "legato-ribbon"
    "late-quartet"
    "rain-on-glass"
    "choir-of-sixes"
    "night-bus"
    "harbor-brass"
    "round-bass"
    "cathedral-fog"
    "linear-bells"
    "drawbar-chapel"
    // Bank B
    "opposite-weather"
    "super-lead"
    "polar-arp"
    "felt-hammer"
    "slow-lantern"
    "frozen-violins"
    "wide-load"
    "undertow"
    "music-box-moon"
    "paper-kite"
    "slow-signal"
    "copper-parade"
    "nylon-ghost"
    "paper-lungs"
    "rubber-circuit"
    "reed-cabinet"
    // Bank C
    "copper-strings"
    "deep-floor"
    "torn-sync"
    "iron-lotus"
    "far-machinery"
    "hollow-blade"
    "loose-gears"
    "growl-cellar"
    "breathing-machine"
    "pulse-runner"
    "ring-foundry"
    "radio-snow"
    "silk-horizon"
    "velvet-orbit"
    "moth-light"
    "low-tide-bells"
    // Bank D
    "aurora-drift"
    "long-drive-home"
    "amber-room"
    "slow-bloom"
    "night-singer"
    "winter-strings"
    "firefly-field"
    "weightless"
    "water-clock"
    "distant-horns"
    "basement-sun"
    "midnight-chapel"
    "deep-current"
    "snow-globe"
    "golden-section"
    "halo"
    // Bank E
    "glass-stairs"
    "velour"
    "silver-thread"
    "kite-strings"
    "low-cloud"
    "moon-train"
    "frost-bells"
    "elastic-floor"
    "ember-field"
    "ivory-weather"
    "cloud-organ"
    "comet-tail"
    "whale-road"
    "tide-table"
    "harp-of-wires"
    "temple-bowl"
    // Bank F
    "orbit-line"
    "wintering"
    "cassette-keys"
    "soft-fanfare"
    "slow-tar"
    "thumb-piano"
    "satellite-garden"
    "glass-flute"
    "paper-planes"
    "granite"
    "attic-wind"
    "lonely-satellite"
    "paper-bells"
    "sub-station"
    "quiet-engine"
    "dust-motes"
];

pub fn factory() -> Vec<Preset> {
    FACTORY
        .iter()
        .filter_map(|json| Preset::parse(json).ok())
        .collect()
}

/// Where the user's own presets live: `Documents/LovelySix/Presets`, unless the environment variable
/// `LOVELYSIX_PRESETS` names another folder.
pub fn user_folder() -> Option<PathBuf> {
    if let Some(folder) = std::env::var_os("LOVELYSIX_PRESETS").filter(|f| !f.is_empty()) {
        return Some(folder.into());
    }
    Some(dirs::document_dir()?.join("LovelySix").join("Presets"))
}

/// What a folder holds, in no particular order.
fn entries(folder: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|f| f.path()).collect()
}

fn read_folder(folder: &Path) -> Vec<Preset> {
    entries(folder)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| Preset::parse(&std::fs::read_to_string(&p).ok()?).ok())
        .collect()
}

/// Reads every valid preset in the user's folder, by name.
pub fn user() -> Vec<Preset> {
    let mut presets = user_folder().map_or(Vec::new(), |f| read_folder(&f));
    presets.sort_by_key(|p| p.name.to_lowercase());
    presets
}

/// Where patches from other machines end up.
fn imported_folder() -> Option<PathBuf> {
    Some(user_folder()?.join("Imported"))
}

/// Reads the imported patches, collection by collection. There may be any number of them.
pub fn imported() -> Vec<Preset> {
    let Some(folder) = imported_folder() else {
        return Vec::new();
    };
    // Versions up to 0.2.0 knew no collections and named the button a patch had on its machine.
    let mut presets = read_folder(&folder);
    for preset in &mut presets {
        if let Some(rest) = preset.notes.strip_prefix("Converted from Super 6 patch ") {
            if let Some((_, rest)) = rest.split_once('.') {
                preset.notes = format!("Converted from a Super 6 patch.{rest}");
            }
        }
    }
    for path in entries(&folder).into_iter().filter(|p| p.is_dir()) {
        let pack = path.file_name().unwrap_or_default().to_string_lossy();
        presets.extend(read_folder(&path).into_iter().map(|preset| Preset {
            pack: pack.to_string(),
            ..preset
        }));
    }
    let key = |p: &Preset| {
        (
            p.pack.is_empty(),
            p.pack.to_lowercase(),
            p.name.to_lowercase(),
        )
    };
    presets.sort_by_key(key);
    presets
}

/// Stores a converted patch, replacing one of the same collection and name. `earlier` is the file
/// that versions up to 0.2.0 made of the same patch, which goes away.
pub fn save_imported(preset: &Preset, earlier: &str) -> Result<PathBuf, String> {
    let root = imported_folder().ok_or("no Documents folder")?;
    let pack = safe_name(&preset.pack).unwrap_or("Mine".to_string());
    let path = store(preset, &root.join(pack), &preset.name)?;
    if let Some(earlier) = safe_name(earlier) {
        // Usually there is none.
        let _ = std::fs::remove_file(root.join(format!("{earlier}.json")));
    }
    Ok(path)
}

/// A file or folder name Windows accepts, or `None` if nothing usable is left.
pub(crate) fn safe_name(name: &str) -> Option<String> {
    let kept: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    let kept = kept.trim().trim_matches('-').to_string();
    let reserved = ["con", "prn", "aux", "nul"].contains(&kept.to_lowercase().as_str());
    (!kept.is_empty() && !reserved).then_some(kept)
}

/// Saves to the user's folder, replacing a preset of the same name.
pub fn save(preset: &Preset) -> Result<PathBuf, String> {
    let folder = user_folder().ok_or("no Documents folder")?;
    store(preset, &folder, &preset.name)
}

fn store(preset: &Preset, folder: &Path, name: &str) -> Result<PathBuf, String> {
    let name = safe_name(name).ok_or("the name needs letters or numbers")?;
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let path = folder.join(format!("{name}.json"));
    write_whole(&path, preset.to_json().as_bytes())?;
    Ok(path)
}

/// Writes beside the target first, so a full disk cannot destroy the old version.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let part = path.with_extension("part");
    std::fs::write(&part, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&part, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::Preview;

    #[test]
    fn factory_presets_are_valid_and_distinct() {
        let params = SynthParams::default();
        let mut names = Vec::new();
        for json in FACTORY {
            let preset = Preset::parse(json).unwrap_or_else(|e| panic!("{e}\n{json}"));
            let (values, problems) = preset.values(&params);
            assert!(problems.is_empty(), "{}: {problems:?}", preset.name);
            assert!(values.len() > 5, "{} is nearly empty", preset.name);
            assert!(!preset.category.is_empty() && !preset.notes.is_empty());
            // Not everybody has the same waves.
            assert!(preset.wave.is_none(), "{} needs a wave", preset.name);
            let engine = params.engine(&Preview(&values));
            assert!(!engine.seq.hold, "{} would play by itself", preset.name);
            assert!(!names.contains(&preset.name), "{} twice", preset.name);
            names.push(preset.name);
        }
    }

    #[test]
    fn capture_and_reload_agree() {
        let params = SynthParams::default();
        params.sequence.0.set_length(7);
        let preset = Preset::capture(&params, "Init");
        let again = Preset::parse(&preset.to_json()).unwrap();
        assert_eq!(preset, again);
        let (values, problems) = again.values(&params);
        assert!(problems.is_empty(), "{problems:?}");
        // Every parameter at its default must come back as its default.
        for (ptr, n) in values {
            let default = unsafe { ptr.default_normalized_value() };
            let name = unsafe { ptr.name().to_string() };
            assert!((n - default).abs() < 1.0e-4, "{name}: {n} for {default}");
        }
    }

    #[test]
    fn nonsense_is_reported_not_loaded() {
        let params = SynthParams::default();
        let mut preset = Preset::capture(&params, "Bad");
        preset.params.clear();
        for (id, value) in [
            ("no_such_thing", Value::from(1)),
            ("dds1_wave", Value::from("SAWISH")),
            ("vcf_cutoff", Value::from(1.0e9)),
            ("vcf_res", Value::Null),
            ("volume", Value::from(1.0)),
        ] {
            preset.params.insert(id.to_string(), value);
        }
        let (values, problems) = preset.values(&params);
        assert!(problems.len() >= 4, "{problems:?}");
        assert!(values.values().all(|n| (0.0..=1.0).contains(n)));
        assert!(Preset::parse("{\"format\":\"other\"}").is_err());
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(safe_name("Pad: 1/2").as_deref(), Some("Pad- 1-2"));
        assert_eq!(safe_name("../../x").as_deref(), Some("x"));
        assert_eq!(safe_name(" .. "), None);
        assert_eq!(safe_name("NUL"), None);
    }
}
