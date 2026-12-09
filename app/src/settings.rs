//! Persistent settings and where Yappatone keeps its files.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use yappatone_core::engine::{EngineConfig, Flags, Levels};
use yappatone_tts::TtsConfig;

/// Where settings, voices, sounds and scripts live.
#[derive(Debug, Clone)]
pub struct Paths {
    pub root: PathBuf,
    /// Running from a portable folder: data stays beside the program, and nothing is added
    /// to the app menu.
    pub portable: bool,
}

impl Paths {
    /// A `portable` file (or folder) next to the executable keeps all data beside it,
    /// otherwise the platform's data folder is used
    /// (`~/.local/share/yappatone`, `%APPDATA%\Yappatone`, `~/Library/Application Support/Yappatone`).
    pub fn detect() -> Self {
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf))
            && dir.join("portable").exists() {
                return Self { root: dir.join("data"), portable: true };
            }
        if let Ok(dir) = std::env::var("YAPPATONE_DATA") {
            return Self { root: PathBuf::from(dir), portable: false };
        }
        let root = directories::ProjectDirs::from("", "", "Yappatone")
            .map(|d| d.data_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from("yappatone-data"));
        Self { root, portable: false }
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        for d in [self.root.clone(), self.sounds_dir(), self.scripts_dir(), self.clips_dir()] {
            fs::create_dir_all(d)?;
        }
        Ok(())
    }

    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    pub fn voices_file(&self) -> PathBuf {
        self.root.join("voices.json")
    }
    pub fn sounds_dir(&self) -> PathBuf {
        self.root.join("sounds")
    }
    pub fn clips_dir(&self) -> PathBuf {
        self.root.join("sounds").join("clips")
    }
    /// Held while Yappatone runs, so only one copy runs at a time.
    pub fn lock_file(&self) -> PathBuf {
        self.root.join("yappatone.lock")
    }
    /// A second start creates this to ask the running copy to show its window.
    pub fn show_request_file(&self) -> PathBuf {
        self.root.join("show-window")
    }
    pub fn commands_file(&self) -> PathBuf {
        self.root.join("commands.json")
    }
    pub fn vosk_dir(&self) -> PathBuf {
        self.root.join("vosk")
    }
    /// Programs Yappatone downloaded itself (OpenSAPI4, Piper, eSpeak NG).
    pub fn tools_dir(&self) -> PathBuf {
        self.root.join("tools")
    }
    pub fn temp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }
    pub fn scripts_dir(&self) -> PathBuf {
        self.root.join("scripts")
    }
}

/// Everything the user can set, saved as JSON.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub engine: EngineConfig,
    /// The user explicitly chose "Off" for the virtual mic output.
    pub mic_output_off: bool,
    /// Leave the virtual mic in place when Yappatone exits (Linux).
    pub keep_vmic: bool,
    /// Create the virtual mic automatically at start (Linux).
    pub auto_vmic: bool,
    pub flags: Flags,
    pub levels: Levels,
    pub tts: TtsConfig,
    pub page: i32,
    /// Soundboard view: 0 small pads, 1 pads, 2 large pads, 3 list.
    pub pad_size: i32,
    /// Soundboard order: 0 date added, 1 name, 2 length, 3 colour.
    pub sort_by: i32,
    /// Soundboard order reversed (newest, Z to A, longest first…).
    pub sort_desc: bool,
    /// The single sort setting of 0.1.0 (0 date, 1 newest, 2 name, 3 length, 4 colour).
    /// Read once and turned into `sort_by` and `sort_desc`.
    #[serde(skip_serializing)]
    sound_sort: Option<i32>,
    /// Closing the window keeps Yappatone running in the tray.
    pub close_to_tray: bool,
    /// The soundboard tab that was open.
    pub sound_tab: String,
    /// The online sound search provider that was picked.
    pub online_provider: usize,
    /// Master switch: sounds go to the virtual mic.
    pub sounds_to_mic: bool,
    /// The user's own Freesound API key.
    pub freesound_key: String,
    /// Program used by "Open in external editor".
    pub external_editor: String,
    /// "Even out" target loudness.
    pub target_lufs: f32,
    pub speak: SpeakPrefs,
    pub listen: ListenPrefs,
    /// Keys for app actions (see keys::APP_KEYS), by action id.
    pub keybinds: std::collections::BTreeMap<String, String>,
    /// Hotkeys that switch to a voice, by voice name.
    pub voice_hotkeys: std::collections::BTreeMap<String, String>,
}

/// Voice-command listening settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ListenPrefs {
    pub enabled: bool,
    /// 0 always, 1 push-to-talk, 2 wake word.
    pub mode: i32,
    pub wake_word: String,
    pub push_to_talk: Option<String>,
    pub allow_extra_words: bool,
}

impl Default for ListenPrefs {
    fn default() -> Self {
        Self { enabled: false, mode: 0, wake_word: "computer".into(), push_to_talk: None, allow_extra_words: true }
    }
}

/// What the Speak page remembers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SpeakPrefs {
    pub engine: String,
    /// Chosen voice per engine.
    pub voices: std::collections::HashMap<String, String>,
    /// Parameter values per engine.
    pub params: std::collections::HashMap<String, std::collections::BTreeMap<String, f32>>,
    pub to_mic: bool,
    pub to_me: bool,
    /// Speech goes through the current voice's effects.
    pub through_fx: bool,
}

impl Default for SpeakPrefs {
    fn default() -> Self {
        Self { engine: "gtts".into(), voices: Default::default(), params: Default::default(), to_mic: true, to_me: true, through_fx: true }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            engine: EngineConfig { buffer_frames: 256, ..Default::default() },
            mic_output_off: false,
            keep_vmic: false,
            auto_vmic: true,
            flags: Flags::default(),
            levels: Levels::default(),
            tts: TtsConfig::default(),
            page: 0,
            pad_size: 1,
            sort_by: 0,
            sort_desc: false,
            sound_sort: None,
            close_to_tray: true,
            sound_tab: String::new(),
            online_provider: 0,
            sounds_to_mic: true,
            freesound_key: String::new(),
            external_editor: "audacity".into(),
            target_lufs: -16.0,
            speak: SpeakPrefs::default(),
            listen: ListenPrefs::default(),
            keybinds: Default::default(),
            voice_hotkeys: Default::default(),
        }
    }
}

impl Settings {
    pub fn load(paths: &Paths) -> Self {
        let file = paths.settings_file();
        match fs::read_to_string(&file) {
            Ok(s) => match serde_json::from_str::<Settings>(&s) {
                Ok(mut settings) => {
                    // Everything comes back as it was, except a panic mute.
                    settings.flags.killed = false;
                    if let Some(old) = settings.sound_sort.take() {
                        (settings.sort_by, settings.sort_desc) = match old {
                            1 => (0, true),
                            2..=4 => (old - 1, false),
                            _ => (0, false),
                        };
                    }
                    settings
                }
                Err(e) => {
                    log::warn!("{} is invalid ({e}); using defaults", file.display());
                    let _ = fs::copy(&file, file.with_extension("json.bak"));
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        }
    }

    pub fn save(&self, paths: &Paths) -> anyhow::Result<()> {
        write_json_atomic(&paths.settings_file(), self)
    }
}

/// Write JSON to a temp file and rename it over the target, so a crash never leaves half a file.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    fs::rename(&tmp, path)?;
    Ok(())
}
