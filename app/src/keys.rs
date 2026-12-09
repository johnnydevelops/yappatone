//! App keybinds: global keys for the app's own actions (stop sounds, mic, next voice…).

use slint::{ComponentHandle, ModelRc, VecModel};
use yappatone_commands::Hotkey;
use yappatone_core::engine::EngineCmd;

use crate::app::{App, Shared};
use crate::commands_ui::HotkeyTarget;
use crate::*;

/// (id, name, what it does). The id is what's saved in settings.
pub const APP_KEYS: &[(&str, &str, &str)] = &[
    ("stop_sounds", "Stop sounds", "Stops every sound and speech that's playing"),
    ("toggle_mic", "Mic on/off", "Mutes or unmutes your voice"),
    ("push_to_talk", "Push to talk", "Your mic is on only while you hold the key"),
    ("push_to_mute", "Push to mute", "Your mic is off while you hold the key"),
    ("toggle_fx", "Voice FX on/off", "Switches the voice effects on or off"),
    ("next_voice", "Next voice", "Switches to the next voice in the list"),
    ("prev_voice", "Previous voice", "Switches to the previous voice in the list"),
    ("toggle_hear", "Hear myself on/off", "Listen to yourself in your headphones"),
    ("toggle_private", "Private mode on/off", "Only you hear your voice"),
    ("save_clip", "Save last 30 s", "Keeps the last 30 seconds of your mic as a sound"),
    ("stop_speech", "Stop speaking", "Stops text to speech"),
    ("speak_box", "Speak the text box", "Says what's typed on the Speak page"),
    ("toggle_listening", "Voice commands on/off", "Starts or stops listening for voice commands"),
    ("show_window", "Show or hide the window", "Brings the window up, or hides it to the tray"),
    ("panic", "Panic", "Mutes your mic, stops all sounds and clears effect tails"),
];

/// Run `f` on the UI thread once the current callback has returned and released the app.
fn later(ui: AppWindow, f: impl FnOnce(AppWindow) + 'static) {
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
        if let Some(ui) = weak.upgrade() {
            f(ui);
        }
    });
}

impl App {
    /// A keybind went down or up.
    pub(crate) fn run_app_key(&mut self, id: &str, pressed: bool) {
        let flags = &mut self.settings.flags;
        let mut flags_changed = true;
        match (id, pressed) {
            ("push_to_talk", p) => flags.mic_live = p,
            ("push_to_mute", p) => flags.mic_live = !p,
            (_, false) => return,
            ("toggle_mic", _) => flags.mic_live = !flags.mic_live,
            ("toggle_fx", _) => flags.voice_fx = !flags.voice_fx,
            ("toggle_hear", _) => flags.hear_myself = !flags.hear_myself,
            ("toggle_private", _) => flags.private = !flags.private,
            _ => flags_changed = false,
        }
        if flags_changed {
            self.audio.set_flags(self.settings.flags);
            self.settings_dirty = true;
            self.refresh_flags_pub();
            return;
        }
        match id {
            "stop_sounds" => self.audio.send(EngineCmd::StopAll),
            "next_voice" | "prev_voice" => {
                let n = self.doc.presets.len();
                let i = if id == "next_voice" { (self.doc.current + 1) % n } else { (self.doc.current + n - 1) % n };
                self.select_preset(i);
                let name = self.doc.presets[i].name.clone();
                self.toast(&format!("Switched to {name}"), false);
            }
            "save_clip" => self.save_clip(),
            // These run UI callbacks, which need the app themselves: run them after this one returns.
            "stop_speech" => later(self.ui(), |ui| ui.global::<SpeakState>().invoke_stop()),
            "speak_box" => later(self.ui(), |ui| ui.global::<SpeakState>().invoke_speak()),
            "toggle_listening" => later(self.ui(), |ui| ui.global::<CommandsState>().invoke_toggle_listening()),
            "show_window" => {
                let ui = self.ui();
                if ui.window().is_visible() && !ui.window().is_minimized() {
                    if self.tray.is_some() {
                        let _ = ui.hide();
                    } else {
                        ui.window().set_minimized(true);
                    }
                } else {
                    self.show_window();
                }
            }
            "panic" => later(self.ui(), |ui| ui.global::<VoiceState>().invoke_kill()),
            _ => {}
        }
    }

    pub(crate) fn refresh_keys(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let uses = self.hotkey_uses();
        let desktop = self.desktop_keys();
        let rows: Vec<KeyRow> = APP_KEYS
            .iter()
            .map(|(id, name, desc)| {
                if desktop {
                    // The desktop picks these keys: show what it assigned.
                    return KeyRow { name: (*name).into(), description: (*desc).into(), key: self.desktop_key(id).into(), conflict: "".into() };
                }
                let hk = self.settings.keybinds.get(*id).and_then(|h| h.parse::<Hotkey>().ok());
                let conflict = hk
                    .as_ref()
                    .map(|h| {
                        let others: Vec<String> = uses.iter().filter(|(l, owner)| *l == h.label() && owner != name).map(|(_, o)| o.clone()).collect();
                        if others.is_empty() { String::new() } else { format!("Also used by {}", others.join(" and ")) }
                    })
                    .unwrap_or_default();
                KeyRow {
                    name: (*name).into(),
                    description: (*desc).into(),
                    key: hk.map(|h| h.label()).unwrap_or_default().into(),
                    conflict: conflict.into(),
                }
            })
            .collect();
        let s = ui.global::<KeysState>();
        s.set_rows(ModelRc::new(VecModel::from(rows)));
        s.set_desktop(desktop);
        s.set_backend(self.cmds.backend_name.clone().into());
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
    let s = ui.global::<KeysState>();
    on!(s, on_set_key, app, |a, i| {
        if let Some((id, _, _)) = APP_KEYS.get(i as usize) {
            a.begin_hotkey_capture(HotkeyTarget::AppKey(id));
        }
    });
    on!(s, on_open_desktop_settings, app, |a| a.open_desktop_shortcuts());
    on!(s, on_window_key, app, |a, text, ctrl, alt, shift, meta, pressed| {
        a.window_key(&text, yappatone_commands::Modifiers { ctrl, alt, shift, meta }, pressed);
    });
    on!(s, on_clear_key, app, |a, i| {
        if let Some((id, _, _)) = APP_KEYS.get(i as usize) {
            a.settings.keybinds.remove(*id);
            a.settings_dirty = true;
            a.commands_changed();
        }
    });
}
