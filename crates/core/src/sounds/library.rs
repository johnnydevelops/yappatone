//! The soundboard's library: what sounds exist, their settings, and where their files are.
//!
//! Files live in one folder (`files/`), named by id; `library.json` holds everything else.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use serde::{Deserialize, Serialize};

use super::SoundData;
use super::decode::{self, Decoded};
use crate::engine::PlayMode;

pub const DEFAULT_TABS: [&str; 2] = ["Main", "Clips"];
/// The tab saved clips go to.
pub const CLIPS_TAB: &str = "Clips";
/// Points stored per sound for its waveform thumbnail.
pub const PEAK_POINTS: usize = 96;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundEntry {
    pub id: String,
    pub name: String,
    /// File name inside the library's files folder.
    pub file: String,
    pub tab: String,
    pub color: u8,
    pub volume_db: f32,
    pub speed: f32,
    pub mode: PlayMode,
    pub looping: bool,
    pub to_mic: bool,
    pub to_me: bool,
    pub hotkey: Option<String>,
    /// Phrases that play this sound when said (voice commands).
    pub triggers: Vec<String>,
    /// Trim in seconds; `trim_end` 0 = to the end.
    pub trim_start: f32,
    pub trim_end: f32,
    // Cached facts about the file.
    pub duration: f32,
    pub format: String,
    pub bytes: u64,
    pub lufs: Option<f32>,
    /// Waveform thumbnail, 0..255.
    pub peaks: Vec<u8>,
    /// For sounds from a synced folder: the user's own file (never changed by Yappatone).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external: Option<PathBuf>,
    /// Size and modification time of the external file when it was last read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stamp: Option<(u64, u64)>,
    /// Whether duration, waveform and loudness have been read (synced-folder sounds appear
    /// before they are).
    #[serde(default = "yes")]
    pub analysed: bool,
    /// When it was added (seconds since 1970; 0 for sounds from before this was recorded).
    #[serde(default)]
    pub added: u64,
}

/// Seconds since 1970, for [`SoundEntry::added`].
pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn yes() -> bool {
    true
}

/// What reading a file tells us, without keeping its audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    pub duration: f32,
    pub format: String,
    pub bytes: u64,
    pub lufs: Option<f32>,
    pub peaks: Vec<u8>,
}

/// Files above this size only get their duration read (no waveform or loudness).
const FULL_ANALYSIS_MAX_BYTES: u64 = 48 * 1024 * 1024;

/// Read a file's duration, waveform and loudness. Large files only get the duration.
pub fn analyse_file(path: &Path) -> anyhow::Result<Analysis> {
    let bytes = fs::metadata(path)?.len();
    if bytes > FULL_ANALYSIS_MAX_BYTES {
        let (duration, format) = decode::probe(path)?;
        return Ok(Analysis { duration: duration.unwrap_or(0.0), format, bytes, lufs: None, peaks: Vec::new() });
    }
    // The file's own rate: no resampling needed just to look at it.
    let d = decode::decode_file(path, None)?;
    Ok(Analysis {
        duration: d.data.duration_secs(),
        format: d.format.clone(),
        bytes,
        lufs: d.data.loudness_lufs(),
        peaks: d.data.peaks(PEAK_POINTS).iter().map(|p| (p.clamp(0.0, 1.0) * 255.0).round() as u8).collect(),
    })
}

impl Default for SoundEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            file: String::new(),
            tab: DEFAULT_TABS[0].into(),
            color: 0,
            volume_db: 0.0,
            speed: 1.0,
            mode: PlayMode::Restart,
            looping: false,
            to_mic: true,
            to_me: true,
            hotkey: None,
            triggers: Vec::new(),
            trim_start: 0.0,
            trim_end: 0.0,
            duration: 0.0,
            format: String::new(),
            bytes: 0,
            lufs: None,
            peaks: Vec::new(),
            external: None,
            stamp: None,
            analysed: true,
            added: 0,
        }
    }
}

impl SoundEntry {
    /// A stable number for the audio engine, derived from the id.
    pub fn key(&self) -> u64 {
        key_of(&self.id)
    }

    /// Take in what [`analyse_file`] found.
    pub fn apply(&mut self, a: Analysis) {
        self.duration = a.duration;
        self.format = a.format;
        self.bytes = a.bytes;
        self.lufs = a.lufs;
        self.peaks = a.peaks;
        self.analysed = true;
    }

    /// Refresh the cached facts from decoded audio.
    pub fn analyse(&mut self, decoded: &Decoded, bytes: u64) {
        let d = &decoded.data;
        self.duration = d.duration_secs();
        self.format = decoded.format.clone();
        self.bytes = bytes;
        self.lufs = d.loudness_lufs();
        self.peaks = d.peaks(PEAK_POINTS).iter().map(|p| (p.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
    }

    /// Trim in frames of audio at `rate`.
    pub fn trim_frames(&self, rate: u32, len: usize) -> (usize, usize) {
        let start = ((self.trim_start.max(0.0) * rate as f32) as usize).min(len);
        let end = if self.trim_end <= 0.0 { len } else { ((self.trim_end * rate as f32) as usize).min(len) };
        (start, end.max(start))
    }
}

/// FNV-1a: tiny, stable across runs and platforms.
pub fn key_of(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A folder whose audio files are shown, and kept up to date, as one tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncedFolder {
    pub tab: String,
    pub path: PathBuf,
}

/// What a synced folder needs: files to read, sounds to drop.
#[derive(Debug, Default, PartialEq)]
pub struct SyncPlan {
    /// New files (no sound yet).
    pub add: Vec<PathBuf>,
    /// Sounds whose file changed: (sound id, file).
    pub reload: Vec<(String, PathBuf)>,
    /// Sounds whose file is gone.
    pub remove: Vec<String>,
}

/// Size and modification time (seconds), to notice changed files.
pub fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let m = fs::metadata(path).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some((m.len(), t))
}

/// Audio files directly in `dir` (not in subfolders), sorted.
pub fn scan_folder(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| !p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.')))
        .filter(|p| p.extension().and_then(|x| x.to_str()).is_some_and(|x| decode::AUDIO_EXTENSIONS.contains(&x.to_ascii_lowercase().as_str())))
        .filter(|p| p.is_file())
        .collect();
    out.sort();
    out
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub tabs: Vec<String>,
    pub sounds: Vec<SoundEntry>,
    /// Folders shown as tabs and kept in sync.
    pub folders: Vec<SyncedFolder>,
    #[serde(skip)]
    pub root: PathBuf,
}

impl Default for Library {
    fn default() -> Self {
        Self { tabs: DEFAULT_TABS.iter().map(|s| s.to_string()).collect(), sounds: Vec::new(), folders: Vec::new(), root: PathBuf::new() }
    }
}

impl Library {
    /// Load `root/library.json` (or start empty).
    pub fn open(root: &Path) -> Self {
        let mut lib: Library = fs::read_to_string(root.join("library.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).map_err(|e| log::warn!("library.json: {e}")).ok())
            .unwrap_or_default();
        lib.root = root.to_path_buf();
        for t in DEFAULT_TABS {
            if !lib.tabs.iter().any(|x| x == t) {
                lib.tabs.push(t.into());
            }
        }
        lib
    }

    pub fn save(&self) -> anyhow::Result<()> {
        fs::create_dir_all(&self.root)?;
        let tmp = self.root.join("library.json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(tmp, self.root.join("library.json"))?;
        Ok(())
    }

    pub fn files_dir(&self) -> PathBuf {
        self.root.join("files")
    }

    pub fn path_of(&self, e: &SoundEntry) -> PathBuf {
        e.external.clone().unwrap_or_else(|| self.files_dir().join(&e.file))
    }

    /// The synced folder behind a tab, if it is one.
    pub fn folder_of_tab(&self, tab: &str) -> Option<&SyncedFolder> {
        self.folders.iter().find(|f| f.tab == tab)
    }

    /// Start syncing `dir` as a new tab (named after the folder). Returns the tab name.
    pub fn add_folder(&mut self, dir: &Path) -> anyhow::Result<String> {
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        if let Some(f) = self.folders.iter().find(|f| f.path == dir) {
            return Ok(f.tab.clone());
        }
        if !dir.is_dir() {
            anyhow::bail!("{} isn't a folder", dir.display());
        }
        let base = dir.file_name().and_then(|n| n.to_str()).unwrap_or("Folder").to_string();
        let tab = if self.tabs.contains(&base) { (2..).map(|n| format!("{base} {n}")).find(|t| !self.tabs.contains(t)).unwrap() } else { base };
        self.tabs.push(tab.clone());
        self.folders.push(SyncedFolder { tab: tab.clone(), path: dir });
        Ok(tab)
    }

    /// Stop syncing a folder tab: its sounds and the tab go away; the files stay.
    pub fn remove_folder(&mut self, tab: &str) {
        self.folders.retain(|f| f.tab != tab);
        self.sounds.retain(|s| !(s.tab == tab && s.external.is_some()));
        self.tabs.retain(|t| t != tab);
    }

    /// Compare a synced folder with its tab.
    pub fn sync_plan(&self, folder: &SyncedFolder) -> SyncPlan {
        let files = scan_folder(&folder.path);
        let mut plan = SyncPlan::default();
        for e in self.sounds.iter().filter(|s| s.tab == folder.tab) {
            let Some(path) = &e.external else { continue };
            if !files.contains(path) {
                plan.remove.push(e.id.clone());
            } else if file_stamp(path) != e.stamp {
                plan.reload.push((e.id.clone(), path.clone()));
            }
        }
        for f in files {
            if !self.sounds.iter().any(|s| s.external.as_ref() == Some(&f)) {
                plan.add.push(f);
            }
        }
        plan
    }

    /// Add a sound for a file in a synced folder right away, from its name alone; its
    /// duration and waveform are filled in later (see [`analyse_file`]).
    pub fn add_external_stub(&mut self, path: &Path, tab: &str) -> SoundEntry {
        let id = uuid::Uuid::new_v4().to_string();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("audio").to_ascii_lowercase();
        let e = SoundEntry {
            file: format!("{id}.{ext}"),
            id,
            name: path.file_stem().and_then(|s| s.to_str()).unwrap_or("Sound").replace(['_', '-'], " "),
            tab: tab.into(),
            color: (self.sounds.len() % 8) as u8,
            format: ext,
            bytes: fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            external: Some(path.to_path_buf()),
            stamp: file_stamp(path),
            analysed: false,
            added: now_secs(),
            ..Default::default()
        };
        self.sounds.push(e.clone());
        e
    }

    /// Add (or refresh) a sound for a file in a synced folder.
    pub fn upsert_external(&mut self, path: &Path, tab: &str, decoded: &Decoded) -> SoundEntry {
        let bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if let Some(e) = self.sounds.iter_mut().find(|s| s.external.as_deref() == Some(path)) {
            e.analyse(decoded, bytes);
            e.stamp = file_stamp(path);
            return e.clone();
        }
        let id = uuid::Uuid::new_v4().to_string();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("audio").to_ascii_lowercase();
        let mut e = SoundEntry {
            file: format!("{id}.{ext}"),
            id,
            name: path.file_stem().and_then(|s| s.to_str()).unwrap_or("Sound").replace(['_', '-'], " "),
            tab: tab.into(),
            color: (self.sounds.len() % 8) as u8,
            external: Some(path.to_path_buf()),
            stamp: file_stamp(path),
            ..Default::default()
        };
        e.analyse(decoded, bytes);
        self.sounds.push(e.clone());
        e
    }

    pub fn get(&self, id: &str) -> Option<&SoundEntry> {
        self.sounds.iter().find(|s| s.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut SoundEntry> {
        self.sounds.iter_mut().find(|s| s.id == id)
    }

    /// Find by id or (case-insensitive) name, for commands and scripts.
    pub fn find(&self, id_or_name: &str) -> Option<&SoundEntry> {
        self.get(id_or_name).or_else(|| self.sounds.iter().find(|s| s.name.eq_ignore_ascii_case(id_or_name)))
    }

    /// Copy `src` into the library and add it to `tab`. Returns the new entry and its audio.
    pub fn import(&mut self, src: &Path, tab: &str, rate: u32) -> anyhow::Result<(SoundEntry, SoundData)> {
        let decoded = decode::decode_file(src, Some(rate)).with_context(|| format!("reading {}", src.display()))?;
        let entry = self.import_decoded(src, tab, &decoded)?;
        Ok((entry, decoded.data))
    }

    /// Like [`import`](Self::import) for a file already decoded (e.g. on a worker thread).
    pub fn import_decoded(&mut self, src: &Path, tab: &str, decoded: &Decoded) -> anyhow::Result<SoundEntry> {
        let id = uuid::Uuid::new_v4().to_string();
        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("audio").to_ascii_lowercase();
        let file = format!("{id}.{ext}");
        fs::create_dir_all(self.files_dir())?;
        fs::copy(src, self.files_dir().join(&file))?;
        let name = src.file_stem().and_then(|s| s.to_str()).unwrap_or("Sound").replace(['_', '-'], " ");
        self.add_entry(id, name, file, tab, decoded)
    }

    /// Save generated audio (clips, TTS) as a WAV in the library.
    pub fn add_audio(&mut self, name: &str, data: &SoundData, tab: &str) -> anyhow::Result<SoundEntry> {
        let id = uuid::Uuid::new_v4().to_string();
        let file = format!("{id}.wav");
        fs::create_dir_all(self.files_dir())?;
        data.write_wav(&self.files_dir().join(&file))?;
        let decoded = Decoded { data: data.clone(), format: "wav".into(), source_channels: 2, source_rate: data.sample_rate };
        self.add_entry(id, name.to_string(), file, tab, &decoded)
    }

    fn add_entry(&mut self, id: String, name: String, file: String, tab: &str, decoded: &Decoded) -> anyhow::Result<SoundEntry> {
        let bytes = fs::metadata(self.files_dir().join(&file)).map(|m| m.len()).unwrap_or(0);
        let mut e = SoundEntry {
            id,
            name,
            file,
            tab: tab.into(),
            color: (self.sounds.len() % 8) as u8,
            added: now_secs(),
            ..Default::default()
        };
        e.analyse(decoded, bytes);
        if !self.tabs.iter().any(|t| t == tab) {
            self.tabs.push(tab.into());
        }
        self.sounds.push(e.clone());
        Ok(e)
    }

    /// Replace the audio of a sound (after editing), keeping its settings.
    pub fn replace_audio(&mut self, id: &str, data: &SoundData) -> anyhow::Result<()> {
        let files = self.files_dir();
        let e = self.get_mut(id).ok_or_else(|| anyhow!("no such sound"))?;
        if e.external.is_some() {
            anyhow::bail!("files in synced folders can't be overwritten. Save a copy instead.");
        }
        let old = files.join(&e.file);
        e.file = format!("{}.wav", e.id);
        let path = files.join(&e.file);
        data.write_wav(&path)?;
        if old != path {
            let _ = fs::remove_file(old);
        }
        let decoded = Decoded { data: data.clone(), format: "wav".into(), source_channels: 2, source_rate: data.sample_rate };
        let bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        e.analyse(&decoded, bytes);
        e.trim_start = 0.0;
        e.trim_end = 0.0;
        Ok(())
    }

    /// Copy a sound (and its file) under a new id.
    pub fn duplicate(&mut self, id: &str) -> anyhow::Result<SoundEntry> {
        let src = self.get(id).ok_or_else(|| anyhow!("no such sound"))?.clone();
        let new_id = uuid::Uuid::new_v4().to_string();
        let ext = Path::new(&src.file).extension().and_then(|e| e.to_str()).unwrap_or("wav");
        let file = format!("{new_id}.{ext}");
        fs::create_dir_all(self.files_dir())?;
        fs::copy(self.path_of(&src), self.files_dir().join(&file))?;
        let mut e = SoundEntry { id: new_id, file, name: format!("{} copy", src.name), added: now_secs(), ..src };
        e.hotkey = None;
        if e.external.take().is_some() {
            // A copy of a folder sound is an ordinary sound; it goes to the first tab.
            e.stamp = None;
            e.tab = self.tabs.first().cloned().unwrap_or_else(|| DEFAULT_TABS[0].into());
        }
        let pos = self.sounds.iter().position(|s| s.id == id).map(|p| p + 1).unwrap_or(self.sounds.len());
        self.sounds.insert(pos, e.clone());
        Ok(e)
    }

    pub fn remove(&mut self, id: &str) {
        if let Some(pos) = self.sounds.iter().position(|s| s.id == id) {
            let e = self.sounds.remove(pos);
            // Never delete the user's own files from synced folders.
            if e.external.is_none() {
                let _ = fs::remove_file(self.files_dir().join(e.file));
            }
        }
    }

    /// Export sounds as a zip: `pack.json` plus their files.
    pub fn export_zip(&self, ids: &[String], dest: &Path) -> anyhow::Result<()> {
        let file = fs::File::create(dest)?;
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        let entries: Vec<&SoundEntry> = self.sounds.iter().filter(|s| ids.contains(&s.id)).collect();
        for e in &entries {
            zip.start_file(format!("files/{}", e.file), opts)?;
            let mut f = fs::File::open(self.path_of(e))?;
            std::io::copy(&mut f, &mut zip)?;
        }
        zip.start_file("pack.json", opts)?;
        let plain: Vec<SoundEntry> = entries.iter().map(|e| SoundEntry { external: None, stamp: None, ..(*e).clone() }).collect();
        zip.write_all(&serde_json::to_vec_pretty(&plain)?)?;
        zip.finish()?;
        Ok(())
    }

    /// Import a zip made by [`export_zip`](Self::export_zip) into `tab`. Returns the new entries.
    pub fn import_zip(&mut self, src: &Path, tab: &str) -> anyhow::Result<Vec<SoundEntry>> {
        let mut zip = zip::ZipArchive::new(fs::File::open(src)?)?;
        let mut manifest = String::new();
        zip.by_name("pack.json").context("not a Yappatone sound pack (no pack.json)")?.read_to_string(&mut manifest)?;
        let entries: Vec<SoundEntry> = serde_json::from_str(&manifest)?;
        fs::create_dir_all(self.files_dir())?;
        let mut added = Vec::new();
        for mut e in entries {
            // Only take plain file names from the pack, never paths.
            let Some(name) = Path::new(&e.file).file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
            let Ok(mut zf) = zip.by_name(&format!("files/{name}")) else { continue };
            let new_id = uuid::Uuid::new_v4().to_string();
            let ext = Path::new(&name).extension().and_then(|x| x.to_str()).unwrap_or("wav").to_string();
            e.id = new_id.clone();
            e.file = format!("{new_id}.{ext}");
            e.tab = tab.into();
            e.hotkey = None;
            e.added = now_secs();
            let mut out = fs::File::create(self.files_dir().join(&e.file))?;
            std::io::copy(&mut zf, &mut out)?;
            self.sounds.push(e.clone());
            added.push(e);
        }
        if !self.tabs.iter().any(|t| t == tab) {
            self.tabs.push(tab.into());
        }
        Ok(added)
    }

    /// Decode a sound's file at `rate`.
    pub fn load_audio(&self, e: &SoundEntry, rate: u32) -> anyhow::Result<SoundData> {
        Ok(decode::decode_file(&self.path_of(e), Some(rate))?.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(path: &Path, secs: f32) {
        let n = (secs * 44_100.0) as usize;
        let mono: Vec<f32> = (0..n).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
        SoundData::from_interleaved(&mono, 1, 44_100).write_wav(path).unwrap();
    }

    #[test]
    fn import_duplicate_zip_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("air_horn.wav");
        tone(&src, 0.5);
        let mut lib = Library::open(&dir.path().join("lib"));
        let (e, data) = lib.import(&src, "Main", 48_000).unwrap();
        assert_eq!(e.name, "air horn");
        assert_eq!(data.sample_rate, 48_000);
        assert!((e.duration - 0.5).abs() < 0.01);
        assert_eq!(e.peaks.len(), PEAK_POINTS);
        let copy = lib.duplicate(&e.id).unwrap();
        assert_ne!(copy.id, e.id);
        lib.save().unwrap();

        let reopened = Library::open(&dir.path().join("lib"));
        assert_eq!(reopened.sounds.len(), 2);

        let zip_path = dir.path().join("pack.zip");
        lib.export_zip(std::slice::from_ref(&e.id), &zip_path).unwrap();
        let mut other = Library::open(&dir.path().join("other"));
        let added = other.import_zip(&zip_path, "Imported").unwrap();
        assert_eq!(added.len(), 1);
        assert!(other.path_of(&added[0]).exists());
        assert!(other.tabs.contains(&"Imported".to_string()));
        let audio = other.load_audio(&added[0], 48_000).unwrap();
        assert!(audio.len_frames() > 20_000);
    }

    #[test]
    fn synced_folder_follows_files() {
        let dir = tempfile::tempdir().unwrap();
        let music = dir.path().join("My Sounds");
        fs::create_dir_all(music.join("sub")).unwrap();
        tone(&music.join("a.wav"), 0.2);
        tone(&music.join("b.wav"), 0.2);
        // Subfolders and non-audio files are left out.
        tone(&music.join("sub/c.wav"), 0.2);
        fs::write(music.join("notes.txt"), "not audio").unwrap();
        fs::write(music.join("clip.mp4"), "video").unwrap();
        let mut lib = Library::open(&dir.path().join("lib"));
        let tab = lib.add_folder(&music).unwrap();
        assert_eq!(tab, "My Sounds");
        let folder = lib.folders[0].clone();
        let plan = lib.sync_plan(&folder);
        assert_eq!(plan.add.len(), 2);
        for p in &plan.add {
            let e = lib.add_external_stub(p, &tab);
            assert!(!e.analysed);
            let a = analyse_file(p).unwrap();
            assert!((a.duration - 0.2).abs() < 0.01 && a.peaks.len() == PEAK_POINTS);
            lib.get_mut(&e.id).unwrap().apply(a);
        }
        assert_eq!(lib.sync_plan(&folder), SyncPlan::default());
        // Deleting in Yappatone never deletes the file.
        let id = lib.sounds[0].id.clone();
        let path = lib.sounds[0].external.clone().unwrap();
        lib.remove(&id);
        assert!(path.exists());
        // A file removed from the folder disappears from the tab.
        fs::remove_file(music.join("b.wav")).unwrap();
        let plan = lib.sync_plan(&folder);
        assert_eq!(plan.remove.len(), 1);
        assert_eq!(plan.add, vec![path]);
        assert!(lib.replace_audio(&plan.remove[0], &SoundData::new(vec![0.0; 4], 48_000)).is_err());
        lib.remove_folder(&tab);
        assert!(lib.sounds.is_empty() && !lib.tabs.contains(&tab));
    }

    #[test]
    fn trim_frames_clamps() {
        let e = SoundEntry { trim_start: 0.5, trim_end: 10.0, ..Default::default() };
        assert_eq!(e.trim_frames(1000, 2000), (500, 2000));
        let e = SoundEntry { trim_start: 0.0, trim_end: 0.0, ..Default::default() };
        assert_eq!(e.trim_frames(1000, 2000), (0, 2000));
    }

    #[test]
    fn keys_are_stable() {
        assert_eq!(key_of("abc"), key_of("abc"));
        assert_ne!(key_of("abc"), key_of("abd"));
    }
}
