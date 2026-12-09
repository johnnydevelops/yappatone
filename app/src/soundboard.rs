//! The soundboard: library state, playback, the inspector, the editor and online search.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::SystemTime;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use yappatone_core::engine::{EngineCmd, PlayMode, PlayRequest};
use yappatone_core::params::ParamSpec;
use yappatone_core::sounds::decode::{self, Decoded};
use yappatone_core::sounds::library::{CLIPS_TAB, Library, SoundEntry, key_of};
use yappatone_core::sounds::{SoundData, edit};

use crate::app::{App, Shared};
use crate::online::{self, OnlineSound};
use crate::voice::param_item;
use crate::work::Work;
use crate::*;

const PREVIEW_SALT: u64 = 0x5eed;
const EDITOR_KEY: u64 = 0xED17;
const ONLINE_KEY: u64 = 0x0411;
/// Pad sizes (must match soundboard.slint): width, height. The last one gives the list
/// view's 160×20 waveform.
const PAD_SIZES: [(f32, f32); 4] = [(124.0, 64.0), (164.0, 86.0), (214.0, 112.0), (176.0, 20.0 / 0.42)];
const EDITOR_WAVE: (f32, f32) = (832.0, 180.0);
const EDITOR_POINTS: usize = 700;
const INSPECTOR_WAVE: (f32, f32) = (284.0, 64.0);

#[derive(Default)]
pub struct Board {
    pub library: Library,
    pub cache: HashMap<String, Arc<SoundData>>,
    pub cache_rate: u32,
    pub tab: usize,
    pub search: String,
    /// Ids shown, in order.
    pub visible: Vec<String>,
    /// Selected ids; the last one is in the inspector.
    pub selected: Vec<String>,
    pub playing: HashSet<u64>,
    pub online: bool,
    pub provider: usize,
    pub results: Vec<OnlineSound>,
    pub online_seq: u64,
    pub editor: Option<EditorState>,
    pub dirty: bool,
    pub loading: usize,
    /// Synced-folder sounds being analysed or decoded right now.
    pub analysing: HashSet<String>,
    pub decoding: HashSet<String>,
    pub last_sync: Option<std::time::Instant>,
    /// Batch grid refreshes while many sounds are being analysed.
    pub refresh_pending: bool,
    pub last_refresh: Option<std::time::Instant>,
    /// Folder sounds kept in memory, most recently played last.
    pub recent_external: Vec<String>,
}

pub struct EditorState {
    pub id: String,
    pub data: SoundData,
    pub undo: Vec<SoundData>,
    pub sel: (f32, f32),
    pub dirty: bool,
    /// File handed to the external editor and its last modification time.
    pub external: Option<(PathBuf, SystemTime)>,
}

impl EditorState {
    fn range(&self) -> Option<std::ops::Range<usize>> {
        let (a, b) = (self.sel.0.min(self.sel.1), self.sel.0.max(self.sel.1));
        if b - a < 0.002 {
            return None;
        }
        let len = self.data.len_frames();
        Some((a * len as f32) as usize..(b * len as f32) as usize)
    }
}

fn fmt_duration(secs: f32) -> String {
    if secs >= 60.0 {
        format!("{}:{:04.1}", (secs / 60.0) as u32, secs % 60.0)
    } else {
        format!("{secs:.1} s")
    }
}

fn fmt_bytes(b: u64) -> String {
    if b >= 1_048_576 { format!("{:.1} MB", b as f64 / 1_048_576.0) } else { format!("{} KB", (b + 512) / 1024) }
}

fn peaks_f32(e: &SoundEntry) -> Vec<f32> {
    e.peaks.iter().map(|p| *p as f32 / 255.0).collect()
}

fn volume_spec() -> ParamSpec {
    ParamSpec::float("volume", "Volume", -30.0, 12.0, 0.0, "dB")
}
fn speed_spec() -> ParamSpec {
    ParamSpec::log_float("speed", "Speed", 0.25, 4.0, 1.0, "x")
}

impl App {
    pub(crate) fn board_init(&mut self) {
        self.board.library = Library::open(&self.paths.sounds_dir());
        self.board.tab = self.board.library.tabs.iter().position(|t| *t == self.settings.sound_tab).unwrap_or(0);
        self.board.provider = self.settings.online_provider.min(online::PROVIDERS.len() - 1);
        self.board_preload();
        self.refresh_board();
    }

    /// Decode every sound at the engine's rate in the background.
    pub(crate) fn board_preload(&mut self) {
        let rate = self.audio.sample_rate() as u32;
        if self.board.cache_rate != rate {
            self.board.cache.clear();
            self.board.cache_rate = rate;
        }
        let todo: Vec<(String, PathBuf)> = self
            .board
            .library
            .sounds
            .iter()
            // Folder sounds are decoded when first played, not all up front.
            .filter(|e| e.external.is_none() && !self.board.cache.contains_key(&e.id))
            .map(|e| (e.id.clone(), self.board.library.path_of(e)))
            .collect();
        if todo.is_empty() {
            return;
        }
        self.board.loading = todo.len();
        self.spawn(move |tx| {
            for (id, path) in todo {
                let msg = match decode::decode_file(&path, Some(rate)) {
                    Ok(d) => Work::SoundLoaded { id, rate, data: Arc::new(d.data) },
                    Err(e) => Work::SoundFailed { id, error: format!("{e:#}") },
                };
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
    }

    fn board_save(&mut self) {
        if let Err(e) = self.board.library.save() {
            self.toast(&format!("Couldn't save the soundboard: {e:#}"), true);
        }
    }

    fn current_tab_name(&self) -> String {
        self.board.library.tabs.get(self.board.tab).cloned().unwrap_or_else(|| "Main".into())
    }

    pub(crate) fn refresh_board(&mut self) {
        let ui = self.ui();
        let s = ui.global::<SoundState>();
        let lib = &self.board.library;
        self.board.tab = self.board.tab.min(lib.tabs.len().saturating_sub(1));
        let tab = self.current_tab_name();
        if self.settings.sound_tab != tab {
            self.settings.sound_tab = tab.clone();
            self.settings_dirty = true;
        }
        let q = self.board.search.to_lowercase();
        let mut shown: Vec<&SoundEntry> =
            lib.sounds.iter().filter(|e| if q.is_empty() { e.tab == tab } else { e.name.to_lowercase().contains(&q) }).collect();
        // Ties go by the order sounds were added, then by name, so the order is always the
        // same. Descending reverses the whole order.
        let order: std::collections::HashMap<&str, usize> = lib.sounds.iter().enumerate().map(|(i, e)| (e.id.as_str(), i)).collect();
        // A synced folder's file was "added" when it landed in the folder.
        let date = |e: &SoundEntry| e.stamp.filter(|_| e.external.is_some()).map(|(_, t)| t).unwrap_or(e.added);
        let then = |a: &SoundEntry, b: &SoundEntry| {
            (date(a), order.get(a.id.as_str())).cmp(&(date(b), order.get(b.id.as_str())))
        };
        shown.sort_by(|a, b| {
            let primary = match self.settings.sort_by {
                1 => natural_cmp(&a.name, &b.name),
                2 => a.duration.total_cmp(&b.duration),
                3 => a.color.cmp(&b.color),
                _ => std::cmp::Ordering::Equal,
            };
            primary.then_with(|| then(a, b)).then_with(|| natural_cmp(&a.name, &b.name))
        });
        if self.settings.sort_desc {
            shown.reverse();
        }
        self.board.visible = shown.iter().map(|e| e.id.clone()).collect();
        let size = self.settings.pad_size.clamp(0, 3) as usize;
        let (w, h) = PAD_SIZES[size];
        let items: Vec<SoundItem> = self
            .board
            .visible
            .iter()
            .filter_map(|id| lib.get(id))
            .map(|e| SoundItem {
                id: e.id.clone().into(),
                name: e.name.clone().into(),
                duration: fmt_duration(e.duration).into(),
                color: e.color as i32,
                wave: crate::util::mirrored_wave_path(&peaks_f32(e), w - 16.0, h * 0.42).into(),
                playing: self.board.playing.contains(&e.key()),
                selected: self.board.selected.contains(&e.id),
                hotkey: e.hotkey.clone().unwrap_or_default().into(),
                looping: e.looping,
            })
            .collect();
        s.set_sounds(ModelRc::new(VecModel::from(items)));
        s.set_tabs(ModelRc::new(VecModel::from(lib.tabs.iter().map(SharedString::from).collect::<Vec<_>>())));
        let folders: Vec<bool> = lib.tabs.iter().map(|t| lib.folder_of_tab(t).is_some()).collect();
        s.set_folder_tabs(ModelRc::new(VecModel::from(folders)));
        s.set_tab_folder(lib.folder_of_tab(&tab).map(|f| f.path.display().to_string()).unwrap_or_default().into());
        s.set_tab(self.board.tab as i32);
        s.set_size(size as i32);
        s.set_sort(self.settings.sort_by);
        s.set_sort_desc(self.settings.sort_desc);
        s.set_to_mic(self.settings.sounds_to_mic);
        s.set_online(self.board.online);
        s.set_provider(self.board.provider as i32);
        s.set_providers(ModelRc::new(VecModel::from(online::PROVIDERS.iter().map(|p| SharedString::from(*p)).collect::<Vec<_>>())));
        s.set_selected_count(self.board.selected.len() as i32);
        s.set_busy(self.board.loading > 0);
        s.set_busy_text(format!("Loading {}…", crate::util::count(self.board.loading, "sound")).into());
        self.refresh_inspector();
    }

    fn refresh_inspector(&self) {
        let ui = self.ui();
        let s = ui.global::<SoundState>();
        let Some(e) = self.board.selected.last().and_then(|id| self.board.library.get(id)) else {
            s.set_has_selection(false);
            return;
        };
        s.set_has_selection(true);
        s.set_sel_name(e.name.clone().into());
        s.set_sel_color(e.color as i32);
        s.set_sel_volume(param_item(&volume_spec(), e.volume_db));
        s.set_sel_speed(param_item(&speed_spec(), e.speed));
        s.set_sel_mode(PlayMode::ALL.iter().position(|m| *m == e.mode).unwrap_or(0) as i32);
        s.set_sel_loop(e.looping);
        s.set_sel_external(e.external.is_some());
        s.set_sel_to_mic(e.to_mic);
        s.set_sel_to_me(e.to_me);
        s.set_sel_hotkey(e.hotkey.clone().unwrap_or_default().into());
        s.set_sel_triggers(e.triggers.join(", ").into());
        s.set_sel_wave(crate::util::mirrored_wave_path(&peaks_f32(e), INSPECTOR_WAVE.0, INSPECTOR_WAVE.1).into());
        let dur = e.duration.max(0.001);
        let end = if e.trim_end <= 0.0 { dur } else { e.trim_end.min(dur) };
        s.set_sel_trim_start((e.trim_start / dur).clamp(0.0, 1.0));
        s.set_sel_trim_end((end / dur).clamp(0.0, 1.0));
        let trim_spec = |id: &str, name: &str| ParamSpec::float(id, name, 0.0, dur, 0.0, "s");
        s.set_sel_start(param_item(&trim_spec("start", "Start"), e.trim_start));
        s.set_sel_end(param_item(&trim_spec("end", "End"), end));
        // Older entries stored the codec ("pcm_s16le"); show the familiar name.
        let format = if e.format.starts_with("pcm") { "wav" } else { e.format.as_str() };
        let mut facts = format!("{}   {}   {}", fmt_duration(e.duration), format, fmt_bytes(e.bytes));
        if let Some(l) = e.lufs {
            facts.push_str(&format!("   {l:.1} LUFS"));
        }
        s.set_sel_facts(facts.into());
    }

    /// Update the playing flags and transport from the engine (called every tick).
    pub(crate) fn board_tick(&mut self) {
        let stats = self.audio.stats().clone();
        let active: HashSet<u64> = stats.active_keys().into_iter().collect();
        let ui = self.ui();
        let s = ui.global::<SoundState>();
        if active != self.board.playing {
            self.board.playing = active;
            let model = s.get_sounds();
            for i in 0..model.row_count() {
                if let Some(mut item) = model.row_data(i) {
                    let playing = self.board.playing.contains(&key_of(&item.id));
                    if item.playing != playing {
                        item.playing = playing;
                        model.set_row_data(i, item);
                    }
                }
            }
        }
        let len = stats.transport_len.load(Relaxed);
        if len > 0 {
            let key = stats.transport_key.load(Relaxed);
            let pos = stats.transport_pos.load(Relaxed);
            let name = self
                .board
                .library
                .sounds
                .iter()
                .find(|e| e.key() == key || e.key() ^ PREVIEW_SALT == key)
                .map(|e| e.name.clone())
                .unwrap_or_else(|| match key {
                    EDITOR_KEY => "Editor preview".into(),
                    ONLINE_KEY => "Online preview".into(),
                    crate::tts_ui::TTS_KEY => "Speech".into(),
                    _ => "Sound".into(),
                });
            let rate = self.board.cache_rate.max(1) as f32;
            s.set_now_playing(name.into());
            s.set_now_progress((pos as f32 / len as f32).clamp(0.0, 1.0));
            s.set_now_time(format!("{} / {}", fmt_duration(pos as f32 / rate), fmt_duration(len as f32 / rate)).into());
            if key == EDITOR_KEY
                && let Some(ed) = &self.board.editor {
                    s.set_editor_playhead(pos as f32 / ed.data.len_frames().max(1) as f32);
                }
        } else {
            s.set_now_playing("".into());
            s.set_now_progress(0.0);
            s.set_now_time("".into());
            s.set_editor_playhead(-1.0);
        }
        self.editor_check_external();
        self.sync_folders();
        // Many sounds can finish analysing at once: refresh the grid a few times a second at most.
        if self.board.refresh_pending && self.board.last_refresh.is_none_or(|t| t.elapsed() > std::time::Duration::from_millis(300)) {
            self.board.refresh_pending = false;
            self.board.last_refresh = Some(std::time::Instant::now());
            self.refresh_board();
        }
        if self.board.dirty {
            self.board.dirty = false;
            self.board_save();
        }
    }

    /// Screenshot staging: select the first visible sound, optionally opening the editor.
    pub(crate) fn demo_select_first(&mut self, editor: bool) {
        self.cmds.command = Some(0);
        self.refresh_commands();
        let Some(id) = self.board.visible.first().cloned() else { return };
        self.board.selected = vec![id.clone()];
        self.refresh_board();
        if editor {
            let rate = self.audio.sample_rate() as u32;
            if let Some(e) = self.board.library.get(&id).cloned()
                && let Ok(data) = self.board.library.load_audio(&e, rate) {
                    self.board.editor = Some(EditorState { id, data, undo: Vec::new(), sel: (0.2, 0.55), dirty: true, external: None });
                    self.refresh_editor();
                }
        }
    }

    // ---------- playing ----------

    /// Play a sound by id, honouring its settings. `preview` plays only to you.
    pub(crate) fn play_sound(&mut self, id: &str, preview: bool) {
        let Some(e) = self.board.library.get(id).cloned() else { return };
        let Some(data) = self.board.cache.get(id).cloned() else {
            if e.external.is_some() {
                self.decode_and_play(id, preview);
            } else {
                self.toast(&format!("\"{}\" is still loading", e.name), false);
            }
            return;
        };
        if e.external.is_some() {
            self.board.recent_external.retain(|x| x != id);
            self.board.recent_external.push(id.to_string());
        }
        let (start, end) = e.trim_frames(data.sample_rate, data.len_frames());
        self.audio.send(EngineCmd::Play(Box::new(PlayRequest {
            key: if preview { e.key() ^ PREVIEW_SALT } else { e.key() },
            data,
            gain_db: e.volume_db,
            speed: e.speed,
            looping: e.looping && !preview,
            to_mic: e.to_mic && self.settings.sounds_to_mic && !preview,
            to_me: e.to_me || preview,
            start,
            end,
            mode: if preview { PlayMode::Restart } else { e.mode },
            through_fx: false,
        })));
    }

    pub(crate) fn stop_sound(&mut self, id: &str) {
        self.audio.send(EngineCmd::Stop { key: key_of(id) });
    }

    /// Play arbitrary audio (TTS, previews) with a fixed key.
    pub(crate) fn play_data(&mut self, key: u64, data: Arc<SoundData>, to_mic: bool, to_me: bool, through_fx: bool) {
        let end = data.len_frames();
        self.audio.send(EngineCmd::Play(Box::new(PlayRequest {
            key,
            data,
            gain_db: 0.0,
            speed: 1.0,
            looping: false,
            to_mic,
            to_me,
            start: 0,
            end,
            mode: PlayMode::Restart,
            through_fx,
        })));
    }

    fn update_selected(&mut self, f: impl FnOnce(&mut SoundEntry)) -> Option<SoundEntry> {
        let id = self.board.selected.last()?.clone();
        let e = self.board.library.get_mut(&id)?;
        f(e);
        let e = e.clone();
        self.board.dirty = true;
        Some(e)
    }

    fn selected_entries(&self) -> Vec<String> {
        self.board.selected.clone()
    }

    // ---------- synced folders ----------

    /// Every few seconds, bring folder tabs in line with their folders.
    fn sync_folders(&mut self) {
        if self.board.library.folders.is_empty() || self.board.last_sync.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3)) {
            return;
        }
        self.board.last_sync = Some(std::time::Instant::now());
        let mut changed = false;
        for folder in self.board.library.folders.clone() {
            let plan = self.board.library.sync_plan(&folder);
            for id in &plan.remove {
                self.stop_sound(id);
                self.board.library.sounds.retain(|s| &s.id != id);
                self.board.cache.remove(id);
                self.board.selected.retain(|s| s != id);
                changed = true;
            }
            // New files show up at once; their details are read in the background.
            for path in &plan.add {
                self.board.library.add_external_stub(path, &folder.tab);
                changed = true;
            }
            for (id, path) in &plan.reload {
                if let Some(e) = self.board.library.get_mut(id) {
                    e.analysed = false;
                    e.stamp = yappatone_core::sounds::library::file_stamp(path);
                }
                self.board.cache.remove(id);
                changed = true;
            }
        }
        if changed {
            self.board.dirty = true;
            self.refresh_board();
            self.commands_changed();
        }
        self.analyse_pending();
    }

    /// Read duration, waveform and loudness of folder sounds that don't have them yet,
    /// on a few threads at once.
    fn analyse_pending(&mut self) {
        let todo: Vec<(String, PathBuf)> = self
            .board
            .library
            .sounds
            .iter()
            .filter(|e| !e.analysed && !self.board.analysing.contains(&e.id))
            .filter_map(|e| Some((e.id.clone(), e.external.clone()?)))
            .collect();
        if todo.is_empty() {
            return;
        }
        self.board.analysing.extend(todo.iter().map(|(id, _)| id.clone()));
        let queue = Arc::new(std::sync::Mutex::new(todo));
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
        for _ in 0..threads {
            let queue = queue.clone();
            self.spawn(move |tx| {
                while let Some((id, path)) = queue.lock().ok().and_then(|mut q| q.pop()) {
                    let result = yappatone_core::sounds::library::analyse_file(&path).map_err(|e| format!("{e:#}"));
                    if tx.send(Work::Analysed { id, result }).is_err() {
                        break;
                    }
                }
            });
        }
    }

    pub(crate) fn on_analysed(&mut self, id: String, result: Result<yappatone_core::sounds::library::Analysis, String>) {
        self.board.analysing.remove(&id);
        let Some(e) = self.board.library.get_mut(&id) else { return };
        match result {
            Ok(a) => e.apply(a),
            Err(err) => {
                log::warn!("couldn't read {}: {err}", e.name);
                // Don't retry it on every sync.
                e.analysed = true;
            }
        }
        self.board.dirty = true;
        self.board.refresh_pending = true;
    }

    /// Decode a folder sound in the background, then play it.
    fn decode_and_play(&mut self, id: &str, preview: bool) {
        if !self.board.decoding.insert(id.to_string()) {
            return;
        }
        let Some(path) = self.board.library.get(id).map(|e| self.board.library.path_of(e)) else { return };
        let rate = self.audio.sample_rate() as u32;
        let id = id.to_string();
        self.spawn(move |tx| {
            let result = decode::decode_file(&path, Some(rate)).map(|d| Arc::new(d.data)).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Work::PlayReady { id, preview, result });
        });
    }

    pub(crate) fn on_play_ready(&mut self, id: String, preview: bool, result: Result<Arc<SoundData>, String>) {
        self.board.decoding.remove(&id);
        match result {
            Ok(data) => {
                self.board.cache.insert(id.clone(), data);
                // Keep only the most recently played folder sounds in memory.
                const KEEP: usize = 24;
                self.board.recent_external.retain(|x| *x != id);
                self.board.recent_external.push(id.clone());
                while self.board.recent_external.len() > KEEP {
                    let old = self.board.recent_external.remove(0);
                    self.board.cache.remove(&old);
                }
                self.play_sound(&id, preview);
            }
            Err(e) => self.toast(&format!("Couldn't play it: {e}"), true),
        }
    }

    // ---------- adding ----------

    fn add_files(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        let rate = self.audio.sample_rate() as u32;
        self.board.loading += files.len();
        self.refresh_board();
        self.spawn(move |tx| {
            for path in files {
                let result = decode::decode_file(&path, Some(rate)).map_err(|e| format!("{e:#}"));
                if tx.send(Work::Decoded { path, result }).is_err() {
                    break;
                }
            }
        });
    }

    pub(crate) fn on_decoded(&mut self, path: PathBuf, result: Result<Decoded, String>) {
        self.board.loading = self.board.loading.saturating_sub(1);
        let tab = self.current_tab_name();
        match result.and_then(|d| self.board.library.import_decoded(&path, &tab, &d).map(|e| (e, d)).map_err(|e| format!("{e:#}"))) {
            Ok((e, d)) => {
                self.board.cache.insert(e.id.clone(), Arc::new(d.data));
                self.board.dirty = true;
            }
            Err(e) => self.toast(&format!("Couldn't add {}: {e}", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()), true),
        }
        self.refresh_board();
    }

    /// Add generated audio as a sound (clips, speech). Returns its id.
    pub(crate) fn add_generated(&mut self, name: &str, data: &SoundData, tab: &str) -> Option<String> {
        match self.board.library.add_audio(name, data, tab) {
            Ok(e) => {
                self.board.cache.insert(e.id.clone(), Arc::new(data.clone()));
                self.board.dirty = true;
                self.refresh_board();
                Some(e.id)
            }
            Err(e) => {
                self.toast(&format!("Couldn't save the sound: {e:#}"), true);
                None
            }
        }
    }

    pub(crate) fn save_clip(&mut self) {
        let Some(engine) = self.audio.engine() else {
            self.toast("Audio isn't running.", true);
            return;
        };
        let clip = engine.clip();
        if clip.duration_secs() < 0.5 {
            self.toast("Nothing to save yet", false);
            return;
        }
        let name = format!("Clip {}", clock_time());
        if self.add_generated(&name, &clip, CLIPS_TAB).is_some() {
            self.toast(&format!("Saved \"{name}\" to the Clips tab."), false);
        }
    }

    // ---------- editor ----------

    fn refresh_editor(&self) {
        let ui = self.ui();
        let s = ui.global::<SoundState>();
        let Some(ed) = &self.board.editor else {
            s.set_editor_open(false);
            return;
        };
        s.set_editor_open(true);
        let name = self.board.library.get(&ed.id).map(|e| e.name.clone()).unwrap_or_default();
        s.set_editor_title(name.into());
        s.set_editor_facts(
            format!("{}   {} Hz   stereo{}", fmt_duration(ed.data.duration_secs()), ed.data.sample_rate, if ed.dirty { "   edited" } else { "" }).into(),
        );
        let peaks = ed.data.peaks(EDITOR_POINTS);
        s.set_editor_wave(crate::util::mirrored_wave_path(&peaks, EDITOR_WAVE.0, EDITOR_WAVE.1).into());
        s.set_editor_sel_start(ed.sel.0);
        s.set_editor_sel_end(ed.sel.1);
        s.set_editor_can_undo(!ed.undo.is_empty());
        s.set_editor_dirty(ed.dirty);
        s.set_editor_can_save(self.board.library.get(&ed.id).is_some_and(|e| e.external.is_none()));
    }

    fn editor_op(&mut self, op: &str) {
        let target = self.settings.target_lufs;
        let Some(ed) = self.board.editor.as_mut() else { return };
        if op == "undo" {
            if let Some(prev) = ed.undo.pop() {
                ed.data = prev;
                ed.dirty = true;
            }
            self.refresh_editor();
            return;
        }
        let range = ed.range();
        if matches!(op, "trim" | "cut") && range.is_none() {
            self.toast("Select a part first", false);
            return;
        }
        ed.undo.push(ed.data.clone());
        if ed.undo.len() > 30 {
            ed.undo.remove(0);
        }
        let d = &mut ed.data;
        match op {
            "trim" => edit::trim(d, range.clone().unwrap()),
            "cut" => edit::cut(d, range.clone().unwrap()),
            "silence" => edit::silence(d, range),
            "fade-in" => edit::fade_in(d, range),
            "fade-out" => edit::fade_out(d, range),
            "reverse" => edit::reverse(d, range),
            "quieter" => edit::gain(d, -3.0, range),
            "louder" => edit::gain(d, 3.0, range),
            "normalize" => match edit::loudness_gain_db(d, target) {
                Some(g) => edit::gain(d, g, None),
                None => edit::normalize_peak(d, -1.0),
            },
            _ => {}
        }
        if matches!(op, "trim" | "cut") {
            ed.sel = (0.0, 0.0);
        }
        ed.dirty = true;
        self.refresh_editor();
    }

    fn editor_save(&mut self, as_copy: bool) {
        let Some(ed) = self.board.editor.as_mut() else { return };
        let data = ed.data.clone();
        let id = ed.id.clone();
        ed.dirty = false;
        if as_copy {
            let name = self.board.library.get(&id).map(|e| format!("{} (edit)", e.name)).unwrap_or_else(|| "Edited".into());
            let tab = self.board.library.get(&id).map(|e| e.tab.clone()).unwrap_or_else(|| self.current_tab_name());
            self.add_generated(&name, &data, &tab);
        } else {
            match self.board.library.replace_audio(&id, &data) {
                Ok(()) => {
                    self.board.cache.insert(id, Arc::new(data));
                    self.board.dirty = true;
                }
                Err(e) => self.toast(&format!("Couldn't save: {e:#}"), true),
            }
        }
        self.refresh_board();
        self.refresh_editor();
        self.toast("Saved", false);
    }

    fn editor_external(&mut self) {
        let program = self.settings.external_editor.trim().to_string();
        let tmp = self.paths.temp_dir();
        let Some(ed) = self.board.editor.as_mut() else { return };
        let _ = std::fs::create_dir_all(&tmp);
        let path = tmp.join(format!("{}-edit.wav", ed.id));
        if let Err(e) = ed.data.write_wav(&path) {
            self.toast(&format!("Couldn't prepare the file: {e:#}"), true);
            return;
        }
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        ed.external = Some((path.clone(), mtime));
        match std::process::Command::new(if program.is_empty() { "audacity" } else { &program }).arg(&path).spawn() {
            Ok(_) => self.toast("Opened in your editor", false),
            Err(e) => self.toast(&format!("Couldn't start \"{program}\" ({e}). Set your editor in Setup."), true),
        }
    }

    fn editor_check_external(&mut self) {
        let rate = self.board.cache_rate.max(1);
        let Some(ed) = self.board.editor.as_mut() else { return };
        let Some((path, seen)) = ed.external.clone() else { return };
        let Ok(mtime) = std::fs::metadata(&path).and_then(|m| m.modified()) else { return };
        if mtime <= seen {
            return;
        }
        ed.external = Some((path.clone(), mtime));
        match decode::decode_file(&path, Some(rate)) {
            Ok(d) => {
                ed.undo.push(std::mem::replace(&mut ed.data, d.data));
                ed.dirty = true;
                self.refresh_editor();
                self.toast("Changes picked up", false);
            }
            Err(e) => log::warn!("reloading external edit: {e:#}"),
        }
    }

    // ---------- online ----------

    fn online_search(&mut self, q: String) {
        let provider = self.board.provider;
        let key = self.settings.freesound_key.clone();
        self.board.online_seq += 1;
        let seq = self.board.online_seq;
        self.ui().global::<SoundState>().set_online_status("Searching…".into());
        self.spawn(move |tx| {
            let r = online::search(provider, &q, &key).map_err(|e| format!("{e:#}"));
            let _ = tx.send(Work::OnlineResults { seq, results: r });
        });
    }

    pub(crate) fn on_online_results(&mut self, seq: u64, results: Result<Vec<OnlineSound>, String>) {
        if seq != self.board.online_seq {
            return;
        }
        let ui = self.ui();
        let s = ui.global::<SoundState>();
        match results {
            Ok(r) => {
                s.set_online_status(if r.is_empty() { "Nothing found.".into() } else { "".into() });
                let items: Vec<OnlineItem> = r.iter().map(|o| OnlineItem { name: o.name.clone().into(), detail: o.detail.clone().into() }).collect();
                s.set_results(ModelRc::new(VecModel::from(items)));
                self.board.results = r;
            }
            Err(e) => s.set_online_status(e.into()),
        }
    }

    fn online_fetch(&mut self, i: usize, add: bool) {
        let Some(r) = self.board.results.get(i).cloned() else { return };
        let rate = self.audio.sample_rate() as u32;
        self.ui().global::<SoundState>().set_online_status(format!("Downloading \"{}\"…", r.name).into());
        self.spawn(move |tx| {
            let result = online::download(&r.url).map_err(|e| format!("{e:#}"));
            let decoded = result.and_then(|bytes| {
                decode::decode_bytes(bytes.clone(), Some("mp3"), Some(rate)).map(|d| (bytes, d)).map_err(|e| format!("{e:#}"))
            });
            let _ = tx.send(Work::OnlineFetched { name: r.name, add, result: decoded });
        });
    }

    pub(crate) fn on_online_fetched(&mut self, name: String, add: bool, result: Result<(Vec<u8>, Decoded), String>) {
        let ui = self.ui();
        let s = ui.global::<SoundState>();
        match result {
            Ok((bytes, d)) => {
                s.set_online_status("".into());
                if !add {
                    self.play_data(ONLINE_KEY, Arc::new(d.data), false, true, false);
                    return;
                }
                // Keep the original file: write it under a readable name, then import it.
                let tmp = self.paths.temp_dir();
                let _ = std::fs::create_dir_all(&tmp);
                let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == ' ' { c } else { '_' }).collect();
                let path = tmp.join(format!("{}.mp3", safe.trim()));
                if let Err(e) = std::fs::write(&path, bytes) {
                    self.toast(&format!("Couldn't save the download: {e}"), true);
                    return;
                }
                let tab = self.current_tab_name();
                match self.board.library.import_decoded(&path, &tab, &d) {
                    Ok(mut e) => {
                        e.name = name.clone();
                        if let Some(x) = self.board.library.get_mut(&e.id) {
                            x.name = name.clone();
                        }
                        self.board.cache.insert(e.id.clone(), Arc::new(d.data));
                        self.board.dirty = true;
                        self.toast(&format!("Added \"{name}\"."), false);
                        self.refresh_board();
                    }
                    Err(e) => self.toast(&format!("Couldn't add it: {e:#}"), true),
                }
                let _ = std::fs::remove_file(path);
            }
            Err(e) => s.set_online_status(e.into()),
        }
    }
}

fn clock_time() -> String {
    let secs = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // Local time without a timezone dependency: good enough for naming clips uniquely.
    let s = secs % 86_400;
    format!("{:02}-{:02}-{:02}", s / 3600, (s / 60) % 60, s % 60)
}

macro_rules! on {
    ($global:expr, $method:ident, $app:expr, |$a:ident $(, $arg:ident)*| $body:expr) => {{
        let app = $app.clone();
        $global.$method(move |$($arg),*| {
            #[allow(unused_mut)]
            let mut $a = app.borrow_mut();
            $body
        });
    }};
}

pub fn wire(ui: &AppWindow, app: &Shared) {
    let s = ui.global::<SoundState>();
    on!(s, on_select_tab, app, |a, i| {
        a.board.tab = i.max(0) as usize;
        a.board.selected.clear();
        a.refresh_board();
    });
    on!(s, on_add_tab, app, |a| {
        let n = (1..).map(|n| format!("Tab {n}")).find(|t| !a.board.library.tabs.contains(t)).unwrap();
        a.board.library.tabs.push(n);
        a.board.tab = a.board.library.tabs.len() - 1;
        a.board.dirty = true;
        a.refresh_board();
    });
    on!(s, on_rename_tab, app, |a, name| {
        let name = name.trim().to_string();
        let i = a.board.tab;
        if name.is_empty() || a.board.library.tabs.contains(&name) {
            return;
        }
        let old = std::mem::replace(&mut a.board.library.tabs[i], name.clone());
        for e in a.board.library.sounds.iter_mut().filter(|e| e.tab == old) {
            e.tab = name.clone();
        }
        for f in a.board.library.folders.iter_mut().filter(|f| f.tab == old) {
            f.tab = name.clone();
        }
        a.board.dirty = true;
        a.refresh_board();
    });
    on!(s, on_add_folder, app, |a| {
        let Some(dir) = rfd::FileDialog::new().pick_folder() else { return };
        match a.board.library.add_folder(&dir) {
            Ok(tab) => {
                a.board.tab = a.board.library.tabs.iter().position(|t| *t == tab).unwrap_or(0);
                a.board.last_sync = None;
                a.board.dirty = true;
                a.sync_folders();
                a.refresh_board();
                a.toast(&format!("Syncing {tab}"), false);
            }
            Err(e) => a.toast(&format!("{e:#}"), true),
        }
    });
    on!(s, on_delete_tab, app, |a| {
        let current = a.current_tab_name();
        if a.board.library.folder_of_tab(&current).is_some() {
            let ids: Vec<String> = a.board.library.sounds.iter().filter(|e| e.tab == current && e.external.is_some()).map(|e| e.id.clone()).collect();
            for id in &ids {
                a.stop_sound(id);
                a.board.cache.remove(id);
            }
            a.board.library.remove_folder(&current);
            a.board.tab = 0;
            a.board.selected.clear();
            a.board.dirty = true;
            a.refresh_board();
            a.commands_changed();
            a.toast(&format!("Stopped syncing {current}"), false);
            return;
        }
        if a.board.library.tabs.len() <= 1 {
            return;
        }
        let i = a.board.tab;
        let old = a.board.library.tabs.remove(i);
        let first = a.board.library.tabs[0].clone();
        for e in a.board.library.sounds.iter_mut().filter(|e| e.tab == old) {
            e.tab = first.clone();
        }
        a.board.tab = 0;
        a.board.dirty = true;
        a.refresh_board();
    });
    on!(s, on_set_size, app, |a, i| {
        a.settings.pad_size = i;
        a.settings_dirty = true;
        a.refresh_board();
    });
    // 0–3: what to sort by. 5 and 6: ascending, descending (4 is the menu's divider).
    on!(s, on_set_sort, app, |a, i| {
        match i {
            0..=3 => a.settings.sort_by = i,
            5 => a.settings.sort_desc = false,
            6 => a.settings.sort_desc = true,
            _ => return,
        }
        a.settings_dirty = true;
        a.refresh_board();
    });
    on!(s, on_play_selected, app, |a| {
        // Hold-mode sounds are handled by press/release.
        if let Some(id) = a.board.selected.last().cloned()
            && !a.board.library.get(&id).is_some_and(|e| e.mode == PlayMode::Hold)
        {
            a.play_sound(&id, false);
        }
    });
    on!(s, on_set_search, app, |a, q| {
        a.board.search = q.to_string();
        a.refresh_board();
    });
    on!(s, on_add_sounds, app, |a| {
        let files = rfd::FileDialog::new().add_filter("Audio", decode::EXTENSIONS).pick_files().unwrap_or_default();
        a.add_files(files);
    });
    on!(s, on_import_pack, app, |a| {
        let Some(path) = rfd::FileDialog::new().add_filter("Sound pack", &["zip"]).pick_file() else { return };
        let tab = a.current_tab_name();
        match a.board.library.import_zip(&path, &tab) {
            Ok(added) => {
                a.toast(&format!("Added {}", crate::util::count(added.len(), "sound")), false);
                a.board.dirty = true;
                a.board_preload();
                a.refresh_board();
            }
            Err(e) => a.toast(&format!("Couldn't import: {e:#}"), true),
        }
    });
    on!(s, on_stop_all, app, |a| a.audio.send(EngineCmd::StopAll));
    on!(s, on_toggle_to_mic, app, |a| {
        a.settings.sounds_to_mic = !a.settings.sounds_to_mic;
        a.settings_dirty = true;
        a.refresh_board();
    });
    on!(s, on_toggle_online, app, |a| {
        a.board.online = !a.board.online;
        a.refresh_board();
    });
    on!(s, on_normalize, app, |a| {
        let tab = a.current_tab_name();
        let target = a.settings.target_lufs;
        let mut n = 0;
        for e in a.board.library.sounds.iter_mut().filter(|e| e.tab == tab) {
            if let Some(l) = e.lufs {
                let peak = e.peaks.iter().copied().max().unwrap_or(255).max(1) as f32 / 255.0;
                let max_gain = -1.0 - yappatone_core::lin_to_db(peak);
                e.volume_db = (target - l).min(max_gain).clamp(-30.0, 12.0);
                n += 1;
            }
        }
        a.board.dirty = true;
        a.refresh_board();
        a.toast(&format!("Matched the loudness of {}", crate::util::count(n, "sound")), false);
    });
    // "Play while held" sounds start on mouse down and stop on mouse up; the rest play on click.
    on!(s, on_press, app, |a, i| {
        let Some(id) = a.board.visible.get(i as usize).cloned() else { return };
        if a.board.library.get(&id).is_some_and(|e| e.mode == PlayMode::Hold) {
            a.play_sound(&id, false);
        }
    });
    on!(s, on_play, app, |a, i| {
        let Some(id) = a.board.visible.get(i as usize).cloned() else { return };
        a.board.selected = vec![id.clone()];
        if a.board.library.get(&id).is_some_and(|e| e.mode == PlayMode::Hold) {
            a.stop_sound(&id);
        } else {
            a.play_sound(&id, false);
        }
        a.refresh_board();
    });
    on!(s, on_press_selected, app, |a| {
        if let Some(id) = a.board.selected.last().cloned()
            && a.board.library.get(&id).is_some_and(|e| e.mode == PlayMode::Hold)
        {
            a.play_sound(&id, false);
        }
    });
    on!(s, on_release_selected, app, |a| {
        if let Some(id) = a.board.selected.last().cloned()
            && a.board.library.get(&id).is_some_and(|e| e.mode == PlayMode::Hold)
        {
            a.stop_sound(&id);
        }
    });
    on!(s, on_select, app, |a, i, extend| {
        let Some(id) = a.board.visible.get(i as usize).cloned() else { return };
        if extend {
            if let Some(p) = a.board.selected.iter().position(|x| *x == id) {
                a.board.selected.remove(p);
            } else {
                a.board.selected.push(id);
            }
        } else {
            a.board.selected = vec![id];
        }
        a.refresh_board();
    });
    on!(s, on_select_none, app, |a| {
        a.board.selected.clear();
        a.refresh_board();
    });
    on!(s, on_select_all, app, |a| {
        a.board.selected = a.board.visible.clone();
        a.refresh_board();
    });
    on!(s, on_move_selected, app, |a, i| {
        let Some(tab) = a.board.library.tabs.get(i as usize).cloned() else { return };
        if a.board.library.folder_of_tab(&tab).is_some() {
            a.toast("Can't move sounds into a folder tab", false);
            return;
        }
        for id in a.selected_entries() {
            if let Some(e) = a.board.library.get_mut(&id).filter(|e| e.external.is_none()) {
                e.tab = tab.clone();
            }
        }
        a.board.selected.clear();
        a.board.dirty = true;
        a.refresh_board();
    });
    on!(s, on_duplicate_selected, app, |a| {
        for id in a.selected_entries() {
            match a.board.library.duplicate(&id) {
                Ok(e) => {
                    if let Some(d) = a.board.cache.get(&id).cloned() {
                        a.board.cache.insert(e.id, d);
                    }
                }
                Err(e) => a.toast(&format!("{e:#}"), true),
            }
        }
        a.board.dirty = true;
        a.refresh_board();
    });
    on!(s, on_export_selected, app, |a| {
        let ids = a.selected_entries();
        let Some(path) = rfd::FileDialog::new().add_filter("Sound pack", &["zip"]).set_file_name("sounds.zip").save_file() else { return };
        match a.board.library.export_zip(&ids, &path) {
            Ok(()) => a.toast(&format!("Exported {}", crate::util::count(ids.len(), "sound")), false),
            Err(e) => a.toast(&format!("Couldn't export: {e:#}"), true),
        }
    });
    on!(s, on_delete_selected, app, |a| {
        let (external, own): (Vec<String>, Vec<String>) =
            a.selected_entries().into_iter().partition(|id| a.board.library.get(id).is_some_and(|e| e.external.is_some()));
        if !external.is_empty() {
            a.toast("Delete these in their folder instead", false);
        }
        a.board.selected = own;
        for id in a.selected_entries() {
            a.stop_sound(&id);
            a.board.library.remove(&id);
            a.board.cache.remove(&id);
        }
        a.board.selected.clear();
        a.board.dirty = true;
        a.refresh_board();
    });

    // Inspector.
    on!(s, on_rename, app, |a, name| {
        let name = name.trim().to_string();
        if !name.is_empty() {
            a.update_selected(|e| e.name = name);
            a.refresh_board();
        }
    });
    on!(s, on_set_color, app, |a, c| {
        a.update_selected(|e| e.color = c as u8);
        a.refresh_board();
    });
    on!(s, on_set_volume, app, |a, norm| {
        if let Some(e) = a.update_selected(|e| e.volume_db = volume_spec().from_normalized(norm)) {
            a.audio.send(EngineCmd::Update { key: e.key(), gain_db: e.volume_db, speed: e.speed });
        }
        a.refresh_inspector();
    });
    on!(s, on_set_speed, app, |a, norm| {
        if let Some(e) = a.update_selected(|e| e.speed = speed_spec().from_normalized(norm)) {
            a.audio.send(EngineCmd::Update { key: e.key(), gain_db: e.volume_db, speed: e.speed });
        }
        a.refresh_inspector();
    });
    on!(s, on_set_mode, app, |a, i| {
        a.update_selected(|e| e.mode = PlayMode::ALL.get(i as usize).copied().unwrap_or_default());
        a.refresh_inspector();
    });
    on!(s, on_set_loop, app, |a, on| {
        a.update_selected(|e| e.looping = on);
        a.refresh_board();
    });
    on!(s, on_set_to_mic, app, |a, on| {
        a.update_selected(|e| e.to_mic = on);
        a.refresh_inspector();
    });
    on!(s, on_set_to_me, app, |a, on| {
        a.update_selected(|e| e.to_me = on);
        a.refresh_inspector();
    });
    on!(s, on_set_hotkey, app, |a| a.begin_hotkey_capture(crate::commands_ui::HotkeyTarget::Sound));
    on!(s, on_set_triggers, app, |a, text| {
        let phrases: Vec<String> = text.split([',', ';']).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        a.update_selected(|e| e.triggers = phrases);
        a.refresh_inspector();
        a.commands_changed();
    });
    on!(s, on_set_trim_start, app, |a, norm| {
        a.update_selected(|e| {
            let end = if e.trim_end <= 0.0 { e.duration } else { e.trim_end };
            e.trim_start = (norm * e.duration).min(end - 0.01).max(0.0);
        });
        a.refresh_inspector();
    });
    on!(s, on_set_trim_end, app, |a, norm| {
        a.update_selected(|e| {
            let v = norm * e.duration;
            e.trim_end = if v >= e.duration - 0.005 { 0.0 } else { v.max(e.trim_start + 0.01) };
        });
        a.refresh_inspector();
    });
    on!(s, on_preview, app, |a| {
        if let Some(id) = a.board.selected.last().cloned() {
            a.play_sound(&id, true);
        }
    });
    on!(s, on_edit, app, |a| {
        let Some(id) = a.board.selected.last().cloned() else { return };
        let Some(data) = a.board.cache.get(&id).cloned() else {
            a.toast("Still loading", false);
            return;
        };
        a.board.editor = Some(EditorState { id, data: (*data).clone(), undo: Vec::new(), sel: (0.0, 0.0), dirty: false, external: None });
        a.refresh_editor();
    });
    on!(s, on_replace, app, |a| {
        let Some(id) = a.board.selected.last().cloned() else { return };
        let Some(path) = rfd::FileDialog::new().add_filter("Audio", decode::EXTENSIONS).pick_file() else { return };
        let rate = a.audio.sample_rate() as u32;
        match decode::decode_file(&path, Some(rate)) {
            Ok(d) => match a.board.library.replace_audio(&id, &d.data) {
                Ok(()) => {
                    a.board.cache.insert(id, Arc::new(d.data));
                    a.board.dirty = true;
                    a.refresh_board();
                }
                Err(e) => a.toast(&format!("{e:#}"), true),
            },
            Err(e) => a.toast(&format!("Couldn't read that file: {e:#}"), true),
        }
    });

    // Editor.
    on!(s, on_editor_select, app, |a, x0, x1| {
        if let Some(ed) = a.board.editor.as_mut() {
            ed.sel = (x0, x1);
        }
        let ui = a.ui();
        let st = ui.global::<SoundState>();
        st.set_editor_sel_start(x0);
        st.set_editor_sel_end(x1);
    });
    on!(s, on_editor_op, app, |a, op| a.editor_op(&op));
    on!(s, on_editor_play, app, |a| {
        let Some(ed) = &a.board.editor else { return };
        let data = Arc::new(ed.data.clone());
        let (start, end) = ed.range().map(|r| (r.start, r.end)).unwrap_or((0, data.len_frames()));
        a.audio.send(EngineCmd::Play(Box::new(PlayRequest {
            key: EDITOR_KEY,
            data,
            gain_db: 0.0,
            speed: 1.0,
            looping: false,
            to_mic: false,
            to_me: true,
            start,
            end,
            mode: PlayMode::Restart,
            through_fx: false,
        })));
    });
    on!(s, on_editor_save, app, |a, copy| a.editor_save(copy));
    on!(s, on_editor_close, app, |a| {
        a.audio.send(EngineCmd::Stop { key: EDITOR_KEY });
        if let Some(ed) = a.board.editor.take() {
            if let Some((p, _)) = ed.external {
                let _ = std::fs::remove_file(p);
            }
            if ed.dirty {
                a.toast("Edits discarded", false);
            }
        }
        a.refresh_editor();
    });
    on!(s, on_editor_external, app, |a| a.editor_external());

    // Online.
    on!(s, on_set_provider, app, |a, i| {
        a.board.provider = i as usize;
        a.settings.online_provider = i as usize;
        a.settings_dirty = true;
        a.board.results.clear();
        let ui = a.ui();
        let st = ui.global::<SoundState>();
        st.set_results(ModelRc::default());
        st.set_online_status("".into());
        a.refresh_board();
    });
    on!(s, on_online_search, app, |a, q| a.online_search(q.to_string()));
    on!(s, on_online_preview, app, |a, i| a.online_fetch(i as usize, false));
    on!(s, on_online_add, app, |a, i| a.online_fetch(i as usize, true));
}

/// Compare names the way people expect: case-insensitive, with numbers by value ("Clip 2"
/// before "Clip 10").
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = a.peek().copied().filter(char::is_ascii_digit) {
                    na.push(c);
                    a.next();
                }
                let mut nb = String::new();
                while let Some(c) = b.peek().copied().filter(char::is_ascii_digit) {
                    nb.push(c);
                    b.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                a.next();
                b.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::natural_cmp;

    #[test]
    fn names_sort_naturally() {
        let mut v = vec!["clip 10", "Clip 2", "airhorn", "Bruh", "clip 1"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["airhorn", "Bruh", "clip 1", "Clip 2", "clip 10"]);
    }
}
