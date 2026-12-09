//! App audio passthrough on the Mixer page. Any number of apps can be passed through at once:
//! they all play into the same private sink, which the engine mixes into the mic.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, ModelRc, VecModel};
use yappatone_core::engine::passthrough::{self, AppAudio, Passthrough};

use crate::app::{App, Shared};
use crate::*;

pub struct Pass {
    pub engine: Passthrough,
    pub apps: Vec<AppAudio>,
    /// Apps the user switched on (by app key). New streams from them are caught automatically.
    pub chosen: HashSet<String>,
    pub status: String,
    last_scan: Instant,
}

impl Default for Pass {
    fn default() -> Self {
        Self { engine: Passthrough::default(), apps: Vec::new(), chosen: HashSet::new(), status: String::new(), last_scan: Instant::now() - Duration::from_secs(60) }
    }
}

impl App {
    /// The source the engine should record app audio from, if passthrough is set up.
    pub(crate) fn passthrough_source(&self) -> Option<String> {
        (passthrough::supported() && !self.pass.chosen.is_empty()).then(|| passthrough::SOURCE_NAME.to_string())
    }

    fn scan_apps(&mut self) {
        self.pass.last_scan = Instant::now();
        match self.pass.engine.apps() {
            Ok(apps) => {
                // Catch streams that started after an app was switched on (next song, new tab…).
                for a in apps.iter().filter(|a| self.pass.chosen.contains(&a.key) && !a.passed) {
                    if let Err(e) = self.pass.engine.capture(a) {
                        self.pass.status = format!("{e:#}");
                    }
                }
                self.pass.apps = if apps.iter().any(|a| self.pass.chosen.contains(&a.key) && !a.passed) {
                    self.pass.engine.apps().unwrap_or(apps)
                } else {
                    apps
                };
            }
            Err(e) => self.pass.status = format!("{e:#}"),
        }
        self.refresh_passthrough();
    }

    pub(crate) fn passthrough_tick(&mut self) {
        let interval = if self.pass.chosen.is_empty() { Duration::from_secs(5) } else { Duration::from_secs(2) };
        let page = self.ui.upgrade().map(|u| u.global::<AppState>().get_page()).unwrap_or(0);
        // Scan while the mixer is open, or while something is passed through.
        if passthrough::supported() && (page == 3 || !self.pass.chosen.is_empty()) && self.pass.last_scan.elapsed() > interval {
            self.scan_apps();
        }
    }

    pub(crate) fn refresh_passthrough(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<MixerState>();
        s.set_pass_supported(passthrough::supported());
        s.set_pass_moves_apps(passthrough::moves_apps());
        s.set_pass_status(self.pass.status.clone().into());
        s.set_pass_to_mic(self.settings.flags.passthrough_to_mic);
        s.set_pass_to_me(self.settings.flags.passthrough_to_me);
        let items: Vec<AppAudioItem> = self
            .pass
            .apps
            .iter()
            .map(|a| AppAudioItem { name: a.name.clone().into(), detail: a.detail.clone().into(), on: self.pass.chosen.contains(&a.key) })
            .collect();
        s.set_apps(ModelRc::new(VecModel::from(items)));
    }

    fn toggle_app(&mut self, i: usize) {
        let Some(app) = self.pass.apps.get(i).cloned() else { return };
        self.pass.status.clear();
        let was_empty = self.pass.chosen.is_empty();
        if self.pass.chosen.remove(&app.key) {
            self.pass.engine.release(&app);
        } else {
            if let Err(e) = self.pass.engine.capture(&app) {
                self.pass.status = format!("Couldn't pass \"{}\" through: {e:#}", app.name);
                self.refresh_passthrough();
                return;
            }
            self.pass.chosen.insert(app.key.clone());
            // Where apps keep playing to the speakers, also playing them "to me" would double them.
            if !passthrough::moves_apps() && self.settings.flags.passthrough_to_me {
                self.settings.flags.passthrough_to_me = false;
                self.audio.set_flags(self.settings.flags);
                self.settings_dirty = true;
            }
        }
        // The engine records app audio only while at least one app is on.
        if was_empty != self.pass.chosen.is_empty() {
            self.start_audio(false);
        }
        self.scan_apps();
    }

    pub(crate) fn passthrough_shutdown(&mut self) {
        self.pass.engine.shutdown();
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
    let s = ui.global::<MixerState>();
    on!(s, on_toggle_app, app, |a, i| a.toggle_app(i as usize));
    on!(s, on_refresh_apps, app, |a| a.scan_apps());
    on!(s, on_toggle_pass_mic, app, |a| {
        a.settings.flags.passthrough_to_mic = !a.settings.flags.passthrough_to_mic;
        a.audio.set_flags(a.settings.flags);
        a.settings_dirty = true;
        a.refresh_passthrough();
    });
    on!(s, on_toggle_pass_me, app, |a| {
        a.settings.flags.passthrough_to_me = !a.settings.flags.passthrough_to_me;
        a.audio.set_flags(a.settings.flags);
        a.settings_dirty = true;
        a.refresh_passthrough();
    });
}
