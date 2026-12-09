//! Voice-command profiles, commands, actions and hotkeys (all saved as JSON).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::keys;

/// A named group of commands that can be switched on and off together (e.g. one per game).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub enabled: bool,
    pub commands: Vec<Command>,
}

impl Default for Profile {
    fn default() -> Self {
        Self { name: "New profile".into(), enabled: true, commands: Vec::new() }
    }
}

/// Something that happens when you say one of its phrases or press its hotkey.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Command {
    /// Stable identifier (unique across profiles).
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Spoken phrases. `[optional words]` and `(this|that)` alternatives are allowed.
    pub phrases: Vec<String>,
    pub hotkey: Option<Hotkey>,
    /// Run `actions` when the hotkey goes down and `release_actions` when it comes up.
    pub hold_mode: bool,
    pub actions: Vec<Action>,
    pub release_actions: Vec<Action>,
}

impl Default for Command {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: "New command".into(),
            enabled: true,
            phrases: Vec::new(),
            hotkey: None,
            hold_mode: false,
            actions: Vec::new(),
            release_actions: Vec::new(),
        }
    }
}

/// A fresh command id (time + counter based; unique within a process and across runs).
pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("cmd-{:x}-{:x}", nanos as u64, COUNTER.fetch_add(1, Ordering::Relaxed))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

/// One step of a command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Play a soundboard sound (by id or name).
    PlaySound { sound: String },
    StopSound { sound: String },
    StopAllSounds,
    /// Switch to a voice preset (by name).
    SetVoice { voice: String },
    ToggleVoiceFx,
    SetVoiceFx { on: bool },
    ToggleMic,
    SetMic { on: bool },
    ToggleHearMyself,
    SetPrivate { on: bool },
    /// Speak text with a TTS engine.
    Say {
        text: String,
        #[serde(default)]
        engine: Option<String>,
        #[serde(default)]
        voice: Option<String>,
        #[serde(default = "yes")]
        to_mic: bool,
    },
    /// Press and release a key combination, e.g. "ctrl+shift+m".
    PressKeys { keys: String },
    HoldKey { key: String },
    ReleaseKey { key: String },
    TypeText { text: String },
    MouseClick { button: MouseButton },
    Wait { ms: u64 },
    /// Start a program (no shell: the program and its arguments are passed as they are).
    RunProgram {
        program: String,
        #[serde(default)]
        args: Vec<String>,
    },
    /// Call a function of an automation script.
    RunScript { function: String },
    /// Set a mixer level in dB ("input", "voice", "sfx_mic", "sfx_me", "sidetone", "monitor").
    SetVolume { bus: String, db: f32 },
    /// Show a short message in the app.
    Notify { text: String },
}

fn yes() -> bool {
    true
}

impl Action {
    /// A short description for lists, e.g. "Press Ctrl+M".
    pub fn summary(&self) -> String {
        match self {
            Action::PlaySound { sound } => format!("Play sound \"{sound}\""),
            Action::StopSound { sound } => format!("Stop sound \"{sound}\""),
            Action::StopAllSounds => "Stop all sounds".into(),
            Action::SetVoice { voice } => format!("Switch to voice \"{voice}\""),
            Action::ToggleVoiceFx => "Toggle voice effects".into(),
            Action::SetVoiceFx { on } => format!("Voice effects {}", on_off(*on)),
            Action::ToggleMic => "Toggle mic".into(),
            Action::SetMic { on } => format!("Mic {}", on_off(*on)),
            Action::ToggleHearMyself => "Toggle hear myself".into(),
            Action::SetPrivate { on } => format!("Private mode {}", on_off(*on)),
            Action::Say { text, .. } => format!("Say \"{text}\""),
            Action::PressKeys { keys } => format!("Press {}", Hotkey::from_str(keys).map(|h| h.label()).unwrap_or_else(|_| keys.clone())),
            Action::HoldKey { key } => format!("Hold {key}"),
            Action::ReleaseKey { key } => format!("Release {key}"),
            Action::TypeText { text } => format!("Type \"{text}\""),
            Action::MouseClick { button } => format!("{button:?} click"),
            Action::Wait { ms } => format!("Wait {ms} ms"),
            Action::RunProgram { program, .. } => format!("Run {program}"),
            Action::RunScript { function } => format!("Run script {function}()"),
            Action::SetVolume { bus, db } => format!("Set {bus} to {db:+.1} dB"),
            Action::Notify { text } => format!("Show \"{text}\""),
        }
    }

    /// Whether the runner can do this by itself (keys, mouse, waits, programs) rather than
    /// handing it to the app.
    pub fn is_system(&self) -> bool {
        matches!(
            self,
            Action::PressKeys { .. }
                | Action::HoldKey { .. }
                | Action::ReleaseKey { .. }
                | Action::TypeText { .. }
                | Action::MouseClick { .. }
                | Action::Wait { .. }
                | Action::RunProgram { .. }
        )
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// Modifier keys held with a hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Super / Windows / Command.
    pub meta: bool,
}

impl Modifiers {
    pub fn is_empty(&self) -> bool {
        !(self.ctrl || self.alt || self.shift || self.meta)
    }
}

/// A key combination such as Ctrl+Shift+F1. Saved as that text.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hotkey {
    pub mods: Modifiers,
    /// W3C key code, e.g. "F1" or "KeyM" (see [`crate::keys`]).
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyParseError(pub String);

impl fmt::Display for HotkeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HotkeyParseError {}

impl Hotkey {
    pub fn new(mods: Modifiers, key: &str) -> Self {
        Self { mods, key: key.to_string() }
    }

    /// Human-readable form: "Ctrl+Shift+F1".
    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.mods.ctrl {
            parts.push("Ctrl");
        }
        if self.mods.alt {
            parts.push("Alt");
        }
        if self.mods.shift {
            parts.push("Shift");
        }
        if self.mods.meta {
            parts.push("Super");
        }
        let key = keys::by_code(&self.key).map(|k| k.label).unwrap_or(&self.key);
        parts.push(key);
        parts.join("+")
    }

    pub fn info(&self) -> Option<&'static keys::KeyInfo> {
        keys::by_code(&self.key)
    }
}

impl fmt::Display for Hotkey {
    /// Canonical, parseable form: "Ctrl+Shift+F1" with the key's code ("KeyM" shows as "M").
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

impl FromStr for Hotkey {
    type Err = HotkeyParseError;

    /// Parses "ctrl+alt+F5", "Shift+Space", "Super+M"… Case and spaces don't matter.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.is_empty() {
            return Err(HotkeyParseError("empty hotkey".into()));
        }
        // "+" itself as a key: "Ctrl++".
        let tokens: Vec<String> = if let Some(rest) = s.strip_suffix("++") {
            let mut t: Vec<String> = rest.split('+').map(|t| t.trim().to_string()).collect();
            t.push("plus".into());
            t
        } else {
            s.split('+').map(|t| t.trim().to_string()).collect()
        };
        let mut mods = Modifiers::default();
        let (last, rest) = tokens.split_last().ok_or_else(|| HotkeyParseError("empty hotkey".into()))?;
        for t in rest {
            match t.to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "ctl" => mods.ctrl = true,
                "alt" | "option" | "opt" => mods.alt = true,
                "shift" => mods.shift = true,
                "meta" | "super" | "win" | "windows" | "cmd" | "command" | "logo" => mods.meta = true,
                other => return Err(HotkeyParseError(format!("\"{other}\" isn't a modifier (use Ctrl, Alt, Shift or Super)"))),
            }
        }
        let key = keys::lookup(last).ok_or_else(|| HotkeyParseError(format!("unknown key \"{last}\"")))?;
        Ok(Hotkey { mods, key: key.code.to_string() })
    }
}

impl Serialize for Hotkey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut out = String::new();
        for (on, name) in [(self.mods.ctrl, "Ctrl"), (self.mods.alt, "Alt"), (self.mods.shift, "Shift"), (self.mods.meta, "Super")] {
            if on {
                out.push_str(name);
                out.push('+');
            }
        }
        out.push_str(&self.key);
        s.serialize_str(&out)
    }
}

impl<'de> Deserialize<'de> for Hotkey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

impl Profile {
    /// A starter profile showing what commands can do.
    pub fn example() -> Self {
        Profile {
            name: "Examples".into(),
            enabled: true,
            commands: vec![
                Command {
                    id: "example-demon".into(),
                    name: "Demon voice".into(),
                    phrases: vec!["(switch to|use) [the] demon voice".into(), "summon the demon".into()],
                    hotkey: Some(Hotkey::new(Modifiers { ctrl: true, alt: true, ..Default::default() }, "KeyD")),
                    actions: vec![Action::SetVoice { voice: "Deep Demon".into() }, Action::Notify { text: "Demon mode".into() }],
                    ..Default::default()
                },
                Command {
                    id: "example-clean".into(),
                    name: "Normal voice".into(),
                    phrases: vec!["(normal|clean) voice".into(), "voice off".into()],
                    actions: vec![Action::SetVoice { voice: "Clean".into() }],
                    ..Default::default()
                },
                Command {
                    id: "example-quiet".into(),
                    name: "Push to mute".into(),
                    phrases: vec![],
                    hotkey: Some(Hotkey::new(Modifiers::default(), "F8")),
                    hold_mode: true,
                    actions: vec![Action::SetMic { on: false }],
                    release_actions: vec![Action::SetMic { on: true }],
                    ..Default::default()
                },
            ],
        }
    }
}

/// All profiles. Commands from every enabled profile are active.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandSet {
    pub profiles: Vec<Profile>,
}

impl CommandSet {
    /// Enabled commands of enabled profiles.
    pub fn active(&self) -> impl Iterator<Item = &Command> {
        self.profiles.iter().filter(|p| p.enabled).flat_map(|p| p.commands.iter()).filter(|c| c.enabled)
    }

    pub fn find(&self, id: &str) -> Option<&Command> {
        self.profiles.iter().flat_map(|p| p.commands.iter()).find(|c| c.id == id)
    }

    /// Every phrase of every active command, as written (before expansion).
    pub fn phrases(&self) -> Vec<String> {
        self.active().flat_map(|c| c.phrases.iter().cloned()).collect()
    }

    /// Active commands with hotkeys.
    pub fn hotkeys(&self) -> Vec<(&Command, &Hotkey)> {
        self.active().filter_map(|c| c.hotkey.as_ref().map(|h| (c, h))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_parse_and_display() {
        let h: Hotkey = "ctrl+alt+F5".parse().unwrap();
        assert!(h.mods.ctrl && h.mods.alt && !h.mods.shift);
        assert_eq!(h.key, "F5");
        assert_eq!(h.label(), "Ctrl+Alt+F5");
        assert_eq!(h.label().parse::<Hotkey>().unwrap(), h);

        let h: Hotkey = "Shift+Space".parse().unwrap();
        assert_eq!(h.key, "Space");
        assert_eq!(h.to_string(), "Shift+Space");

        let h: Hotkey = "super + m".parse().unwrap();
        assert_eq!(h.label(), "Super+M");
        assert_eq!(h.label().parse::<Hotkey>().unwrap(), h);

        assert!("".parse::<Hotkey>().is_err());
        assert!("ctrl+".parse::<Hotkey>().is_err());
        assert!("hyper+a".parse::<Hotkey>().is_err());
        assert!("ctrl+banana".parse::<Hotkey>().is_err());
    }

    #[test]
    fn hotkey_serde() {
        let h: Hotkey = "ctrl+shift+m".parse().unwrap();
        let json = serde_json::to_string(&h).unwrap();
        assert_eq!(json, "\"Ctrl+Shift+KeyM\"");
        assert_eq!(serde_json::from_str::<Hotkey>(&json).unwrap(), h);
    }

    #[test]
    fn profile_round_trip_with_every_action() {
        let actions = vec![
            Action::PlaySound { sound: "Airhorn".into() },
            Action::StopSound { sound: "Airhorn".into() },
            Action::StopAllSounds,
            Action::SetVoice { voice: "Robot".into() },
            Action::ToggleVoiceFx,
            Action::SetVoiceFx { on: true },
            Action::ToggleMic,
            Action::SetMic { on: false },
            Action::ToggleHearMyself,
            Action::SetPrivate { on: true },
            Action::Say { text: "hello".into(), engine: Some("espeak".into()), voice: None, to_mic: true },
            Action::PressKeys { keys: "ctrl+m".into() },
            Action::HoldKey { key: "shift".into() },
            Action::ReleaseKey { key: "shift".into() },
            Action::TypeText { text: "gg".into() },
            Action::MouseClick { button: MouseButton::Right },
            Action::Wait { ms: 250 },
            Action::RunProgram { program: "notify-send".into(), args: vec!["hi".into()] },
            Action::RunScript { function: "on_hello".into() },
            Action::SetVolume { bus: "voice".into(), db: -3.0 },
            Action::Notify { text: "done".into() },
        ];
        let mut p = Profile::example();
        p.commands[0].actions = actions;
        let set = CommandSet { profiles: vec![p] };
        let json = serde_json::to_string_pretty(&set).unwrap();
        let back: CommandSet = serde_json::from_str(&json).unwrap();
        assert_eq!(set, back);
        assert!(json.contains("\"type\": \"play_sound\""));
        for a in &set.profiles[0].commands[0].actions {
            assert!(!a.summary().is_empty());
        }
    }

    #[test]
    fn command_set_active() {
        let mut set = CommandSet { profiles: vec![Profile::example()] };
        assert_eq!(set.active().count(), 3);
        assert_eq!(set.hotkeys().len(), 2);
        set.profiles[0].commands[1].enabled = false;
        assert_eq!(set.active().count(), 2);
        set.profiles[0].enabled = false;
        assert_eq!(set.active().count(), 0);
        assert!(set.find("example-demon").is_some());
    }
}
