//! Simulated keyboard and mouse input, for "press keys" / "type text" / "click" actions.
//!
//! * [`EnigoInjector`] on Windows, macOS and Linux/X11.
//! * [`UinputInjector`] on Linux/Wayland: a virtual keyboard and mouse made through
//!   `/dev/uinput`. That device usually needs a udev rule (see [`UINPUT_HELP`]). It types by key
//!   position on a US layout, so other layouts may get other characters for punctuation.

use crate::keys;
use crate::model::{Hotkey, MouseButton};

/// Sends key presses and clicks to whatever app has focus.
pub trait InputInjector: Send {
    fn key_down(&mut self, code: &str) -> anyhow::Result<()>;
    fn key_up(&mut self, code: &str) -> anyhow::Result<()>;
    fn type_text(&mut self, text: &str) -> anyhow::Result<()>;
    fn click(&mut self, button: MouseButton) -> anyhow::Result<()>;
    fn name(&self) -> &str;

    /// Press and release a combination: modifiers down, key tap, modifiers up.
    fn press_combo(&mut self, hk: &Hotkey) -> anyhow::Result<()> {
        let mods = modifier_codes(hk);
        for m in &mods {
            self.key_down(m)?;
        }
        let result = self.key_down(&hk.key).and_then(|_| self.key_up(&hk.key));
        for m in mods.iter().rev() {
            self.key_up(m)?;
        }
        result
    }
}

fn modifier_codes(hk: &Hotkey) -> Vec<&'static str> {
    let mut v = Vec::new();
    if hk.mods.ctrl {
        v.push("ControlLeft");
    }
    if hk.mods.alt {
        v.push("AltLeft");
    }
    if hk.mods.shift {
        v.push("ShiftLeft");
    }
    if hk.mods.meta {
        v.push("MetaLeft");
    }
    v
}

/// Resolve a key name from an action ("shift", "F5", "a") to its code.
pub fn key_code(name: &str) -> anyhow::Result<&'static str> {
    keys::lookup(name).map(|k| k.code).ok_or_else(|| anyhow::anyhow!("unknown key \"{name}\""))
}

/// How to make uinput usable without root.
pub const UINPUT_HELP: &str = "Pressing keys on this desktop needs access to /dev/uinput. Create \
    /etc/udev/rules.d/60-yappatone-uinput.rules containing\n  KERNEL==\"uinput\", GROUP=\"input\", MODE=\"0660\"\n\
    then run `sudo udevadm control --reload && sudo udevadm trigger`, and make sure you're in the input group.";

/// The best injector for this system.
pub fn auto_injector() -> anyhow::Result<Box<dyn InputInjector>> {
    #[cfg(target_os = "linux")]
    {
        let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var("XDG_SESSION_TYPE").is_ok_and(|s| s == "wayland");
        if wayland {
            return Ok(Box::new(UinputInjector::new()?));
        }
    }
    Ok(Box::new(EnigoInjector::new()?))
}

// ---------- enigo ----------

/// Input through the `enigo` crate.
pub struct EnigoInjector {
    enigo: enigo::Enigo,
}

impl EnigoInjector {
    pub fn new() -> anyhow::Result<Self> {
        let enigo = enigo::Enigo::new(&enigo::Settings::default()).map_err(|e| anyhow::anyhow!("can't simulate input here: {e}"))?;
        Ok(Self { enigo })
    }

    fn key(code: &str) -> Option<enigo::Key> {
        use enigo::Key as K;
        if let Some(info) = keys::by_code(code) {
            let sym = info.keysym;
            if sym.len() == 1 && (code.starts_with("Key") || code.starts_with("Digit")) {
                return sym.chars().next().map(K::Unicode);
            }
        }
        Some(match code {
            "F1" => K::F1, "F2" => K::F2, "F3" => K::F3, "F4" => K::F4, "F5" => K::F5, "F6" => K::F6,
            "F7" => K::F7, "F8" => K::F8, "F9" => K::F9, "F10" => K::F10, "F11" => K::F11, "F12" => K::F12,
            "F13" => K::F13, "F14" => K::F14, "F15" => K::F15, "F16" => K::F16, "F17" => K::F17, "F18" => K::F18,
            "F19" => K::F19, "F20" => K::F20,
            #[cfg(not(target_os = "macos"))]
            "F21" => K::F21,
            #[cfg(not(target_os = "macos"))]
            "F22" => K::F22,
            #[cfg(not(target_os = "macos"))]
            "F23" => K::F23,
            #[cfg(not(target_os = "macos"))]
            "F24" => K::F24,
            "Space" => K::Space, "Enter" | "NumpadEnter" => K::Return, "Tab" => K::Tab, "Escape" => K::Escape,
            "Backspace" => K::Backspace, "Delete" => K::Delete,
            #[cfg(not(target_os = "macos"))]
            "Insert" => K::Insert,
            "Home" => K::Home, "End" => K::End, "PageUp" => K::PageUp, "PageDown" => K::PageDown,
            "ArrowUp" => K::UpArrow, "ArrowDown" => K::DownArrow, "ArrowLeft" => K::LeftArrow, "ArrowRight" => K::RightArrow,
            "Minus" => K::Unicode('-'), "Equal" => K::Unicode('='), "BracketLeft" => K::Unicode('['),
            "BracketRight" => K::Unicode(']'), "Backslash" => K::Unicode('\\'), "Semicolon" => K::Unicode(';'),
            "Quote" => K::Unicode('\''), "Comma" => K::Unicode(','), "Period" => K::Unicode('.'), "Slash" => K::Unicode('/'),
            "Backquote" => K::Unicode('`'),
            "Numpad0" => K::Unicode('0'), "Numpad1" => K::Unicode('1'), "Numpad2" => K::Unicode('2'), "Numpad3" => K::Unicode('3'),
            "Numpad4" => K::Unicode('4'), "Numpad5" => K::Unicode('5'), "Numpad6" => K::Unicode('6'), "Numpad7" => K::Unicode('7'),
            "Numpad8" => K::Unicode('8'), "Numpad9" => K::Unicode('9'), "NumpadAdd" => K::Add, "NumpadSubtract" => K::Subtract,
            "NumpadMultiply" => K::Multiply, "NumpadDivide" => K::Divide, "NumpadDecimal" => K::Decimal,
            "CapsLock" => K::CapsLock, "PrintScreen" => K::PrintScr,
            #[cfg(all(unix, not(target_os = "macos")))]
            "ScrollLock" => K::ScrollLock,
            #[cfg(windows)]
            "ScrollLock" => K::Scroll,
            #[cfg(not(target_os = "macos"))]
            "Pause" => K::Pause,
            "MediaPlayPause" => K::MediaPlayPause, "MediaTrackNext" => K::MediaNextTrack, "MediaTrackPrevious" => K::MediaPrevTrack,
            #[cfg(not(target_os = "macos"))]
            "MediaStop" => K::MediaStop,
            "AudioVolumeUp" => K::VolumeUp, "AudioVolumeDown" => K::VolumeDown, "AudioVolumeMute" => K::VolumeMute,
            "ControlLeft" | "ControlRight" => K::Control, "ShiftLeft" | "ShiftRight" => K::Shift,
            "AltLeft" | "AltRight" => K::Alt, "MetaLeft" | "MetaRight" => K::Meta,
            _ => return None,
        })
    }

    fn send(&mut self, code: &str, dir: enigo::Direction) -> anyhow::Result<()> {
        use enigo::Keyboard;
        let key = Self::key(code).ok_or_else(|| anyhow::anyhow!("key {code} can't be pressed on this system"))?;
        self.enigo.key(key, dir).map_err(|e| anyhow::anyhow!("pressing {code}: {e}"))
    }
}

impl InputInjector for EnigoInjector {
    fn key_down(&mut self, code: &str) -> anyhow::Result<()> {
        self.send(code, enigo::Direction::Press)
    }
    fn key_up(&mut self, code: &str) -> anyhow::Result<()> {
        self.send(code, enigo::Direction::Release)
    }
    fn type_text(&mut self, text: &str) -> anyhow::Result<()> {
        use enigo::Keyboard;
        self.enigo.text(text).map_err(|e| anyhow::anyhow!("typing: {e}"))
    }
    fn click(&mut self, button: MouseButton) -> anyhow::Result<()> {
        use enigo::Mouse;
        let b = match button {
            MouseButton::Left => enigo::Button::Left,
            MouseButton::Right => enigo::Button::Right,
            MouseButton::Middle => enigo::Button::Middle,
        };
        self.enigo.button(b, enigo::Direction::Click).map_err(|e| anyhow::anyhow!("clicking: {e}"))
    }
    fn name(&self) -> &str {
        "System input"
    }
}

// ---------- uinput ----------

#[cfg(target_os = "linux")]
pub use uinput::UinputInjector;

#[cfg(target_os = "linux")]
mod uinput {
    use std::time::Duration;

    use evdev::uinput::VirtualDevice;
    use evdev::{AttributeSet, InputEvent, KeyCode, KeyEvent, RelativeAxisCode};

    use super::{InputInjector, UINPUT_HELP};
    use crate::hotkeys::evdev_key;
    use crate::keys;
    use crate::model::MouseButton;

    /// A virtual keyboard + mouse through /dev/uinput.
    pub struct UinputInjector {
        dev: VirtualDevice,
    }

    impl UinputInjector {
        pub fn new() -> anyhow::Result<Self> {
            let mut keys_set = AttributeSet::<KeyCode>::new();
            for k in keys::KEYS {
                if let Some(code) = evdev_key(k.code) {
                    keys_set.insert(code);
                }
            }
            for b in [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT, KeyCode::BTN_MIDDLE] {
                keys_set.insert(b);
            }
            let mut rel = AttributeSet::<RelativeAxisCode>::new();
            rel.insert(RelativeAxisCode::REL_X);
            rel.insert(RelativeAxisCode::REL_Y);
            let build = || -> std::io::Result<VirtualDevice> {
                VirtualDevice::builder()?
                    .name(crate::hotkeys::VIRTUAL_DEVICE_NAME_BYTES)
                    .with_keys(&keys_set)?
                    .with_relative_axes(&rel)?
                    .build()
            };
            let dev = build().map_err(|e| {
                if e.kind() == std::io::ErrorKind::PermissionDenied || e.kind() == std::io::ErrorKind::NotFound {
                    anyhow::anyhow!("{UINPUT_HELP}")
                } else {
                    anyhow::anyhow!("couldn't create a virtual keyboard: {e}")
                }
            })?;
            // Give the compositor a moment to pick up the new device before the first keys.
            std::thread::sleep(Duration::from_millis(150));
            Ok(Self { dev })
        }

        fn emit_key(&mut self, key: KeyCode, value: i32) -> anyhow::Result<()> {
            let ev: InputEvent = KeyEvent::new(key, value).into();
            self.dev.emit(&[ev]).map_err(|e| anyhow::anyhow!("sending a key: {e}"))
        }

        fn code(code: &str) -> anyhow::Result<KeyCode> {
            evdev_key(code).ok_or_else(|| anyhow::anyhow!("key {code} can't be pressed"))
        }
    }

    impl InputInjector for UinputInjector {
        fn key_down(&mut self, code: &str) -> anyhow::Result<()> {
            let k = Self::code(code)?;
            self.emit_key(k, 1)
        }

        fn key_up(&mut self, code: &str) -> anyhow::Result<()> {
            let k = Self::code(code)?;
            self.emit_key(k, 0)
        }

        fn type_text(&mut self, text: &str) -> anyhow::Result<()> {
            for c in text.chars() {
                let Some((code, shift)) = keys::us_layout_key_for(c) else {
                    log::debug!("can't type {c:?} with a virtual keyboard; skipped");
                    continue;
                };
                if shift {
                    self.key_down("ShiftLeft")?;
                }
                self.key_down(code)?;
                self.key_up(code)?;
                if shift {
                    self.key_up("ShiftLeft")?;
                }
                // Some apps drop keys that arrive in the same instant.
                std::thread::sleep(Duration::from_millis(4));
            }
            Ok(())
        }

        fn click(&mut self, button: MouseButton) -> anyhow::Result<()> {
            let b = match button {
                MouseButton::Left => KeyCode::BTN_LEFT,
                MouseButton::Right => KeyCode::BTN_RIGHT,
                MouseButton::Middle => KeyCode::BTN_MIDDLE,
            };
            self.emit_key(b, 1)?;
            self.emit_key(b, 0)
        }

        fn name(&self) -> &str {
            "Virtual keyboard"
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Creates and destroys the virtual device without sending any input.
        #[test]
        #[ignore]
        fn uinput_device_can_be_created() {
            let dev = UinputInjector::new();
            assert!(dev.is_ok(), "{:?}", dev.err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_maps_for_enigo() {
        for k in keys::KEYS {
            assert!(EnigoInjector::key(k.code).is_some(), "{}", k.code);
        }
    }

    #[test]
    fn key_names() {
        assert_eq!(key_code("shift").unwrap(), "ShiftLeft");
        assert_eq!(key_code("F5").unwrap(), "F5");
        assert!(key_code("banana").is_err());
    }

    /// Records what an injector was asked to do.
    #[derive(Default)]
    pub(crate) struct Recorder(pub Vec<String>);

    impl InputInjector for Recorder {
        fn key_down(&mut self, code: &str) -> anyhow::Result<()> {
            self.0.push(format!("down {code}"));
            Ok(())
        }
        fn key_up(&mut self, code: &str) -> anyhow::Result<()> {
            self.0.push(format!("up {code}"));
            Ok(())
        }
        fn type_text(&mut self, text: &str) -> anyhow::Result<()> {
            self.0.push(format!("type {text}"));
            Ok(())
        }
        fn click(&mut self, button: MouseButton) -> anyhow::Result<()> {
            self.0.push(format!("click {button:?}"));
            Ok(())
        }
        fn name(&self) -> &str {
            "recorder"
        }
    }

    #[test]
    fn combo_order() {
        let mut r = Recorder::default();
        r.press_combo(&"ctrl+shift+m".parse().unwrap()).unwrap();
        assert_eq!(r.0, ["down ControlLeft", "down ShiftLeft", "down KeyM", "up KeyM", "up ShiftLeft", "up ControlLeft"]);
    }
}
