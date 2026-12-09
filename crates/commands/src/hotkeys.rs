//! Global hotkeys: keys that work while another app (a game, Discord…) has focus.
//!
//! Three backends, chosen by [`auto_backend`]:
//! * [`GlobalHotkeyBackend`] (the `global-hotkey` crate) on Windows, macOS and Linux/X11.
//!   On Windows and macOS it needs the app's main-thread event loop, which Slint provides:
//!   create the backend on the main thread.
//! * [`PortalBackend`] on Linux/Wayland: the XDG GlobalShortcuts portal (KDE Plasma, GNOME 48+).
//!   The desktop shows its own dialog to confirm or change the keys.
//! * [`EvdevBackend`] on Linux as a fallback: reads keyboards directly from `/dev/input`, which
//!   needs the user to be in the `input` group. It also sees key releases on every desktop.
//!
//! Register everything after [`HotkeyBackend::unregister_all`], then call
//! [`HotkeyBackend::commit`]; events arrive on the receiver returned with the backend.

use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::model::Hotkey;

/// A registered hotkey went down or up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub id: u32,
    pub pressed: bool,
}

/// What the desktop's shortcut system has assigned.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DesktopStatus {
    /// Changes whenever the rest does.
    pub generation: u64,
    /// Keys chosen in Yappatone that the desktop registered without assigning (descriptions).
    pub missing: Vec<String>,
    /// The key the desktop gives each shortcut, by name ("app.stop_sounds" → "Ctrl+Alt+S").
    /// Empty when it has none.
    pub triggers: std::collections::HashMap<String, String>,
}

/// A way of getting global hotkeys from the system.
pub trait HotkeyBackend {
    /// Add a hotkey. Some backends only apply it on [`commit`](Self::commit).
    fn register(&mut self, id: u32, hotkey: &Hotkey) -> anyhow::Result<()>;
    /// Like [`register`](Self::register), with a stable `name` (e.g. "app.stop_sounds") and a
    /// human `description`. The desktop portal needs these: it remembers shortcuts by id.
    fn register_named(&mut self, id: u32, name: &str, description: &str, hotkey: &Hotkey) -> anyhow::Result<()> {
        let _ = (name, description);
        self.register(id, hotkey)
    }
    fn unregister_all(&mut self);
    /// Apply the registrations made since the last `unregister_all`.
    fn commit(&mut self) -> anyhow::Result<()> {
        Ok(())
    }
    /// Short name for the UI ("X11/Windows/macOS", "Desktop portal", "Input devices").
    fn name(&self) -> &str;
    /// Whether key releases are reported (needed for hold-to-talk style commands).
    fn reports_release(&self) -> bool;
    /// Whether the desktop lets people pick keys in its own settings. Yappatone's own actions
    /// are then registered with [`register_desktop`](Self::register_desktop) and set there.
    fn desktop_keys(&self) -> bool {
        false
    }
    /// Register an action whose key is picked in the desktop's settings. `suggested` is only a
    /// first suggestion. Backends without desktop keys use `suggested` as the key.
    fn register_desktop(&mut self, id: u32, name: &str, description: &str, suggested: Option<&Hotkey>) -> anyhow::Result<()> {
        match suggested {
            Some(k) => self.register_named(id, name, description, k),
            None => Ok(()),
        }
    }
    /// What the desktop has assigned (see [`DesktopStatus`]).
    fn desktop_status(&self) -> DesktopStatus {
        DesktopStatus::default()
    }
    /// Open the desktop's own settings for these shortcuts. False if there are none.
    fn open_settings(&mut self) -> bool {
        false
    }
    /// Start recording the next key press from the keyboard itself, which tells keypad keys
    /// apart from the number row. False if this backend can't. Hotkeys don't fire meanwhile.
    fn begin_capture(&mut self) -> bool {
        false
    }
    /// The key recorded since [`begin_capture`](Self::begin_capture), once there is one.
    fn take_captured(&mut self) -> Option<Hotkey> {
        None
    }
    fn end_capture(&mut self) {}
}

/// The keypad key held down right now ("Numpad0"…), if any. UI toolkits report Keypad 0 as a
/// plain "0", so hotkey capture asks the system which physical key it was.
pub fn held_keypad_key() -> Option<&'static str> {
    #[allow(unused_mut)]
    let mut pad = crate::keys::KEYS.iter().map(|k| k.code).filter(|c| c.starts_with("Numpad"));
    #[cfg(target_os = "linux")]
    {
        let codes: Vec<(&'static str, evdev::KeyCode)> = pad.filter_map(|c| Some((c, linux::evdev_key(c)?))).collect();
        for (_, dev) in evdev::enumerate() {
            if dev.name() == Some(linux::VIRTUAL_DEVICE_NAME) {
                continue;
            }
            let Ok(state) = dev.get_key_state() else { continue };
            if let Some((code, _)) = codes.iter().find(|(_, k)| state.contains(*k)) {
                return Some(code);
            }
        }
        None
    }
    #[cfg(windows)]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetAsyncKeyState(vkey: i32) -> i16;
        }
        // Windows virtual-key codes of the keypad keys (Keypad Enter shares Enter's code).
        let vk = |code: &str| -> Option<i32> {
            Some(match code {
                "Numpad0" => 0x60, "Numpad1" => 0x61, "Numpad2" => 0x62, "Numpad3" => 0x63, "Numpad4" => 0x64,
                "Numpad5" => 0x65, "Numpad6" => 0x66, "Numpad7" => 0x67, "Numpad8" => 0x68, "Numpad9" => 0x69,
                "NumpadMultiply" => 0x6A, "NumpadAdd" => 0x6B, "NumpadSubtract" => 0x6D, "NumpadDecimal" => 0x6E,
                "NumpadDivide" => 0x6F,
                _ => return None,
            })
        };
        // SAFETY: GetAsyncKeyState only reads the keyboard state.
        pad.find(|c| vk(c).is_some_and(|v| unsafe { GetAsyncKeyState(v) } < 0))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        pad.next().filter(|_| false)
    }
}

/// Pick the best backend for this system. Must be called on the main thread.
pub fn auto_backend() -> anyhow::Result<(Box<dyn HotkeyBackend>, Receiver<HotkeyEvent>)> {
    let (tx, rx) = unbounded();
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var("XDG_SESSION_TYPE").is_ok_and(|s| s == "wayland");
        // The desktop's own shortcut system first (KDE Plasma, GNOME 48+…): people set keys
        // where they set every other key. Then the keyboards directly (needs the `input`
        // group), which works on any desktop.
        match linux::PortalBackend::new(tx.clone()) {
            Ok(b) => return Ok((Box::new(b), rx)),
            Err(e) => log::info!("desktop shortcuts unavailable ({e:#})"),
        }
        match linux::EvdevBackend::new(tx.clone()) {
            Ok(b) => return Ok((Box::new(b), rx)),
            Err(e) if wayland => return Err(e),
            Err(e) => log::info!("input devices unavailable ({e:#})"),
        }
    }
    let b = GlobalHotkeyBackend::new(tx)?;
    Ok((Box::new(b), rx))
}

// ---------- global-hotkey (Windows, macOS, X11) ----------

/// Hotkeys through the `global-hotkey` crate.
pub struct GlobalHotkeyBackend {
    manager: global_hotkey::GlobalHotKeyManager,
    registered: Vec<global_hotkey::hotkey::HotKey>,
    ids: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<u32, u32>>>,
}

impl GlobalHotkeyBackend {
    pub fn new(events: Sender<HotkeyEvent>) -> anyhow::Result<Self> {
        let manager = global_hotkey::GlobalHotKeyManager::new().map_err(|e| anyhow::anyhow!("global hotkeys unavailable: {e}"))?;
        let ids: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<u32, u32>>> = Default::default();
        let map = ids.clone();
        global_hotkey::GlobalHotKeyEvent::set_event_handler(Some(move |ev: global_hotkey::GlobalHotKeyEvent| {
            let ours = map.lock().ok().and_then(|m| m.get(&ev.id()).copied());
            if let Some(id) = ours {
                let pressed = ev.state() == global_hotkey::HotKeyState::Pressed;
                let _ = events.send(HotkeyEvent { id, pressed });
            }
        }));
        Ok(Self { manager, registered: Vec::new(), ids })
    }

    fn convert(hk: &Hotkey) -> anyhow::Result<global_hotkey::hotkey::HotKey> {
        use global_hotkey::hotkey::{Code, HotKey, Modifiers};
        let code: Code = hk.key.parse().map_err(|_| anyhow::anyhow!("key {} isn't supported for global hotkeys", hk.key))?;
        let mut mods = Modifiers::empty();
        if hk.mods.ctrl {
            mods |= Modifiers::CONTROL;
        }
        if hk.mods.alt {
            mods |= Modifiers::ALT;
        }
        if hk.mods.shift {
            mods |= Modifiers::SHIFT;
        }
        if hk.mods.meta {
            mods |= Modifiers::META;
        }
        Ok(HotKey::new((!mods.is_empty()).then_some(mods), code))
    }
}

impl HotkeyBackend for GlobalHotkeyBackend {
    fn register(&mut self, id: u32, hotkey: &Hotkey) -> anyhow::Result<()> {
        let hk = Self::convert(hotkey)?;
        self.manager
            .register(hk)
            .map_err(|e| anyhow::anyhow!("{} is taken by another app or the system ({e})", hotkey.label()))?;
        if let Ok(mut m) = self.ids.lock() {
            m.insert(hk.id(), id);
        }
        self.registered.push(hk);
        Ok(())
    }

    fn unregister_all(&mut self) {
        if !self.registered.is_empty() {
            let _ = self.manager.unregister_all(&self.registered);
            self.registered.clear();
        }
        if let Ok(mut m) = self.ids.lock() {
            m.clear();
        }
    }

    fn name(&self) -> &str {
        "System hotkeys"
    }

    fn reports_release(&self) -> bool {
        true
    }
}

impl Drop for GlobalHotkeyBackend {
    fn drop(&mut self) {
        self.unregister_all();
        global_hotkey::GlobalHotKeyEvent::set_event_handler(None::<fn(global_hotkey::GlobalHotKeyEvent)>);
    }
}

#[cfg(target_os = "linux")]
pub use linux::{EvdevBackend, PortalBackend, VIRTUAL_DEVICE_NAME, evdev_key, portal_trigger};

/// Name of Yappatone's virtual keyboard, as bytes for the uinput builder.
#[cfg(target_os = "linux")]
pub(crate) const VIRTUAL_DEVICE_NAME_BYTES: &str = linux::VIRTUAL_DEVICE_NAME;

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use anyhow::{Context, anyhow, bail};
    use crossbeam_channel::Sender;
    use evdev::{EventSummary, KeyCode};

    use super::{DesktopStatus, HotkeyBackend, HotkeyEvent};
    use crate::model::{Hotkey, Modifiers};

    /// Name of Yappatone's own virtual keyboard (see `input.rs`); never read as a hotkey source.
    pub const VIRTUAL_DEVICE_NAME: &str = "Yappatone virtual input";

    /// Map a W3C key code to a Linux input key code.
    pub fn evdev_key(code: &str) -> Option<KeyCode> {
        use KeyCode as K;
        Some(match code {
            "KeyA" => K::KEY_A, "KeyB" => K::KEY_B, "KeyC" => K::KEY_C, "KeyD" => K::KEY_D, "KeyE" => K::KEY_E,
            "KeyF" => K::KEY_F, "KeyG" => K::KEY_G, "KeyH" => K::KEY_H, "KeyI" => K::KEY_I, "KeyJ" => K::KEY_J,
            "KeyK" => K::KEY_K, "KeyL" => K::KEY_L, "KeyM" => K::KEY_M, "KeyN" => K::KEY_N, "KeyO" => K::KEY_O,
            "KeyP" => K::KEY_P, "KeyQ" => K::KEY_Q, "KeyR" => K::KEY_R, "KeyS" => K::KEY_S, "KeyT" => K::KEY_T,
            "KeyU" => K::KEY_U, "KeyV" => K::KEY_V, "KeyW" => K::KEY_W, "KeyX" => K::KEY_X, "KeyY" => K::KEY_Y,
            "KeyZ" => K::KEY_Z,
            "Digit0" => K::KEY_0, "Digit1" => K::KEY_1, "Digit2" => K::KEY_2, "Digit3" => K::KEY_3, "Digit4" => K::KEY_4,
            "Digit5" => K::KEY_5, "Digit6" => K::KEY_6, "Digit7" => K::KEY_7, "Digit8" => K::KEY_8, "Digit9" => K::KEY_9,
            "F1" => K::KEY_F1, "F2" => K::KEY_F2, "F3" => K::KEY_F3, "F4" => K::KEY_F4, "F5" => K::KEY_F5, "F6" => K::KEY_F6,
            "F7" => K::KEY_F7, "F8" => K::KEY_F8, "F9" => K::KEY_F9, "F10" => K::KEY_F10, "F11" => K::KEY_F11, "F12" => K::KEY_F12,
            "F13" => K::KEY_F13, "F14" => K::KEY_F14, "F15" => K::KEY_F15, "F16" => K::KEY_F16, "F17" => K::KEY_F17,
            "F18" => K::KEY_F18, "F19" => K::KEY_F19, "F20" => K::KEY_F20, "F21" => K::KEY_F21, "F22" => K::KEY_F22,
            "F23" => K::KEY_F23, "F24" => K::KEY_F24,
            "Space" => K::KEY_SPACE, "Enter" => K::KEY_ENTER, "Tab" => K::KEY_TAB, "Escape" => K::KEY_ESC,
            "Backspace" => K::KEY_BACKSPACE, "Delete" => K::KEY_DELETE, "Insert" => K::KEY_INSERT, "Home" => K::KEY_HOME,
            "End" => K::KEY_END, "PageUp" => K::KEY_PAGEUP, "PageDown" => K::KEY_PAGEDOWN, "ArrowUp" => K::KEY_UP,
            "ArrowDown" => K::KEY_DOWN, "ArrowLeft" => K::KEY_LEFT, "ArrowRight" => K::KEY_RIGHT,
            "Minus" => K::KEY_MINUS, "Equal" => K::KEY_EQUAL, "BracketLeft" => K::KEY_LEFTBRACE,
            "BracketRight" => K::KEY_RIGHTBRACE, "Backslash" => K::KEY_BACKSLASH, "Semicolon" => K::KEY_SEMICOLON,
            "Quote" => K::KEY_APOSTROPHE, "Comma" => K::KEY_COMMA, "Period" => K::KEY_DOT, "Slash" => K::KEY_SLASH,
            "Backquote" => K::KEY_GRAVE,
            "Numpad0" => K::KEY_KP0, "Numpad1" => K::KEY_KP1, "Numpad2" => K::KEY_KP2, "Numpad3" => K::KEY_KP3,
            "Numpad4" => K::KEY_KP4, "Numpad5" => K::KEY_KP5, "Numpad6" => K::KEY_KP6, "Numpad7" => K::KEY_KP7,
            "Numpad8" => K::KEY_KP8, "Numpad9" => K::KEY_KP9, "NumpadAdd" => K::KEY_KPPLUS,
            "NumpadSubtract" => K::KEY_KPMINUS, "NumpadMultiply" => K::KEY_KPASTERISK, "NumpadDivide" => K::KEY_KPSLASH,
            "NumpadEnter" => K::KEY_KPENTER, "NumpadDecimal" => K::KEY_KPDOT,
            "CapsLock" => K::KEY_CAPSLOCK, "PrintScreen" => K::KEY_SYSRQ, "ScrollLock" => K::KEY_SCROLLLOCK,
            "Pause" => K::KEY_PAUSE, "MediaPlayPause" => K::KEY_PLAYPAUSE, "MediaTrackNext" => K::KEY_NEXTSONG,
            "MediaTrackPrevious" => K::KEY_PREVIOUSSONG, "MediaStop" => K::KEY_STOPCD,
            "AudioVolumeUp" => K::KEY_VOLUMEUP, "AudioVolumeDown" => K::KEY_VOLUMEDOWN, "AudioVolumeMute" => K::KEY_MUTE,
            "ControlLeft" => K::KEY_LEFTCTRL, "ControlRight" => K::KEY_RIGHTCTRL, "ShiftLeft" => K::KEY_LEFTSHIFT,
            "ShiftRight" => K::KEY_RIGHTSHIFT, "AltLeft" => K::KEY_LEFTALT, "AltRight" => K::KEY_RIGHTALT,
            "MetaLeft" => K::KEY_LEFTMETA, "MetaRight" => K::KEY_RIGHTMETA,
            _ => return None,
        })
    }

    // ---------- evdev ----------

    const INPUT_HELP: &str = "Global hotkeys need access to your keyboards. See docs/voice-commands.md.";

    #[derive(Default)]
    struct Shared {
        combos: Vec<(u32, Modifiers, KeyCode)>,
        /// Recording the next key press for the "set key" dialog.
        capturing: bool,
        captured: Option<Hotkey>,
    }

    /// The W3C code name of a Linux input key code, if it's a key we can bind.
    fn code_for(key: KeyCode) -> Option<&'static str> {
        crate::keys::KEYS.iter().map(|k| k.code).find(|c| evdev_key(c) == Some(key))
    }

    /// Reads keyboards from `/dev/input` on background threads.
    pub struct EvdevBackend {
        shared: Arc<Mutex<Shared>>,
        stop: Arc<AtomicBool>,
        devices: usize,
    }

    impl EvdevBackend {
        pub fn new(events: Sender<HotkeyEvent>) -> anyhow::Result<Self> {
            let shared: Arc<Mutex<Shared>> = Default::default();
            let stop = Arc::new(AtomicBool::new(false));
            let mut devices = 0;
            for (path, dev) in evdev::enumerate() {
                if dev.name() == Some(VIRTUAL_DEVICE_NAME) {
                    continue;
                }
                let is_keyboard = dev.supported_keys().is_some_and(|k| k.contains(KeyCode::KEY_A) && k.contains(KeyCode::KEY_ENTER));
                if !is_keyboard {
                    continue;
                }
                devices += 1;
                let (shared, stop, events) = (shared.clone(), stop.clone(), events.clone());
                let name = format!("yappatone-keys-{}", path.display());
                std::thread::Builder::new().name(name).spawn(move || watch(dev, shared, stop, events))?;
            }
            if devices == 0 {
                let readable = std::fs::read_dir("/dev/input")
                    .map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("event") && std::fs::File::open(e.path()).is_ok()))
                    .unwrap_or(false);
                if readable {
                    bail!("no keyboard was found in /dev/input");
                }
                bail!("{INPUT_HELP}");
            }
            Ok(Self { shared, stop, devices })
        }

        /// How many keyboards are being watched.
        pub fn device_count(&self) -> usize {
            self.devices
        }
    }

    fn watch(mut dev: evdev::Device, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>, events: Sender<HotkeyEvent>) {
        let mut mods = Modifiers::default();
        let mut held: HashMap<KeyCode, Vec<u32>> = HashMap::new();
        while !stop.load(Ordering::Relaxed) {
            let batch: Vec<_> = match dev.fetch_events() {
                Ok(evs) => evs.collect(),
                Err(e) => {
                    log::info!("keyboard stopped: {e}");
                    return;
                }
            };
            for ev in batch {
                let EventSummary::Key(_, key, value) = ev.destructure() else { continue };
                let down = value == 1;
                if value == 2 {
                    continue; // auto-repeat
                }
                match key {
                    KeyCode::KEY_LEFTCTRL | KeyCode::KEY_RIGHTCTRL => mods.ctrl = down,
                    KeyCode::KEY_LEFTALT | KeyCode::KEY_RIGHTALT => mods.alt = down,
                    KeyCode::KEY_LEFTSHIFT | KeyCode::KEY_RIGHTSHIFT => mods.shift = down,
                    KeyCode::KEY_LEFTMETA | KeyCode::KEY_RIGHTMETA => mods.meta = down,
                    _ => {}
                }
                if down {
                    let ids: Vec<u32> = match shared.lock() {
                        Ok(mut s) if s.capturing => {
                            // Escape and Backspace are left to the dialog (cancel, clear).
                            // Modifiers alone aren't a key: wait for the key they go with.
                            let skip = matches!(
                                key,
                                KeyCode::KEY_ESC
                                    | KeyCode::KEY_BACKSPACE
                                    | KeyCode::KEY_LEFTCTRL
                                    | KeyCode::KEY_RIGHTCTRL
                                    | KeyCode::KEY_LEFTALT
                                    | KeyCode::KEY_RIGHTALT
                                    | KeyCode::KEY_LEFTSHIFT
                                    | KeyCode::KEY_RIGHTSHIFT
                                    | KeyCode::KEY_LEFTMETA
                                    | KeyCode::KEY_RIGHTMETA
                            );
                            if !skip && s.captured.is_none() && let Some(code) = code_for(key) {
                                s.captured = Some(Hotkey::new(mods, code));
                            }
                            Vec::new()
                        }
                        Ok(s) => s.combos.iter().filter(|(_, m, k)| *k == key && *m == mods).map(|(id, _, _)| *id).collect(),
                        Err(_) => return,
                    };
                    for id in &ids {
                        let _ = events.send(HotkeyEvent { id: *id, pressed: true });
                    }
                    if !ids.is_empty() {
                        held.insert(key, ids);
                    }
                } else if let Some(ids) = held.remove(&key) {
                    for id in ids {
                        let _ = events.send(HotkeyEvent { id, pressed: false });
                    }
                }
            }
        }
    }

    impl HotkeyBackend for EvdevBackend {
        fn register(&mut self, id: u32, hotkey: &Hotkey) -> anyhow::Result<()> {
            let key = evdev_key(&hotkey.key).ok_or_else(|| anyhow!("key {} isn't supported", hotkey.label()))?;
            self.shared.lock().map_err(|_| anyhow!("hotkey thread crashed"))?.combos.push((id, hotkey.mods, key));
            Ok(())
        }

        fn unregister_all(&mut self) {
            if let Ok(mut s) = self.shared.lock() {
                s.combos.clear();
            }
        }

        fn name(&self) -> &str {
            "Input devices"
        }

        fn reports_release(&self) -> bool {
            true
        }

        fn begin_capture(&mut self) -> bool {
            match self.shared.lock() {
                Ok(mut s) => {
                    s.capturing = true;
                    s.captured = None;
                    true
                }
                Err(_) => false,
            }
        }

        fn take_captured(&mut self) -> Option<Hotkey> {
            self.shared.lock().ok()?.captured.take()
        }

        fn end_capture(&mut self) {
            if let Ok(mut s) = self.shared.lock() {
                s.capturing = false;
                s.captured = None;
            }
        }
    }

    impl Drop for EvdevBackend {
        fn drop(&mut self) {
            // Threads notice on their next key event.
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    // ---------- XDG desktop portal ----------

    /// The app id Yappatone registers with the desktop portal (matches its .desktop file).
    pub const APP_ID: &str = "io.github.yappatone.Yappatone";

    /// A shortcut to bind.
    #[derive(Clone)]
    struct PortalEntry {
        id: u32,
        /// Stable name, e.g. "app.stop_sounds" or "sound.<id>".
        name: String,
        /// What the desktop shows, e.g. "Soundboard sound: Vine Boom".
        description: String,
        /// The key: chosen in Yappatone (`ours`), or only suggested to the desktop.
        key: Option<Hotkey>,
        ours: bool,
    }

    enum PortalMsg {
        Bind(Vec<PortalEntry>),
        Configure,
        Stop,
    }

    type Status = std::sync::Arc<std::sync::Mutex<DesktopStatus>>;

    fn set_status(status: &Status, missing: Vec<String>, triggers: HashMap<String, String>) {
        let mut s = status.lock().unwrap_or_else(|e| e.into_inner());
        if s.missing != missing || s.triggers != triggers {
            s.generation += 1;
            s.missing = missing;
            s.triggers = triggers;
        }
    }

    /// The portal's shortcut id. Keys chosen in Yappatone are part of it, because the desktop
    /// keeps the key it remembers for an id and treats a new one only as a hint: a changed key
    /// needs a new id. Keys picked in the desktop keep one id forever.
    fn portal_id(e: &PortalEntry) -> String {
        match (&e.key, e.ours) {
            (Some(k), true) => {
                let keys: String = portal_trigger(k)
                    .unwrap_or_default()
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
                    .collect();
                format!("{}@{keys}", e.name)
            }
            _ => e.name.clone(),
        }
    }

    /// Hotkeys through the XDG GlobalShortcuts portal, on a background thread.
    pub struct PortalBackend {
        tx: tokio::sync::mpsc::UnboundedSender<PortalMsg>,
        pending: Vec<PortalEntry>,
        status: Status,
    }

    /// The trigger in the shortcut-string format the portal expects, e.g. "CTRL+SHIFT+a".
    pub fn portal_trigger(hk: &Hotkey) -> Option<String> {
        let mut s = String::new();
        for (on, name) in [(hk.mods.ctrl, "CTRL"), (hk.mods.alt, "ALT"), (hk.mods.shift, "SHIFT"), (hk.mods.meta, "LOGO")] {
            if on {
                s.push_str(name);
                s.push('+');
            }
        }
        s.push_str(hk.info()?.keysym);
        Some(s)
    }

    impl PortalBackend {
        pub fn new(events: Sender<HotkeyEvent>) -> anyhow::Result<Self> {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let (ready_tx, ready_rx) = crossbeam_channel::bounded::<anyhow::Result<()>>(1);
            let status = Status::default();
            let shared = status.clone();
            std::thread::Builder::new().name("yappatone-portal".into()).spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.into()));
                        return;
                    }
                };
                rt.block_on(portal_main(rx, events, ready_tx, shared));
            })?;
            match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => Ok(Self { tx, pending: Vec::new(), status }),
                Ok(Err(e)) => Err(e),
                Err(_) => Err(anyhow!("the desktop portal didn't answer")),
            }
        }
    }

    /// KDE's own shortcut settings, for desktops whose portal can't open them.
    fn open_kde_settings() {
        for (program, args) in [("systemsettings", &["kcm_keys"][..]), ("kcmshell6", &["kcm_keys"][..])] {
            if std::process::Command::new(program).args(args).spawn().is_ok() {
                return;
            }
        }
        log::warn!("couldn't open the desktop's shortcut settings");
    }

    async fn portal_main(
        mut rx: tokio::sync::mpsc::UnboundedReceiver<PortalMsg>,
        events: Sender<HotkeyEvent>,
        ready: crossbeam_channel::Sender<anyhow::Result<()>>,
        status: Status,
    ) {
        use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut, Shortcut};
        use futures_util::StreamExt;

        // Apps outside Flatpak tell the portal who they are (newer portals need this).
        if let Ok(id) = ashpd::AppID::try_from(APP_ID) {
            let _ = ashpd::register_host_app(id).await;
        }
        let portal = match GlobalShortcuts::new().await.context("the GlobalShortcuts portal isn't available") {
            Ok(p) => p,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let (mut activated, mut deactivated) = match (portal.receive_activated().await, portal.receive_deactivated().await) {
            (Ok(a), Ok(d)) => (Box::pin(a), Box::pin(d)),
            (Err(e), _) | (_, Err(e)) => {
                let _ = ready.send(Err(e.into()));
                return;
            }
        };
        // Changes the user makes in the desktop's shortcut settings.
        let mut changed = match portal.receive_shortcuts_changed().await {
            Ok(c) => Some(Box::pin(c)),
            Err(_) => None,
        };
        let _ = ready.send(Ok(()));
        let mut session = None;
        // Portal shortcut id → the entry, for the current bindings.
        let mut entries: HashMap<String, PortalEntry> = HashMap::new();
        // The desktop answers with the shortcuts it registered and their keys. An empty key on
        // one chosen in Yappatone means the desktop's confirmation dialog was closed; it won't
        // ask again for that id.
        let report = |shortcuts: &[Shortcut], entries: &HashMap<String, PortalEntry>| {
            let mut missing = Vec::new();
            let mut triggers = HashMap::new();
            for b in shortcuts {
                let Some(e) = entries.get(b.id()) else { continue };
                let key = b.trigger_description().trim().to_string();
                if key.is_empty() && e.ours {
                    missing.push(e.description.clone());
                }
                triggers.insert(e.name.clone(), key);
            }
            missing.sort();
            set_status(&status, missing, triggers);
        };
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some(PortalMsg::Bind(list)) => {
                        if let Some(s) = session.take() {
                            let s: ashpd::desktop::Session<GlobalShortcuts> = s;
                            let _ = s.close().await;
                        }
                        entries.clear();
                        if list.is_empty() {
                            set_status(&status, Vec::new(), HashMap::new());
                            continue;
                        }
                        let shortcuts: Vec<NewShortcut> = list
                            .into_iter()
                            .map(|e| {
                                let pid = portal_id(&e);
                                let trigger = e.key.as_ref().and_then(portal_trigger);
                                let new = NewShortcut::new(pid.clone(), e.description.clone()).preferred_trigger(trigger.as_deref());
                                entries.insert(pid, e);
                                new
                            })
                            .collect();
                        match portal.create_session(Default::default()).await {
                            Ok(s) => {
                                match portal.bind_shortcuts(&s, &shortcuts, None, Default::default()).await.and_then(|r| r.response()) {
                                    Ok(bound) => {
                                        for b in bound.shortcuts() {
                                            log::info!("shortcut {} is {:?}", b.id(), b.trigger_description());
                                        }
                                        report(bound.shortcuts(), &entries);
                                    }
                                    Err(e) => {
                                        // Usually the user declined the desktop's dialog.
                                        log::warn!("binding shortcuts failed: {e}");
                                        let mut missing: Vec<String> =
                                            entries.values().filter(|e| e.ours).map(|e| e.description.clone()).collect();
                                        missing.sort();
                                        set_status(&status, missing, HashMap::new());
                                    }
                                }
                                session = Some(s);
                            }
                            Err(e) => log::warn!("couldn't start a shortcuts session: {e}"),
                        }
                    }
                    Some(PortalMsg::Configure) => {
                        let opened = match &session {
                            Some(s) => portal.configure_shortcuts(s, None, Default::default()).await.is_ok(),
                            None => false,
                        };
                        if !opened {
                            open_kde_settings();
                        }
                    }
                    Some(PortalMsg::Stop) | None => break,
                },
                Some(c) = async { match changed.as_mut() { Some(c) => c.next().await, None => std::future::pending().await } } => {
                    report(c.shortcuts(), &entries);
                },
                Some(a) = activated.next() => {
                    if let Some(e) = entries.get(a.shortcut_id()) {
                        let _ = events.send(HotkeyEvent { id: e.id, pressed: true });
                    }
                },
                Some(d) = deactivated.next() => {
                    if let Some(e) = entries.get(d.shortcut_id()) {
                        let _ = events.send(HotkeyEvent { id: e.id, pressed: false });
                    }
                },
            }
        }
        if let Some(s) = session {
            let _ = s.close().await;
        }
    }

    impl HotkeyBackend for PortalBackend {
        fn register(&mut self, id: u32, hotkey: &Hotkey) -> anyhow::Result<()> {
            self.register_named(id, &format!("hotkey{id}"), &hotkey.label(), hotkey)
        }

        fn register_named(&mut self, id: u32, name: &str, description: &str, hotkey: &Hotkey) -> anyhow::Result<()> {
            portal_trigger(hotkey).ok_or_else(|| anyhow!("key {} isn't supported", hotkey.label()))?;
            self.pending.push(PortalEntry {
                id,
                name: name.to_string(),
                description: description.to_string(),
                key: Some(hotkey.clone()),
                ours: true,
            });
            Ok(())
        }

        fn desktop_keys(&self) -> bool {
            true
        }

        fn register_desktop(&mut self, id: u32, name: &str, description: &str, suggested: Option<&Hotkey>) -> anyhow::Result<()> {
            self.pending.push(PortalEntry {
                id,
                name: name.to_string(),
                description: description.to_string(),
                key: suggested.filter(|k| portal_trigger(k).is_some()).cloned(),
                ours: false,
            });
            Ok(())
        }

        fn unregister_all(&mut self) {
            self.pending.clear();
        }

        fn commit(&mut self) -> anyhow::Result<()> {
            self.tx.send(PortalMsg::Bind(self.pending.clone())).map_err(|_| anyhow!("the portal thread stopped"))
        }

        fn name(&self) -> &str {
            "Desktop shortcuts"
        }

        fn reports_release(&self) -> bool {
            true
        }

        fn desktop_status(&self) -> DesktopStatus {
            self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        fn open_settings(&mut self) -> bool {
            self.tx.send(PortalMsg::Configure).is_ok()
        }
    }

    impl Drop for PortalBackend {
        fn drop(&mut self) {
            let _ = self.tx.send(PortalMsg::Stop);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn every_known_key_maps() {
            for k in crate::keys::KEYS {
                assert!(evdev_key(k.code).is_some(), "{} has no evdev code", k.code);
            }
        }

        #[test]
        fn portal_triggers() {
            let hk: Hotkey = "ctrl+shift+a".parse().unwrap();
            assert_eq!(portal_trigger(&hk).unwrap(), "CTRL+SHIFT+a");
            let hk: Hotkey = "super+F5".parse().unwrap();
            assert_eq!(portal_trigger(&hk).unwrap(), "LOGO+F5");
        }

        #[test]
        fn keypad_and_number_row_are_different_keys() {
            assert_eq!(code_for(KeyCode::KEY_KP0), Some("Numpad0"));
            assert_eq!(code_for(KeyCode::KEY_0), Some("Digit0"));
            assert_eq!(code_for(KeyCode::KEY_KPENTER), Some("NumpadEnter"));
        }

        /// Records a key press from a virtual keyboard (needs the input group and /dev/uinput).
        #[test]
        #[ignore]
        fn evdev_records_a_key() {
            use evdev::uinput::VirtualDevice;
            use evdev::{AttributeSet, KeyEvent};
            let mut keys = AttributeSet::<KeyCode>::new();
            for k in [KeyCode::KEY_A, KeyCode::KEY_ENTER, KeyCode::KEY_F24] {
                keys.insert(k);
            }
            let mut dev = VirtualDevice::builder().unwrap().name("Yappatone test keyboard").with_keys(&keys).unwrap().build().unwrap();
            std::thread::sleep(Duration::from_millis(300));
            let (tx, _rx) = crossbeam_channel::unbounded();
            let mut b = EvdevBackend::new(tx).unwrap();
            assert!(b.begin_capture());
            std::thread::sleep(Duration::from_millis(100));
            dev.emit(&[KeyEvent::new(KeyCode::KEY_F24, 1).into()]).unwrap();
            dev.emit(&[KeyEvent::new(KeyCode::KEY_F24, 0).into()]).unwrap();
            let mut got = None;
            for _ in 0..50 {
                got = b.take_captured();
                if got.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(got.map(|h| h.key), Some("F24".to_string()));
        }

        /// Opens the keyboards (needs the input group) without registering anything.
        #[test]
        #[ignore]
        fn evdev_opens_keyboards() {
            let (tx, _rx) = crossbeam_channel::unbounded();
            let b = EvdevBackend::new(tx).unwrap();
            assert!(b.device_count() > 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_key_converts_for_global_hotkey() {
        for k in crate::keys::KEYS {
            let hk = Hotkey::new(Default::default(), k.code);
            assert!(GlobalHotkeyBackend::convert(&hk).is_ok(), "{}", k.code);
        }
    }
}
