//! Waveforms the player brings along: reading them from files, keeping them in a folder of their own,
//! and handing the chosen one to the audio thread.

use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicPtr, Ordering::AcqRel, Ordering::Acquire};
use std::sync::{Arc, RwLock};

use lovelysix_dsp::wavetable::{self, UserWave, TABLE_LEN};
use nih_plug::params::persist::PersistentField;
use serde::{Deserialize, Serialize};

/// Points in the longest file that still counts as a single cycle.
const LONGEST: usize = 16_384;
/// Files read from the library folder at most.
const MOST: usize = 2_048;

/// One cycle of 4096 points.
#[derive(Clone, Debug, PartialEq)]
pub struct Wave {
    pub name: String,
    /// The folder it came from, which is also the one it is kept in.
    pub pack: String,
    /// Fingerprint of the points. Presets find their wave by it, whatever its file is called.
    pub id: String,
    points: Vec<i16>,
}

impl Wave {
    /// Needs exactly 4096 points.
    pub fn new(name: &str, pack: &str, points: Vec<i16>) -> Option<Self> {
        (points.len() == TABLE_LEN).then(|| Self {
            name: name.to_string(),
            pack: pack.to_string(),
            id: fingerprint(&points),
            points,
        })
    }

    /// Reads a `.ws6` file (4096 raw 16-bit points) or a single-cycle `.wav` of any length.
    pub fn read(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        let points = if bytes.starts_with(b"RIFF") {
            read_wav(&bytes)?
        } else if bytes.len() == TABLE_LEN * 2 {
            words(&bytes).collect()
        } else {
            return Err("not a waveform".to_string());
        };
        if points.iter().all(|p| *p == points[0]) {
            return Err("silent".to_string());
        }
        let (name, pack) = titles(path);
        Self::new(&name, &pack, points).ok_or("not a waveform".to_string())
    }

    /// Builds the tables the oscillators read. Takes a millisecond or so.
    pub fn prepare(&self) -> Box<UserWave> {
        let cycle: Vec<f32> = self.points.iter().map(|p| *p as f32 / 32_768.0).collect();
        Box::new(UserWave::new(&cycle))
    }

    /// Value at a phase of `0..1`, for drawing.
    pub fn at(&self, phase: f32) -> f32 {
        let i = (phase.rem_euclid(1.0) * TABLE_LEN as f32) as usize;
        self.points[i % TABLE_LEN] as f32 / 32_768.0
    }

    fn to_wav(&self) -> Vec<u8> {
        let size = self.points.len() as u32 * 2;
        let rate = 48_000u32;
        let mut out = Vec::with_capacity(44 + size as usize);
        out.extend(b"RIFF");
        out.extend((36 + size).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        // One channel of 16-bit PCM.
        out.extend([1, 0, 1, 0]);
        out.extend(rate.to_le_bytes());
        out.extend((rate * 2).to_le_bytes());
        out.extend([2, 0, 16, 0]);
        out.extend(b"data");
        out.extend(size.to_le_bytes());
        out.extend(self.points.iter().flat_map(|p| p.to_le_bytes()));
        out
    }
}

/// Little-endian 16-bit numbers.
pub(crate) fn words(bytes: &[u8]) -> impl Iterator<Item = i16> + '_ {
    let pairs = bytes.as_chunks::<2>().0;
    pairs.iter().map(|b| i16::from_le_bytes(*b))
}

/// FNV-1a over the points.
pub fn fingerprint(points: &[i16]) -> String {
    let hash = points
        .iter()
        .flat_map(|p| p.to_le_bytes())
        .fold(0xCBF2_9CE4_8422_2325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3)
        });
    format!("{hash:016x}")
}

fn read_wav(bytes: &[u8]) -> Result<Vec<i16>, String> {
    let word = |at: usize| Some(u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]));
    let long = |at: usize| Some(word(at)? as usize | (word(at + 2)? as usize) << 16);
    let (mut format, mut data) = (None, None);
    let mut at = 12;
    while let (Some(name), Some(size)) = (bytes.get(at..at + 4), long(at + 4)) {
        let start = at + 8;
        match name {
            b"fmt " => {
                // The extensible format keeps the real one further on.
                let kind = match word(start) {
                    Some(0xFFFE) => word(start + 24),
                    kind => kind,
                };
                format = Some((kind, word(start + 2), word(start + 14)));
            }
            b"data" => data = bytes.get(start..(start + size).min(bytes.len())),
            _ => {}
        }
        at = start + size + size % 2;
    }
    let (Some((Some(kind), Some(channels), Some(bits))), Some(data)) = (format, data) else {
        return Err("damaged".to_string());
    };
    let step = channels.max(1) as usize * bits as usize / 8;
    if step == 0 {
        return Err("damaged".to_string());
    }
    let frames = data.chunks_exact(step);
    if !(8..=LONGEST).contains(&frames.len()) {
        return Err("a recording, not a single cycle".to_string());
    }
    // Only the first channel counts.
    let cycle: Vec<f32> = match (kind, bits) {
        (1, 16) => {
            let points: Vec<i16> = frames.map(|f| i16::from_le_bytes([f[0], f[1]])).collect();
            if points.len() == TABLE_LEN {
                return Ok(points);
            }
            points.iter().map(|p| *p as f32 / 32_768.0).collect()
        }
        (1, 8) => frames.map(|f| f[0] as f32 / 128.0 - 1.0).collect(),
        (1, 24) => frames
            .map(|f| (i32::from_le_bytes([0, f[0], f[1], f[2]])) as f32 / 2_147_483_648.0)
            .collect(),
        (1, 32) => frames
            .map(|f| i32::from_le_bytes([f[0], f[1], f[2], f[3]]) as f32 / 2_147_483_648.0)
            .collect(),
        (3, 32) => frames
            .map(|f| f32::from_le_bytes([f[0], f[1], f[2], f[3]]))
            .collect(),
        _ => return Err("an unusual kind of WAV".to_string()),
    };
    let cycle = wavetable::resample(&cycle);
    let peak = cycle.iter().fold(1.0e-9f32, |m, x| m.max(x.abs()));
    Ok(cycle
        .iter()
        .map(|x| (x / peak * 32_000.0).round() as i16)
        .collect())
}

/// Folder names that say nothing about what is inside.
const PLAIN: [&str; 9] = [
    "waveforms",
    "alt_waveforms",
    "waves",
    "wav",
    "downloads",
    "desktop",
    "documents",
    "music",
    "temp",
];

/// What to call a wave and its pack. `w7_Scooped_AG.ws6` becomes "07 Scooped".
fn titles(path: &Path) -> (String, String) {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let mut name = stem.trim_matches('_').to_string();
    if let Some((number, rest)) = numbered(&stem, 'w') {
        let rest = unsigned(rest).replace('_', " ");
        name = format!("{number:02} {rest}").trim().to_string();
        if rest.is_empty() {
            name = format!("Wave {number:02}");
        }
    }
    (name, pack(path, |_| false))
}

/// The closest folder around a file whose name says something. `skip` tells which others do not.
pub(crate) fn pack(path: &Path, skip: impl Fn(&str) -> bool) -> String {
    let pack = path
        .ancestors()
        .skip(1)
        .filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
        .find(|n| !PLAIN.contains(&n.to_lowercase().as_str()) && !skip(n));
    // Loose files lying in a home folder are nobody's pack.
    let home = dirs::home_dir().and_then(|h| Some(h.file_name()?.to_string_lossy().into_owned()));
    let pack = pack.filter(|p| Some(p) != home.as_ref());
    pack.unwrap_or_else(|| "Mine".to_string())
}

/// Splits `w12_Name` into 12 and `Name`.
pub(crate) fn numbered(stem: &str, letter: char) -> Option<(usize, &str)> {
    let rest = stem.strip_prefix(letter)?;
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let number = rest[..digits].parse().ok()?;
    let rest = &rest[digits..];
    (rest.is_empty() || rest.starts_with('_')).then(|| (number, rest.trim_matches('_')))
}

/// Drops the author's initials from the end of a name.
pub(crate) fn unsigned(name: &str) -> &str {
    match name.rsplit_once('_') {
        Some((name, by)) if by.len() == 2 && by.chars().all(|c| c.is_ascii_uppercase()) => name,
        _ => name,
    }
}

// ---- Library -----------------------------------------------------------------------------------

/// Where imported waves are kept: `LovelySix/waveforms` in the user's application data, unless the
/// environment variable `LOVELYSIX_WAVES` names another folder.
pub fn folder() -> Option<PathBuf> {
    if let Some(folder) = std::env::var_os("LOVELYSIX_WAVES").filter(|f| !f.is_empty()) {
        return Some(folder.into());
    }
    Some(dirs::data_dir()?.join("LovelySix").join("waveforms"))
}

/// Every wave in the library folder, pack by pack.
#[derive(Clone, Default)]
pub struct Library {
    pub waves: Vec<Arc<Wave>>,
}

impl Library {
    pub fn open() -> Self {
        let mut library = Self::default();
        if let Some(folder) = folder() {
            for path in files(&folder, MOST) {
                let Ok(mut wave) = Wave::read(&path) else {
                    continue;
                };
                wave.name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into();
                wave.pack = match path.parent() {
                    Some(p) if p != folder => p
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    _ => "Mine".to_string(),
                };
                library.waves.push(Arc::new(wave));
            }
            library.sort();
        }
        library
    }

    fn sort(&mut self) {
        let key = |w: &Arc<Wave>| (w.pack.to_lowercase(), w.name.to_lowercase());
        self.waves.sort_by_cached_key(key);
    }

    pub fn find(&self, id: &str) -> Option<&Arc<Wave>> {
        self.waves.iter().find(|w| w.id == id)
    }

    /// Stores a wave for good. Returns whether it was new.
    pub fn add(&mut self, wave: Wave) -> Result<bool, String> {
        if self.find(&wave.id).is_some() {
            return Ok(false);
        }
        let folder = folder().ok_or("no folder for application data")?;
        let pack = crate::preset::safe_name(&wave.pack).unwrap_or("Mine".to_string());
        let name = crate::preset::safe_name(&wave.name).unwrap_or("Wave".to_string());
        let folder = folder.join(&pack);
        fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        // Another wave may already have the name.
        let name = (1..)
            .map(|i| match i {
                1 => name.clone(),
                i => format!("{name} {i}"),
            })
            .find(|n| !folder.join(format!("{n}.wav")).exists())
            .unwrap_or(name);
        let path = folder.join(format!("{name}.wav"));
        crate::preset::write_whole(&path, &wave.to_wav())?;
        self.waves.push(Arc::new(Wave { name, pack, ..wave }));
        self.sort();
        Ok(true)
    }
}

/// Every file below a folder, in a stable order, giving up after a number of them.
pub(crate) fn files(folder: &Path, most: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![(folder.to_path_buf(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        let Ok(entries) = fs::read_dir(folder) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        entries.sort();
        for path in entries {
            if found.len() >= most {
                return found;
            }
            if !path.is_dir() {
                found.push(path);
            } else if depth < 8 {
                folders.push((path, depth + 1));
            }
        }
    }
    found
}

// ---- The chosen wave ---------------------------------------------------------------------------

/// The wave DDS 1 plays in its USER position.
///
/// Interface and host threads choose it. The audio thread picks the prepared tables up without
/// waiting for anybody, and gives the previous ones back so that they are freed elsewhere.
#[derive(Default)]
pub struct WaveSlot {
    chosen: RwLock<Option<Arc<Wave>>>,
    incoming: AtomicPtr<UserWave>,
    /// Every choice empties these and causes at most one more, so they cannot fill up.
    retired: [AtomicPtr<UserWave>; 4],
}

/// Frees tables that were parked in a slot.
fn free(wave: *mut UserWave) {
    if !wave.is_null() {
        // SAFETY: every pointer in a slot came from `Box::into_raw`, and swapping it out made this
        // thread its only owner.
        drop(unsafe { Box::from_raw(wave) });
    }
}

impl WaveSlot {
    pub fn chosen(&self) -> Option<Arc<Wave>> {
        self.chosen.read().ok()?.clone()
    }

    /// Changes the wave. Not for the audio thread.
    pub fn choose(&self, wave: Option<Arc<Wave>>) {
        let Ok(mut chosen) = self.chosen.write() else {
            return;
        };
        let id = |w: &Option<Arc<Wave>>| w.as_ref().map(|w| w.id.clone());
        if id(&chosen) != id(&wave) {
            let tables = wave.as_ref().map(|w| w.prepare()).unwrap_or_default();
            free(self.incoming.swap(Box::into_raw(tables), AcqRel));
        }
        for slot in &self.retired {
            free(slot.swap(null_mut(), AcqRel));
        }
        *chosen = wave;
    }

    /// Tables for a new engine. Not for the audio thread.
    pub fn prepare(&self) -> Box<UserWave> {
        self.chosen().map(|w| w.prepare()).unwrap_or_default()
    }

    /// The tables chosen since the last call. Real-time safe.
    pub fn take(&self) -> Option<Box<UserWave>> {
        if self.incoming.load(Acquire).is_null() {
            return None;
        }
        let wave = self.incoming.swap(null_mut(), AcqRel);
        // SAFETY: as in `free`.
        (!wave.is_null()).then(|| unsafe { Box::from_raw(wave) })
    }

    /// Takes back tables that are no longer played. Real-time safe.
    pub fn retire(&self, wave: Box<UserWave>) {
        let wave = Box::into_raw(wave);
        for slot in &self.retired {
            if slot
                .compare_exchange(null_mut(), wave, AcqRel, Acquire)
                .is_ok()
            {
                return;
            }
        }
        // Never happens. Losing 180 KB would still beat freeing memory here.
        debug_assert!(false, "nobody collects old waves");
    }
}

impl Drop for WaveSlot {
    fn drop(&mut self) {
        free(self.incoming.swap(null_mut(), AcqRel));
        for slot in &self.retired {
            free(slot.swap(null_mut(), AcqRel));
        }
    }
}

/// A wave as stored in projects, points included, so that a project opens on any computer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WaveData {
    name: String,
    #[serde(default)]
    pack: String,
    /// Four hexadecimal digits for each point.
    points: String,
}

impl WaveData {
    fn new(wave: &Wave) -> Self {
        let digits = wave.points.iter().map(|p| format!("{:04x}", *p as u16));
        Self {
            name: wave.name.clone(),
            pack: wave.pack.clone(),
            points: digits.collect(),
        }
    }

    fn read(&self) -> Option<Wave> {
        let digits = self.points.as_bytes().chunks(4);
        let points = digits.map(|d| {
            let text = std::str::from_utf8(d).ok()?;
            u16::from_str_radix(text, 16).ok().map(|p| p as i16)
        });
        Wave::new(&self.name, &self.pack, points.collect::<Option<_>>()?)
    }
}

/// Lets the host save the chosen wave with the project.
#[derive(Clone, Default)]
pub struct WaveStore(pub Arc<WaveSlot>);

impl<'a> PersistentField<'a, Option<WaveData>> for WaveStore {
    fn set(&self, new: Option<WaveData>) {
        self.0.choose(new.and_then(|d| d.read()).map(Arc::new));
    }

    fn map<F, R>(&self, f: F) -> R
    where
        F: Fn(&Option<WaveData>) -> R,
    {
        f(&self.0.chosen().map(|w| WaveData::new(&w)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(shift: i16) -> Vec<i16> {
        (0..TABLE_LEN as i16)
            .map(|i| (i - 2_048) * 15 + shift)
            .collect()
    }

    #[test]
    fn file_names_become_titles() {
        let titles = |p: &str| titles(&p.split('/').collect::<PathBuf>());
        let of = |name: &str, pack: &str| (name.to_string(), pack.to_string());
        assert_eq!(
            titles("Pack 2/alt_waveforms/w7_Scooped_AG.ws6"),
            of("07 Scooped", "Pack 2")
        );
        assert_eq!(titles("Pack 1/waveforms/w10_.ws6"), of("Wave 10", "Pack 1"));
        assert_eq!(titles("Pack/w1_Two_Words.ws6"), of("01 Two Words", "Pack"));
        assert_eq!(titles("Downloads/warm_pad.wav"), of("warm_pad", "Mine"));
    }

    #[test]
    fn wav_files_keep_every_point() {
        let wave = Wave::new("A", "B", ramp(3)).unwrap();
        assert_eq!(read_wav(&wave.to_wav()).unwrap(), wave.points);
    }

    #[test]
    fn short_and_strange_wavs_are_handled() {
        let mut wav = Wave::new("A", "B", ramp(0)).unwrap().to_wav();
        for cut in 0..60 {
            let _ = read_wav(&wav[..wav.len().min(cut)]);
        }
        // Keep 600 points of it.
        wav.truncate(44 + 1_200);
        wav[40..44].copy_from_slice(&1_200u32.to_le_bytes());
        assert_eq!(read_wav(&wav).unwrap().len(), TABLE_LEN);
        // A block size of nothing.
        wav[34] = 0;
        assert!(read_wav(&wav).is_err());
    }

    #[test]
    fn projects_carry_the_wave() {
        let store = WaveStore::default();
        let wave = Arc::new(Wave::new("A", "B", ramp(-7)).unwrap());
        store.0.choose(Some(wave.clone()));
        let json = store.map(|data| serde_json::to_string(data).unwrap());
        let other = WaveStore::default();
        other.set(serde_json::from_str(&json).unwrap());
        assert_eq!(other.0.chosen().unwrap(), wave);
        assert!(other.0.take().is_some());
        other.set(None);
        assert_eq!(other.0.chosen(), None);
    }

    #[test]
    fn waves_change_hands_while_playing() {
        let slot = WaveSlot::default();
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut playing = Box::<UserWave>::default();
                while !stop.load(Acquire) {
                    if let Some(new) = slot.take() {
                        slot.retire(std::mem::replace(&mut playing, new));
                    }
                    assert!(playing.table(0)[100].is_finite());
                }
            });
            for i in 0..60 {
                let wave = Wave::new("A", "B", ramp(i)).unwrap();
                slot.choose(Some(Arc::new(wave)));
            }
            stop.store(true, std::sync::atomic::Ordering::Release);
        });
        assert!(slot.chosen().is_some());
    }
}
