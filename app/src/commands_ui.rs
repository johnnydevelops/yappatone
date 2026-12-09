//! Voice commands and hotkeys: the command set, recognition, hotkeys and running actions.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::Receiver;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use yappatone_commands::hotkeys::{HotkeyBackend, HotkeyEvent};
use yappatone_commands::recognizer::{ListenMode, Listener, ListenerConfig, ListenerEvent, Vosk};
use yappatone_commands::runner::{Runner, RunnerEvent};
use yappatone_commands::{Action, Command, CommandSet, Hotkey, MatchOptions, Modifiers, MouseButton, Profile, keys, phrases};
use yappatone_core::engine::{EngineCmd, MonitorSource, PlayMode};

use crate::app::{App, Shared};
use crate::settings::write_json_atomic;
use crate::work::Work;
use crate::*;

/// What a captured hotkey is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyTarget {
    Command,
    Sound,
    Voice,
    PushToTalk,
    /// An app action on the Keys page.
    AppKey(&'static str),
}

/// What a registered hotkey does.
#[derive(Debug, Clone, PartialEq)]
enum Binding {
    Command(String),
    Sound(String),
    Voice(String),
    PushToTalk,
    AppKey(&'static str),
}

const SOUNDS_PROFILE: &str = "Sounds";
const VOICES_PROFILE: &str = "Voice hotkeys";
const LOG_LINES: usize = 60;

const ACTION_KINDS: [&str; 21] = [
    "Play sound",
    "Stop sound",
    "Stop all sounds",
    "Switch voice",
    "Toggle voice FX",
    "Voice FX on/off",
    "Toggle mic",
    "Mic on/off",
    "Toggle hear myself",
    "Private mode on/off",
    "Say",
    "Press keys",
    "Hold key down",
    "Release key",
    "Type text",
    "Mouse click",
    "Wait",
    "Start program",
    "Run script function",
    "Set volume",
    "Show message",
];

pub struct Cmds {
    /// The user's own profiles (saved to commands.json).
    pub set: CommandSet,
    pub profile: usize,
    pub command: Option<usize>,
    hotkeys: Option<Box<dyn HotkeyBackend>>,
    hotkey_rx: Option<Receiver<HotkeyEvent>>,
    /// Everything with a key. `None`: the key is picked in the desktop's settings.
    bindings: Vec<(Binding, Option<Hotkey>)>,
    /// Keys held down in the window (in-app keys), with the bindings they started.
    window_held: Vec<(String, Vec<u32>)>,
    pub backend_name: String,
    /// Last seen counter of the desktop's "registered without a key" list.
    unassigned_seen: u64,
    /// The "set key" dialog is reading the key from the keyboard itself.
    physical_capture: bool,
    runner: Runner,
    listener: Option<Arc<Listener>>,
    /// Shared with the mic forwarding thread.
    listener_slot: Arc<Mutex<Option<Arc<Listener>>>>,
    loading_listener: bool,
    pub capture: Option<HotkeyTarget>,
    log: Vec<(String, i32)>,
    heard: String,
    download: Option<Arc<AtomicBool>>,
    progress: f32,
    status: String,
    dirty: bool,
}

impl Cmds {
    pub fn new() -> Self {
        Self {
            set: CommandSet::default(),
            profile: 0,
            command: None,
            hotkeys: None,
            hotkey_rx: None,
            bindings: Vec::new(),
            window_held: Vec::new(),
            backend_name: "not started".into(),
            unassigned_seen: 0,
            physical_capture: false,
            runner: Runner::new(),
            listener: None,
            listener_slot: Arc::new(Mutex::new(None)),
            loading_listener: false,
            capture: None,
            log: Vec::new(),
            heard: String::new(),
            download: None,
            progress: 0.0,
            status: String::new(),
            dirty: false,
        }
    }
}

impl Default for Cmds {
    fn default() -> Self {
        Self::new()
    }
}

/// Turn the text of a Slint key event into a key code name ("KeyA", "F5"…), if it's a key we can bind.
fn key_from_slint(text: &str) -> Option<&'static keys::KeyInfo> {
    use slint::platform::Key;
    let c = text.chars().next()?;
    let special: &[(Key, &str)] = &[
        (Key::F1, "F1"), (Key::F2, "F2"), (Key::F3, "F3"), (Key::F4, "F4"), (Key::F5, "F5"), (Key::F6, "F6"),
        (Key::F7, "F7"), (Key::F8, "F8"), (Key::F9, "F9"), (Key::F10, "F10"), (Key::F11, "F11"), (Key::F12, "F12"),
        (Key::F13, "F13"), (Key::F14, "F14"), (Key::F15, "F15"), (Key::F16, "F16"), (Key::F17, "F17"), (Key::F18, "F18"),
        (Key::F19, "F19"), (Key::F20, "F20"), (Key::F21, "F21"), (Key::F22, "F22"), (Key::F23, "F23"), (Key::F24, "F24"),
        (Key::Return, "Enter"), (Key::Tab, "Tab"), (Key::Backspace, "Backspace"), (Key::Delete, "Delete"),
        (Key::Insert, "Insert"), (Key::Home, "Home"), (Key::End, "End"), (Key::PageUp, "PageUp"), (Key::PageDown, "PageDown"),
        (Key::UpArrow, "ArrowUp"), (Key::DownArrow, "ArrowDown"), (Key::LeftArrow, "ArrowLeft"), (Key::RightArrow, "ArrowRight"),
        (Key::Space, "Space"), (Key::Pause, "Pause"), (Key::ScrollLock, "ScrollLock"), (Key::SysReq, "PrintScreen"),
    ];
    for (k, name) in special {
        if char::from(*k) == c {
            return keys::lookup(name);
        }
    }
    let modifiers = [Key::Control, Key::ControlR, Key::Alt, Key::AltGr, Key::Shift, Key::ShiftR, Key::Meta, Key::MetaR];
    if modifiers.iter().any(|m| char::from(*m) == c) {
        return None;
    }
    if c.is_ascii_graphic() {
        return keys::lookup(&c.to_ascii_lowercase().to_string());
    }
    None
}

fn action_from_kind(i: usize) -> Option<Action> {
    Some(match i {
        0 => Action::PlaySound { sound: String::new() },
        1 => Action::StopSound { sound: String::new() },
        2 => Action::StopAllSounds,
        3 => Action::SetVoice { voice: String::new() },
        4 => Action::ToggleVoiceFx,
        5 => Action::SetVoiceFx { on: true },
        6 => Action::ToggleMic,
        7 => Action::SetMic { on: true },
        8 => Action::ToggleHearMyself,
        9 => Action::SetPrivate { on: true },
        10 => Action::Say { text: String::new(), engine: None, voice: None, to_mic: true },
        11 => Action::PressKeys { keys: String::new() },
        12 => Action::HoldKey { key: String::new() },
        13 => Action::ReleaseKey { key: String::new() },
        14 => Action::TypeText { text: String::new() },
        15 => Action::MouseClick { button: MouseButton::Left },
        16 => Action::Wait { ms: 500 },
        17 => Action::RunProgram { program: String::new(), args: Vec::new() },
        18 => Action::RunScript { function: String::new() },
        19 => Action::SetVolume { bus: "sfx_mic".into(), db: 0.0 },
        20 => Action::Notify { text: String::new() },
        _ => return None,
    })
}

fn on_off(on: bool) -> String {
    if on { "on".into() } else { "off".into() }
}

fn parse_on(v: &str) -> bool {
    !matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "false" | "0" | "no")
}

/// (kind label, value text, hint, has value)
fn describe(a: &Action) -> (&'static str, String, &'static str, bool) {
    match a {
        Action::PlaySound { sound } => ("Play sound", sound.clone(), "sound name", true),
        Action::StopSound { sound } => ("Stop sound", sound.clone(), "sound name", true),
        Action::StopAllSounds => ("Stop all sounds", String::new(), "", false),
        Action::SetVoice { voice } => ("Switch voice", voice.clone(), "voice name", true),
        Action::ToggleVoiceFx => ("Toggle voice FX", String::new(), "", false),
        Action::SetVoiceFx { on } => ("Voice FX", on_off(*on), "on or off", true),
        Action::ToggleMic => ("Toggle mic", String::new(), "", false),
        Action::SetMic { on } => ("Mic", on_off(*on), "on or off", true),
        Action::ToggleHearMyself => ("Toggle hear myself", String::new(), "", false),
        Action::SetPrivate { on } => ("Private mode", on_off(*on), "on or off", true),
        Action::Say { text, .. } => ("Say", text.clone(), "what to say", true),
        Action::PressKeys { keys } => ("Press keys", keys.clone(), "e.g. ctrl+shift+m", true),
        Action::HoldKey { key } => ("Hold key down", key.clone(), "e.g. w", true),
        Action::ReleaseKey { key } => ("Release key", key.clone(), "e.g. w", true),
        Action::TypeText { text } => ("Type text", text.clone(), "text to type", true),
        Action::MouseClick { button } => (
            "Mouse click",
            match button {
                MouseButton::Left => "left",
                MouseButton::Right => "right",
                MouseButton::Middle => "middle",
            }
            .into(),
            "left, right or middle",
            true,
        ),
        Action::Wait { ms } => ("Wait (ms)", ms.to_string(), "milliseconds", true),
        Action::RunProgram { program, args } => {
            let mut v = program.clone();
            for a in args {
                v.push(' ');
                if a.contains(' ') {
                    v.push_str(&format!("\"{a}\""));
                } else {
                    v.push_str(a);
                }
            }
            ("Start program", v, "program and arguments", true)
        }
        Action::RunScript { function } => ("Run script function", function.clone(), "function name", true),
        Action::SetVolume { bus, db } => ("Set volume", format!("{bus} {db}"), "bus dB, e.g. sfx_mic -6", true),
        Action::Notify { text } => ("Show message", text.clone(), "message", true),
    }
}

/// Split "program arg 'two words'" into parts (simple quoting, no shell).
fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            (_, c) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn set_value(a: &mut Action, v: &str) {
    match a {
        Action::PlaySound { sound } | Action::StopSound { sound } => *sound = v.trim().into(),
        Action::SetVoice { voice } => *voice = v.trim().into(),
        Action::SetVoiceFx { on } | Action::SetMic { on } | Action::SetPrivate { on } => *on = parse_on(v),
        Action::Say { text, .. } | Action::TypeText { text } | Action::Notify { text } => *text = v.into(),
        Action::PressKeys { keys } => *keys = v.trim().into(),
        Action::HoldKey { key } | Action::ReleaseKey { key } => *key = v.trim().into(),
        Action::MouseClick { button } => {
            *button = match v.trim().to_ascii_lowercase().as_str() {
                "right" => MouseButton::Right,
                "middle" => MouseButton::Middle,
                _ => MouseButton::Left,
            }
        }
        Action::Wait { ms } => *ms = v.trim().parse().unwrap_or(*ms),
        Action::RunProgram { program, args } => {
            let mut parts = split_args(v).into_iter();
            *program = parts.next().unwrap_or_default();
            *args = parts.collect();
        }
        Action::RunScript { function } => *function = v.trim().into(),
        Action::SetVolume { bus, db } => {
            let mut parts = v.split_whitespace();
            if let Some(b) = parts.next() {
                *bus = b.into();
            }
            if let Some(d) = parts.next().and_then(|d| d.parse().ok()) {
                *db = d;
            }
        }
        _ => {}
    }
}

impl App {
    pub(crate) fn commands_init(&mut self) {
        self.cmds.set = std::fs::read_to_string(self.paths.commands_file())
            .ok()
            .and_then(|s| serde_json::from_str(&s).map_err(|e| log::warn!("commands.json: {e}")).ok())
            .unwrap_or_else(|| CommandSet { profiles: vec![Profile::example()] });
        // Screenshot runs never touch the desktop's shortcut system.
        let backend = if std::env::var_os("YAPPATONE_SNAPSHOT").is_some() {
            Err(anyhow::anyhow!("disabled while taking a snapshot"))
        } else {
            yappatone_commands::hotkeys::auto_backend()
        };
        match backend {
            Ok((backend, rx)) => {
                // Only worth showing when hotkeys don't work as well as they could.
                self.cmds.backend_name.clear();
                self.cmds.hotkeys = Some(backend);
                self.cmds.hotkey_rx = Some(rx);
            }
            Err(_) if std::env::var_os("YAPPATONE_SNAPSHOT").is_some() => self.cmds.backend_name.clear(),
            Err(e) => {
                log::warn!("global hotkeys: {e:#}");
                self.cmds.backend_name = if cfg!(target_os = "linux") {
                    "Keys only work while Yappatone's window is active. For keys that work everywhere, add yourself to the input group (see the README).".into()
                } else {
                    format!("Keys only work while Yappatone's window is active. {e}")
                };
            }
        }
        self.register_hotkeys();
        if self.settings.listen.enabled {
            self.start_listener();
        }
        self.refresh_commands();
    }

    /// Profiles made from sounds (trigger phrases) and voices (hotkeys), not saved with the user's.
    fn generated_profiles(&self) -> Vec<Profile> {
        let sounds = Profile {
            name: SOUNDS_PROFILE.into(),
            enabled: true,
            commands: self
                .board
                .library
                .sounds
                .iter()
                .filter(|e| !e.triggers.is_empty())
                .map(|e| Command {
                    id: format!("sound:{}", e.id),
                    name: e.name.clone(),
                    phrases: e.triggers.clone(),
                    actions: vec![Action::PlaySound { sound: e.id.clone() }],
                    ..Command::default()
                })
                .collect(),
        };
        let voices = Profile {
            name: VOICES_PROFILE.into(),
            enabled: true,
            commands: self
                .settings
                .voice_hotkeys
                .iter()
                .filter_map(|(name, hk)| {
                    Some(Command {
                        id: format!("voice:{name}"),
                        name: format!("Switch to {name}"),
                        hotkey: Some(hk.parse().ok()?),
                        actions: vec![Action::SetVoice { voice: name.clone() }],
                        ..Command::default()
                    })
                })
                .collect(),
        };
        vec![sounds, voices]
    }

    fn full_set(&self) -> CommandSet {
        let mut set = self.cmds.set.clone();
        set.profiles.extend(self.generated_profiles());
        set
    }

    /// Something that affects commands changed (sound triggers, hotkeys, profiles).
    pub(crate) fn commands_changed(&mut self) {
        self.cmds.dirty = true;
        if let Some(l) = &self.cmds.listener {
            l.update_commands(&self.full_set());
        }
        self.register_hotkeys();
        self.refresh_commands();
        self.refresh_keys();
    }

    fn register_hotkeys(&mut self) {
        let desktop = self.cmds.hotkeys.as_ref().is_some_and(|b| b.desktop_keys());
        let mut bindings: Vec<(Binding, Option<Hotkey>)> = Vec::new();
        for c in self.cmds.set.active() {
            if let Some(hk) = &c.hotkey {
                bindings.push((Binding::Command(c.id.clone()), Some(hk.clone())));
            }
        }
        for e in &self.board.library.sounds {
            if let Some(hk) = e.hotkey.as_deref().and_then(|h| h.parse::<Hotkey>().ok()) {
                bindings.push((Binding::Sound(e.id.clone()), Some(hk)));
            }
        }
        for (name, hk) in &self.settings.voice_hotkeys {
            if let Ok(hk) = hk.parse::<Hotkey>() {
                bindings.push((Binding::Voice(name.clone()), Some(hk)));
            }
        }
        // Yappatone's own actions. With desktop shortcuts they're all registered, and their
        // keys are picked in the desktop's settings (a key set here before is suggested).
        for (id, _, _) in crate::keys::APP_KEYS {
            let hk = self.settings.keybinds.get(*id).and_then(|h| h.parse::<Hotkey>().ok());
            if desktop || hk.is_some() {
                bindings.push((Binding::AppKey(id), hk));
            }
        }
        if self.settings.listen.mode == 1
            && let Some(hk) = self.settings.listen.push_to_talk.as_deref().and_then(|h| h.parse::<Hotkey>().ok()) {
                bindings.push((Binding::PushToTalk, Some(hk)));
            }
        if bindings == self.cmds.bindings {
            return;
        }
        let Some(backend) = self.cmds.hotkeys.as_mut() else {
            self.cmds.bindings = bindings;
            return;
        };
        backend.unregister_all();
        let mut errors = Vec::new();
        for (i, (binding, hk)) in bindings.iter().enumerate() {
            // Stable names and readable descriptions, shown in the desktop's shortcut settings.
            let (name, description) = match binding {
                Binding::Command(id) => (
                    format!("command.{id}"),
                    format!("Voice command: {}", self.cmds.set.find(id).map(|c| c.name.as_str()).unwrap_or("command")),
                ),
                Binding::Sound(id) => (
                    format!("sound.{id}"),
                    format!("Soundboard sound: {}", self.board.library.get(id).map(|e| e.name.as_str()).unwrap_or("sound")),
                ),
                Binding::Voice(name) => (format!("voice.{name}"), format!("Voice: {name}")),
                Binding::PushToTalk => ("listen.hold".into(), "Hold to give voice commands".into()),
                Binding::AppKey(id) => (
                    format!("app.{id}"),
                    crate::keys::APP_KEYS.iter().find(|(k, _, _)| k == id).map(|(_, n, _)| (*n).to_string()).unwrap_or_default(),
                ),
            };
            let result = match (binding, hk) {
                (Binding::AppKey(_), hk) => backend.register_desktop(i as u32, &name, &description, hk.as_ref()),
                (_, Some(hk)) => backend.register_named(i as u32, &name, &description, hk),
                (_, None) => Ok(()),
            };
            if let Err(e) = result {
                errors.push(format!("{description}: {e}"));
            }
        }
        if let Err(e) = backend.commit() {
            errors.push(format!("{e:#}"));
        }
        self.cmds.bindings = bindings;
        for e in errors {
            self.cmd_log(&format!("Couldn't set a hotkey. {e}"), 2);
        }
    }

    /// Whether the desktop sets the keys of Yappatone's own actions.
    pub(crate) fn desktop_keys(&self) -> bool {
        self.cmds.hotkeys.as_ref().is_some_and(|b| b.desktop_keys())
    }

    /// The key the desktop gives one of Yappatone's actions ("" when it has none).
    pub(crate) fn desktop_key(&self, app_key: &str) -> String {
        self.cmds
            .hotkeys
            .as_ref()
            .and_then(|b| b.desktop_status().triggers.get(&format!("app.{app_key}")).cloned())
            .unwrap_or_default()
    }

    /// A key pressed or released in Yappatone's window. Without global hotkeys these are the
    /// only keys there are.
    pub(crate) fn window_key(&mut self, text: &str, mods: Modifiers, pressed: bool) {
        if self.cmds.hotkeys.is_some() || self.cmds.capture.is_some() {
            return;
        }
        let Some(info) = key_from_slint(text) else { return };
        let code = yappatone_commands::hotkeys::held_keypad_key().and_then(keys::lookup).unwrap_or(info).code.to_string();
        if pressed {
            let hk = Hotkey::new(mods, &code);
            let ids: Vec<u32> = self
                .cmds
                .bindings
                .iter()
                .enumerate()
                .filter(|(_, (_, k))| k.as_ref() == Some(&hk))
                .map(|(i, _)| i as u32)
                .collect();
            if ids.is_empty() || self.cmds.window_held.iter().any(|(c, _)| *c == code) {
                return; // not bound, or auto-repeat
            }
            self.cmds.window_held.push((code, ids.clone()));
            for id in ids {
                self.on_hotkey(HotkeyEvent { id, pressed: true });
            }
        } else if let Some(i) = self.cmds.window_held.iter().position(|(c, _)| *c == code) {
            let (_, ids) = self.cmds.window_held.remove(i);
            for id in ids {
                self.on_hotkey(HotkeyEvent { id, pressed: false });
            }
        }
    }

    pub(crate) fn hotkey_uses(&self) -> Vec<(String, String)> {
        let mut uses = Vec::new();
        let label = |h: &str| h.parse::<Hotkey>().ok().map(|h| h.label());
        for c in self.cmds.set.active() {
            if let Some(h) = &c.hotkey {
                uses.push((h.label(), format!("command \"{}\"", c.name)));
            }
        }
        for e in &self.board.library.sounds {
            if let Some(l) = e.hotkey.as_deref().and_then(label) {
                uses.push((l, format!("sound \"{}\"", e.name)));
            }
        }
        for (name, h) in &self.settings.voice_hotkeys {
            if let Some(l) = label(h) {
                uses.push((l, format!("voice \"{name}\"")));
            }
        }
        for (id, h) in &self.settings.keybinds {
            if let (Some(l), Some((_, name, _))) = (label(h), crate::keys::APP_KEYS.iter().find(|(k, _, _)| k == id)) {
                uses.push((l, (*name).to_string()));
            }
        }
        uses
    }

    fn cmd_log(&mut self, text: &str, kind: i32) {
        self.cmds.log.push((text.to_string(), kind));
        if self.cmds.log.len() > LOG_LINES {
            self.cmds.log.remove(0);
        }
        if let Some(ui) = self.ui.upgrade() {
            let items: Vec<LogItem> = self.cmds.log.iter().map(|(t, k)| LogItem { text: t.into(), kind: *k }).collect();
            ui.global::<CommandsState>().set_log(ModelRc::new(VecModel::from(items)));
        }
    }

    // ---------- recognition ----------

    fn vosk_ready(&self) -> bool {
        let dir = self.paths.vosk_dir();
        yappatone_commands::recognizer::find_library(None, std::slice::from_ref(&dir)).is_some() && dir.join("model").join("conf").exists()
    }

    fn listener_config(&self) -> ListenerConfig {
        let l = &self.settings.listen;
        ListenerConfig {
            mode: match l.mode {
                1 => ListenMode::PushToTalk,
                2 if !l.wake_word.trim().is_empty() => ListenMode::WakeWord(l.wake_word.trim().to_string()),
                _ => ListenMode::Always,
            },
            min_confidence: 0.4,
            matching: MatchOptions { allow_extra_words: l.allow_extra_words, ..MatchOptions::default() },
        }
    }

    fn start_listener(&mut self) {
        if self.cmds.listener.is_some() || self.cmds.loading_listener {
            return;
        }
        if !self.vosk_ready() {
            self.cmds.status = "Speech recognition isn't installed".into();
            return;
        }
        self.cmds.loading_listener = true;
        self.cmds.status = "Loading the speech model…".into();
        let dir = self.paths.vosk_dir();
        let set = self.full_set();
        let config = self.listener_config();
        self.spawn(move |tx| {
            let result = Vosk::load(None, std::slice::from_ref(&dir), &dir.join("model"))
                .map(|v| Arc::new(Listener::start(v, &set, config)))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Work::Listener(result));
        });
    }

    pub(crate) fn on_listener(&mut self, result: Result<Arc<Listener>, String>) {
        self.cmds.loading_listener = false;
        match result {
            Ok(l) if self.settings.listen.enabled => {
                *self.cmds.listener_slot.lock().unwrap() = Some(l.clone());
                self.cmds.listener = Some(l);
                self.cmds.status = "Listening".into();
            }
            Ok(_) => {}
            Err(e) => {
                self.cmds.status = format!("Couldn't start speech recognition: {e}");
                self.settings.listen.enabled = false;
            }
        }
        self.refresh_commands();
    }

    fn stop_listener(&mut self) {
        *self.cmds.listener_slot.lock().unwrap() = None;
        self.cmds.listener = None;
        self.cmds.status = "Not listening".into();
    }

    /// Feed the engine's raw mic into the recognizer (call after every engine start).
    pub(crate) fn start_mic_forwarder(&mut self) {
        let Some(engine) = self.audio.engine() else { return };
        let Some(mut tap) = engine.take_mic_tap() else { return };
        let rate = engine.sample_rate();
        let slot = self.cmds.listener_slot.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::with_capacity(rate as usize / 10);
            while !tap.is_abandoned() {
                std::thread::sleep(Duration::from_millis(40));
                let n = tap.slots();
                let Ok(chunk) = tap.read_chunk(n) else { continue };
                let listener = slot.lock().unwrap().clone();
                if let Some(l) = listener {
                    buf.clear();
                    let (a, b) = chunk.as_slices();
                    buf.extend_from_slice(a);
                    buf.extend_from_slice(b);
                    l.push(&buf, rate);
                }
                chunk.commit_all();
            }
        });
    }

    fn download_recognizer(&mut self) {
        if self.cmds.download.is_some() {
            return;
        }
        let Some(lib_url) = yappatone_commands::download::library_url() else {
            self.toast("Not available on this system yet", true);
            return;
        };
        let dir = self.paths.vosk_dir();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cmds.download = Some(cancel.clone());
        self.cmds.progress = 0.0;
        self.cmds.status = "Downloading the speech engine…".into();
        self.spawn(move |tx| {
            let run = || -> anyhow::Result<()> {
                let tx2 = tx.clone();
                yappatone_commands::download::download_and_unzip(lib_url, &dir, |got, total| {
                    let _ = tx2.send(Work::VoskProgress(0.3 * total.map(|t| got as f32 / t as f32).unwrap_or(0.0)));
                }, &cancel)?;
                let tx3 = tx.clone();
                yappatone_commands::download::download_and_unzip(yappatone_commands::download::MODEL_SMALL_EN_URL, &dir.join("model"), |got, total| {
                    let _ = tx3.send(Work::VoskProgress(0.3 + 0.7 * total.map(|t| got as f32 / t as f32).unwrap_or(0.0)));
                }, &cancel)?;
                Ok(())
            };
            let _ = tx.send(Work::VoskDone(run().map_err(|e| format!("{e:#}"))));
        });
        self.refresh_commands();
    }

    pub(crate) fn on_vosk_progress(&mut self, p: f32) {
        self.cmds.progress = p;
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<CommandsState>().set_download_progress(p);
        }
    }

    pub(crate) fn on_vosk_done(&mut self, result: Result<(), String>) {
        self.cmds.download = None;
        match result {
            Ok(()) => {
                self.cmds.status = "Ready".into();
                self.toast("Speech recognition installed", false);
            }
            Err(e) => self.cmds.status = format!("Download failed: {e}"),
        }
        self.refresh_commands();
    }

    // ---------- running ----------

    /// Run a command's actions (press = true), or its release actions in hold mode.
    fn run_command(&mut self, id: &str, press: bool) {
        let set = self.full_set();
        let Some(c) = set.profiles.iter().flat_map(|p| &p.commands).find(|c| c.id == id) else { return };
        let actions = if press { c.actions.clone() } else if c.hold_mode { c.release_actions.clone() } else { return };
        if press {
            self.cmd_log(&format!("Running \"{}\"", c.name), 1);
        }
        self.cmds.runner.run(id, actions);
    }

    /// Do an app-level action (from commands, scripts or the runner).
    pub(crate) fn perform(&mut self, action: Action) {
        let flags = &mut self.settings.flags;
        let mut flags_changed = true;
        match action {
            Action::PlaySound { sound } => {
                flags_changed = false;
                match self.board.library.find(&sound).map(|e| e.id.clone()) {
                    Some(id) => self.play_sound(&id, false),
                    None => self.cmd_log(&format!("No sound called \"{sound}\""), 2),
                }
            }
            Action::StopSound { sound } => {
                flags_changed = false;
                if let Some(id) = self.board.library.find(&sound).map(|e| e.id.clone()) {
                    self.stop_sound(&id);
                }
            }
            Action::StopAllSounds => {
                flags_changed = false;
                self.audio.send(EngineCmd::StopAll);
            }
            Action::SetVoice { voice } => {
                flags_changed = false;
                match self.doc.presets.iter().position(|p| p.name.eq_ignore_ascii_case(voice.trim())) {
                    Some(i) => {
                        self.select_preset(i);
                        self.toast(&format!("Switched to {}", self.doc.presets[i].name), false);
                    }
                    None => self.cmd_log(&format!("No voice called \"{voice}\""), 2),
                }
            }
            Action::ToggleVoiceFx => flags.voice_fx = !flags.voice_fx,
            Action::SetVoiceFx { on } => flags.voice_fx = on,
            Action::ToggleMic => flags.mic_live = !flags.mic_live,
            Action::SetMic { on } => flags.mic_live = on,
            Action::ToggleHearMyself => flags.hear_myself = !flags.hear_myself,
            Action::SetPrivate { on } => flags.private = on,
            Action::Say { text, voice, to_mic, .. } => {
                flags_changed = false;
                self.tts_say_routed(&text, voice, to_mic);
            }
            Action::RunScript { function } => {
                flags_changed = false;
                self.script_call(&function);
            }
            Action::SetVolume { bus, db } => {
                flags_changed = false;
                let l = &mut self.settings.levels;
                match bus.as_str() {
                    "input" => l.input_db = db,
                    "voice" => l.voice_db = db,
                    "sfx_mic" => l.sfx_to_mic_db = db,
                    "sfx_me" => l.sfx_to_me_db = db,
                    "sidetone" => l.sidetone_db = db,
                    "monitor" => l.monitor_db = db,
                    _ => self.cmd_log(&format!("Unknown volume \"{bus}\""), 2),
                }
                self.audio.set_levels(self.settings.levels);
                self.settings_dirty = true;
            }
            Action::Notify { text } => {
                flags_changed = false;
                self.toast(&text, false);
            }
            // Key presses, waits and programs run in the runner; send them there.
            other => {
                flags_changed = false;
                self.cmds.runner.run("script", vec![other]);
            }
        }
        if flags_changed {
            self.audio.set_flags(self.settings.flags);
            self.settings_dirty = true;
            self.refresh_flags_pub();
        }
    }

    /// Open the desktop's own shortcut settings (Wayland portal).
    pub(crate) fn open_desktop_shortcuts(&mut self) {
        if let Some(b) = self.cmds.hotkeys.as_mut() {
            b.open_settings();
        }
    }

    fn end_physical_capture(&mut self) {
        if std::mem::take(&mut self.cmds.physical_capture)
            && let Some(b) = self.cmds.hotkeys.as_mut()
        {
            b.end_capture();
        }
    }

    /// A bound key went down or up.
    fn on_hotkey(&mut self, ev: HotkeyEvent) {
        let Some((binding, _)) = self.cmds.bindings.get(ev.id as usize).cloned() else { return };
        match binding {
            Binding::Command(id) => self.run_command(&id, ev.pressed),
            Binding::Sound(id) => {
                let mode = self.board.library.get(&id).map(|e| e.mode).unwrap_or_default();
                if ev.pressed {
                    self.play_sound(&id, false);
                } else if mode == PlayMode::Hold {
                    self.stop_sound(&id);
                }
            }
            Binding::Voice(name) if ev.pressed => self.perform(Action::SetVoice { voice: name }),
            Binding::Voice(_) => {}
            Binding::AppKey(id) => self.run_app_key(id, ev.pressed),
            Binding::PushToTalk => {
                if let Some(l) = &self.cmds.listener {
                    l.set_active(ev.pressed);
                }
            }
        }
    }

    pub(crate) fn commands_tick(&mut self) {
        // A key recorded from the keyboard for the "set key" dialog.
        if self.cmds.physical_capture
            && let Some(hk) = self.cmds.hotkeys.as_mut().and_then(|b| b.take_captured())
        {
            self.finish_capture(Some(hk));
        }
        // What the desktop's shortcut system assigned.
        if let Some(b) = self.cmds.hotkeys.as_ref() {
            let st = b.desktop_status();
            if st.generation != self.cmds.unassigned_seen {
                self.cmds.unassigned_seen = st.generation;
                let text = if st.missing.is_empty() {
                    String::new()
                } else {
                    format!("No key from your desktop yet: {}", st.missing.join(", "))
                };
                if !st.missing.is_empty() {
                    self.toast("Some keys weren't set up by your desktop. See the Keys page.", true);
                }
                self.ui().global::<KeysState>().set_desktop_missing(text.into());
                self.refresh_keys();
            }
        }
        // Hotkeys.
        let events: Vec<HotkeyEvent> = self.cmds.hotkey_rx.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for ev in events {
            self.on_hotkey(ev);
        }
        // Recognition.
        let heard: Vec<ListenerEvent> = self.cmds.listener.as_ref().map(|l| l.events().try_iter().collect()).unwrap_or_default();
        for ev in heard {
            match ev {
                ListenerEvent::Heard { text, command, .. } => {
                    self.cmds.heard = text.clone();
                    match command {
                        Some(id) => {
                            self.cmd_log(&format!("Heard \"{text}\""), 0);
                            self.run_command(&id, true);
                        }
                        None if !text.is_empty() => self.cmd_log(&format!("Heard \"{text}\" (no command)"), 0),
                        None => {}
                    }
                }
                ListenerEvent::Partial(p) => self.cmds.heard = format!("{p}…"),
                ListenerEvent::Error(e) => self.cmd_log(&e, 2),
            }
            if let Some(ui) = self.ui.upgrade() {
                ui.global::<CommandsState>().set_heard(self.cmds.heard.clone().into());
            }
        }
        // Actions.
        let runner_events: Vec<RunnerEvent> = self.cmds.runner.events().try_iter().collect();
        for ev in runner_events {
            match ev {
                RunnerEvent::App { action, .. } => self.perform(action),
                RunnerEvent::Error { message, .. } => self.cmd_log(&message, 2),
                RunnerEvent::Finished { .. } => {}
            }
        }
        if self.cmds.dirty {
            self.cmds.dirty = false;
            if let Err(e) = write_json_atomic(&self.paths.commands_file(), &self.cmds.set) {
                log::error!("saving commands: {e:#}");
            }
        }
    }

    // ---------- hotkey capture ----------

    pub(crate) fn begin_hotkey_capture(&mut self, target: HotkeyTarget) {
        let what = match target {
            HotkeyTarget::Command => self.current_command().map(|c| format!("\"{}\"", c.name)),
            HotkeyTarget::Sound => self.board.selected.last().and_then(|id| self.board.library.get(id)).map(|e| format!("\"{}\"", e.name)),
            HotkeyTarget::Voice => Some(format!("switching to \"{}\"", self.doc.presets[self.doc.current].name)),
            HotkeyTarget::PushToTalk => Some("hold to talk".into()),
            HotkeyTarget::AppKey(id) => crate::keys::APP_KEYS.iter().find(|(k, _, _)| *k == id).map(|(_, name, _)| format!("\"{name}\"")),
        };
        let Some(what) = what else { return };
        self.cmds.capture = Some(target);
        // Read the key from the keyboard itself when we can (tells Keypad 0 from 0).
        self.cmds.physical_capture = self.cmds.hotkeys.as_mut().is_some_and(|b| b.begin_capture());
        let ui = self.ui();
        let s = ui.global::<CommandsState>();
        s.set_capture_for(what.into());
        s.set_capturing(true);
    }

    fn finish_capture(&mut self, hk: Option<Hotkey>) {
        let Some(target) = self.cmds.capture.take() else { return };
        self.end_physical_capture();
        self.ui().global::<CommandsState>().set_capturing(false);
        let label = hk.as_ref().map(|h| h.to_string());
        match target {
            HotkeyTarget::Command => {
                if let Some(c) = self.current_command_mut() {
                    c.hotkey = hk;
                }
            }
            HotkeyTarget::Sound => {
                if let Some(id) = self.board.selected.last().cloned() {
                    if let Some(e) = self.board.library.get_mut(&id) {
                        e.hotkey = label;
                    }
                    self.board.dirty = true;
                    self.refresh_board();
                }
            }
            HotkeyTarget::Voice => {
                let name = self.doc.presets[self.doc.current].name.clone();
                match label {
                    Some(l) => self.settings.voice_hotkeys.insert(name, l),
                    None => self.settings.voice_hotkeys.remove(&name),
                };
                self.settings_dirty = true;
                self.refresh_voice_hotkey();
            }
            HotkeyTarget::PushToTalk => {
                self.settings.listen.push_to_talk = label;
                self.settings_dirty = true;
            }
            HotkeyTarget::AppKey(id) => {
                match label {
                    Some(l) => self.settings.keybinds.insert(id.to_string(), l),
                    None => self.settings.keybinds.remove(id),
                };
                self.settings_dirty = true;
            }
        }
        self.commands_changed();
    }

    pub(crate) fn refresh_voice_hotkey(&self) {
        let ui = self.ui();
        let name = &self.doc.presets[self.doc.current].name;
        let label = self.settings.voice_hotkeys.get(name).and_then(|h| h.parse::<Hotkey>().ok()).map(|h| h.label()).unwrap_or_default();
        ui.global::<VoiceState>().set_hotkey(label.into());
    }

    // ---------- UI ----------

    fn profiles_view(&self) -> Vec<Profile> {
        let mut v = self.cmds.set.profiles.clone();
        v.extend(self.generated_profiles());
        v
    }

    fn is_user_profile(&self) -> bool {
        self.cmds.profile < self.cmds.set.profiles.len()
    }

    fn current_command(&self) -> Option<Command> {
        let p = self.profiles_view().into_iter().nth(self.cmds.profile)?;
        p.commands.get(self.cmds.command?).cloned()
    }

    fn current_command_mut(&mut self) -> Option<&mut Command> {
        let (p, c) = (self.cmds.profile, self.cmds.command?);
        self.cmds.set.profiles.get_mut(p)?.commands.get_mut(c)
    }

    pub(crate) fn refresh_commands(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<CommandsState>();
        let profiles = self.profiles_view();
        self.cmds.profile = self.cmds.profile.min(profiles.len().saturating_sub(1));
        let user = self.cmds.set.profiles.len();
        let items: Vec<ProfileItem> = profiles
            .iter()
            .enumerate()
            .map(|(i, p)| ProfileItem { name: p.name.clone().into(), enabled: p.enabled, count: p.commands.len() as i32, builtin: i >= user })
            .collect();
        s.set_profiles(ModelRc::new(VecModel::from(items)));
        s.set_profile(self.cmds.profile as i32);
        let editable = self.is_user_profile();
        s.set_editable(editable);
        let commands = profiles.get(self.cmds.profile).map(|p| p.commands.clone()).unwrap_or_default();
        if self.cmds.command.is_some_and(|c| c >= commands.len()) {
            self.cmds.command = None;
        }
        let rows: Vec<CommandItem> = commands
            .iter()
            .map(|c| CommandItem {
                name: c.name.clone().into(),
                phrases: c.phrases.join("\", \"").into(),
                hotkey: c.hotkey.as_ref().map(|h| h.label()).unwrap_or_default().into(),
                enabled: c.enabled,
            })
            .collect();
        s.set_commands(ModelRc::new(VecModel::from(rows)));
        s.set_command(self.cmds.command.map(|c| c as i32).unwrap_or(-1));
        if let Some(c) = self.cmds.command.and_then(|i| commands.get(i)) {
            s.set_cmd_name(c.name.clone().into());
            s.set_cmd_phrases(c.phrases.join("\n").into());
            s.set_cmd_hotkey(c.hotkey.as_ref().map(|h| h.label()).unwrap_or_default().into());
            s.set_cmd_hold(c.hold_mode);
            s.set_cmd_enabled(c.enabled);
            s.set_actions(ModelRc::new(VecModel::from(self.action_items(&c.actions))));
            s.set_release_actions(ModelRc::new(VecModel::from(self.action_items(&c.release_actions))));
            let mut n = 0;
            let mut bad = Vec::new();
            for p in &c.phrases {
                match phrases::expand(p) {
                    Ok(v) => n += v.len(),
                    Err(e) => bad.push(format!("{p}: {e}")),
                }
            }
            let preview = if !bad.is_empty() {
                format!("Problem: {}", bad.join("; "))
            } else if n == 0 {
                "[optional] and (this|that) are allowed".into()
            } else {
                format!("{} to say it", crate::util::count(n, "way"))
            };
            s.set_phrase_preview(preview.into());
        }
        s.set_action_kinds(ModelRc::new(VecModel::from(ACTION_KINDS.iter().map(|k| SharedString::from(*k)).collect::<Vec<_>>())));
        s.set_listening(self.cmds.listener.is_some());
        let ready = self.vosk_ready();
        s.set_recognizer_ready(ready);
        s.set_downloading(self.cmds.download.is_some());
        s.set_download_progress(self.cmds.progress);
        let status = if self.cmds.status.is_empty() {
            if ready { "Not listening".to_string() } else { "Speech recognition isn't installed".to_string() }
        } else {
            self.cmds.status.clone()
        };
        s.set_recognizer_status(status.into());
        s.set_mode(self.settings.listen.mode);
        s.set_wake_word(self.settings.listen.wake_word.clone().into());
        s.set_ptt_hotkey(self.settings.listen.push_to_talk.as_deref().and_then(|h| h.parse::<Hotkey>().ok()).map(|h| h.label()).unwrap_or_default().into());
        s.set_heard(self.cmds.heard.clone().into());
        s.set_hotkey_backend(self.cmds.backend_name.clone().into());
    }

    fn action_items(&self, actions: &[Action]) -> Vec<ActionItem> {
        let sounds: Vec<SharedString> = self.board.library.sounds.iter().map(|e| SharedString::from(e.name.as_str())).collect();
        let voices: Vec<SharedString> = self.doc.presets.iter().map(|p| SharedString::from(p.name.as_str())).collect();
        let onoff: Vec<SharedString> = vec!["On".into(), "Off".into()];
        actions
            .iter()
            .map(|a| {
                let (kind, value, hint, has_value) = describe(a);
                let choices = match a {
                    Action::PlaySound { .. } | Action::StopSound { .. } => sounds.clone(),
                    Action::SetVoice { .. } => voices.clone(),
                    Action::SetVoiceFx { .. } | Action::SetMic { .. } | Action::SetPrivate { .. } => onoff.clone(),
                    Action::MouseClick { .. } => vec!["Left".into(), "Right".into(), "Middle".into()],
                    _ => Vec::new(),
                };
                let (mode, choice) = match a {
                    Action::SetVoiceFx { on } | Action::SetMic { on } | Action::SetPrivate { on } => (1, if *on { 0 } else { 1 }),
                    Action::MouseClick { button } => (
                        1,
                        match button {
                            MouseButton::Left => 0,
                            MouseButton::Right => 1,
                            MouseButton::Middle => 2,
                        },
                    ),
                    Action::RunProgram { .. } => (2, -1),
                    _ => (0, -1),
                };
                // Show sound names rather than ids.
                let value = match a {
                    Action::PlaySound { sound } | Action::StopSound { sound } => self.board.library.find(sound).map(|e| e.name.clone()).unwrap_or(value),
                    _ => value,
                };
                ActionItem { kind: kind.into(), value: value.into(), hint: hint.into(), has_value, choices: ModelRc::new(VecModel::from(choices)), mode, choice }
            })
            .collect()
    }

    fn edit_actions(&mut self, list: i32, f: impl FnOnce(&mut Vec<Action>)) {
        if let Some(c) = self.current_command_mut() {
            f(if list == 0 { &mut c.actions } else { &mut c.release_actions });
            self.commands_changed();
        }
    }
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
    let s = ui.global::<CommandsState>();
    on!(s, on_select_profile, app, |a, i| {
        a.cmds.profile = i.max(0) as usize;
        a.cmds.command = None;
        a.refresh_commands();
    });
    on!(s, on_new_profile, app, |a| {
        a.cmds.set.profiles.push(Profile { name: "New profile".into(), ..Profile::default() });
        a.cmds.profile = a.cmds.set.profiles.len() - 1;
        a.cmds.command = None;
        a.commands_changed();
    });
    on!(s, on_rename_profile, app, |a, name| {
        let p = a.cmds.profile;
        if let Some(prof) = a.cmds.set.profiles.get_mut(p) {
            prof.name = name.trim().to_string();
            a.commands_changed();
        }
    });
    on!(s, on_delete_profile, app, |a| {
        if a.is_user_profile() {
            let p = a.cmds.profile;
            a.cmds.set.profiles.remove(p);
            a.cmds.profile = 0;
            a.cmds.command = None;
            a.commands_changed();
        }
    });
    on!(s, on_toggle_profile, app, |a, i, on| {
        if let Some(p) = a.cmds.set.profiles.get_mut(i as usize) {
            p.enabled = on;
            a.commands_changed();
        } else {
            a.toast("These are always on", false);
            a.refresh_commands();
        }
    });
    on!(s, on_select_command, app, |a, i| {
        a.cmds.command = Some(i.max(0) as usize);
        a.refresh_commands();
    });
    on!(s, on_new_command, app, |a| {
        let p = a.cmds.profile;
        if let Some(prof) = a.cmds.set.profiles.get_mut(p) {
            prof.commands.push(Command::default());
            a.cmds.command = Some(prof.commands.len() - 1);
            a.commands_changed();
        }
    });
    on!(s, on_delete_command, app, |a| {
        let (p, c) = (a.cmds.profile, a.cmds.command);
        if let (Some(prof), Some(c)) = (a.cmds.set.profiles.get_mut(p), c) {
            if c < prof.commands.len() {
                prof.commands.remove(c);
            }
            a.cmds.command = None;
            a.commands_changed();
        }
    });
    on!(s, on_duplicate_command, app, |a| {
        let (p, c) = (a.cmds.profile, a.cmds.command);
        if let (Some(prof), Some(c)) = (a.cmds.set.profiles.get_mut(p), c)
            && let Some(mut copy) = prof.commands.get(c).cloned() {
                copy.id = yappatone_commands::model::new_id();
                copy.name = format!("{} copy", copy.name);
                copy.hotkey = None;
                prof.commands.insert(c + 1, copy);
                a.cmds.command = Some(c + 1);
                a.commands_changed();
            }
    });
    on!(s, on_toggle_command, app, |a, i, on| {
        let p = a.cmds.profile;
        if let Some(c) = a.cmds.set.profiles.get_mut(p).and_then(|p| p.commands.get_mut(i as usize)) {
            c.enabled = on;
            a.commands_changed();
        }
    });
    on!(s, on_test_command, app, |a| {
        if let Some(c) = a.current_command() {
            a.run_command(&c.id, true);
            if c.hold_mode {
                a.run_command(&c.id, false);
            }
        }
    });
    on!(s, on_set_name, app, |a, name| {
        if let Some(c) = a.current_command_mut() {
            c.name = name.to_string();
            a.cmds.dirty = true;
        }
    });
    on!(s, on_set_phrases, app, |a, text| {
        let phrases: Vec<String> = text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        if let Some(c) = a.current_command_mut() {
            c.phrases = phrases;
        }
        // Update the grammar but keep the editor's text as typed.
        a.cmds.dirty = true;
        if let Some(l) = &a.cmds.listener {
            l.update_commands(&a.full_set());
        }
    });
    on!(s, on_capture_hotkey, app, |a| a.begin_hotkey_capture(HotkeyTarget::Command));
    on!(s, on_capture_ptt, app, |a| a.begin_hotkey_capture(HotkeyTarget::PushToTalk));
    on!(s, on_clear_hotkey, app, |a| {
        if let Some(c) = a.current_command_mut() {
            c.hotkey = None;
        }
        a.commands_changed();
    });
    on!(s, on_set_hold, app, |a, on| {
        if let Some(c) = a.current_command_mut() {
            c.hold_mode = on;
        }
        a.commands_changed();
    });
    on!(s, on_add_action, app, |a, list, kind| {
        if let Some(action) = action_from_kind(kind as usize) {
            a.edit_actions(list, |v| v.push(action));
        }
    });
    on!(s, on_set_action_value, app, |a, list, i, value| {
        if let Some(c) = a.current_command_mut() {
            let v = if list == 0 { &mut c.actions } else { &mut c.release_actions };
            if let Some(action) = v.get_mut(i as usize) {
                set_value(action, &value);
                a.cmds.dirty = true;
            }
        }
    });
    on!(s, on_pick_action_value, app, |a, list, i, choice| {
        let names: Vec<String> = a.board.library.sounds.iter().map(|e| e.id.clone()).collect();
        let voices: Vec<String> = a.doc.presets.iter().map(|p| p.name.clone()).collect();
        a.edit_actions(list, |v| {
            if let Some(action) = v.get_mut(i as usize) {
                let c = choice as usize;
                match action {
                    Action::PlaySound { sound } | Action::StopSound { sound } => {
                        if let Some(id) = names.get(c) {
                            *sound = id.clone();
                        }
                    }
                    Action::SetVoice { voice } => {
                        if let Some(n) = voices.get(c) {
                            *voice = n.clone();
                        }
                    }
                    Action::SetVoiceFx { on } | Action::SetMic { on } | Action::SetPrivate { on } => *on = c == 0,
                    Action::MouseClick { .. } => set_value(action, ["left", "right", "middle"][c.min(2)]),
                    _ => {}
                }
            }
        });
    });
    on!(s, on_browse_action, app, |a, list, i| {
        let Some(path) = rfd::FileDialog::new().set_title("Pick a program to start").pick_file() else { return };
        a.edit_actions(list, |v| {
            if let Some(Action::RunProgram { program, .. }) = v.get_mut(i as usize) {
                *program = path.display().to_string();
            }
        });
    });
    on!(s, on_move_action, app, |a, list, from, to| {
        a.edit_actions(list, |v| {
            let (f, t) = (from as usize, to as usize);
            if f < v.len() && t < v.len() {
                v.swap(f, t);
            }
        });
    });
    on!(s, on_remove_action, app, |a, list, i| {
        a.edit_actions(list, |v| {
            if (i as usize) < v.len() {
                v.remove(i as usize);
            }
        });
    });
    on!(s, on_toggle_listening, app, |a| {
        a.settings.listen.enabled = !a.settings.listen.enabled;
        a.settings_dirty = true;
        if a.settings.listen.enabled {
            a.start_listener();
        } else {
            a.stop_listener();
        }
        a.refresh_commands();
    });
    on!(s, on_download_recognizer, app, |a| a.download_recognizer());
    on!(s, on_set_mode, app, |a, m| {
        a.settings.listen.mode = m;
        a.settings_dirty = true;
        if let Some(l) = &a.cmds.listener {
            l.set_config(a.listener_config());
        }
        a.commands_changed();
    });
    on!(s, on_set_wake_word, app, |a, w| {
        a.settings.listen.wake_word = w.trim().to_string();
        a.settings_dirty = true;
        if let Some(l) = &a.cmds.listener {
            l.set_config(a.listener_config());
        }
        a.refresh_commands();
    });
    on!(s, on_clear_log, app, |a| {
        a.cmds.log.clear();
        a.cmd_log("", 0);
        a.cmds.log.clear();
        let ui = a.ui();
        ui.global::<CommandsState>().set_log(ModelRc::default());
    });
    on!(s, on_captured, app, |a, text, ctrl, alt, shift, meta| {
        if text.is_empty() {
            return;
        }
        // Backspace alone clears the hotkey.
        if text.starts_with(char::from(slint::platform::Key::Backspace)) && !(ctrl || alt || shift || meta) {
            a.finish_capture(None);
            return;
        }
        // The keyboard itself reports the key (see commands_tick).
        if a.cmds.physical_capture {
            return;
        }
        let Some(info) = key_from_slint(&text) else { return };
        // Keypad keys arrive as their plain characters: check which physical key it was.
        let info = yappatone_commands::hotkeys::held_keypad_key().and_then(keys::lookup).unwrap_or(info);
        let hk = Hotkey::new(Modifiers { ctrl, alt, shift, meta }, info.code);
        a.finish_capture(Some(hk));
    });
    on!(s, on_cancel_capture, app, |a| {
        a.cmds.capture = None;
        a.end_physical_capture();
        a.ui().global::<CommandsState>().set_capturing(false);
    });
}

// Unused-variant guard: MonitorSource is re-exported for perform() extensions.
#[allow(dead_code)]
fn _uses(_: MonitorSource, _: PathBuf) {}
