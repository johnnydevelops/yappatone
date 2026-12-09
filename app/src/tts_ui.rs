//! The Speak page (text to speech).

use std::collections::HashMap;
use std::sync::Arc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use yappatone_core::engine::EngineCmd;
use yappatone_core::sounds::SoundData;
use yappatone_tts::{Cancel, Cancelled, TtsEngine, TtsRequest, VoiceInfo};

use crate::app::{App, Shared};
use crate::voice::param_item;
use crate::work::Work;
use crate::*;

/// Engine key for speech playback.
pub const TTS_KEY: u64 = 0x7715;
const HISTORY: usize = 25;

pub struct Spoken {
    pub text: String,
    pub detail: String,
    pub audio: Arc<SoundData>,
}

#[derive(Default)]
pub struct Speak {
    pub engines: Vec<Arc<dyn TtsEngine>>,
    pub voices: HashMap<String, Vec<VoiceInfo>>,
    pub loading_voices: Option<String>,
    pub busy: bool,
    pub seq: u64,
    pub cancel: Option<Cancel>,
    pub history: Vec<Spoken>,
    pub status: String,
    /// Engine being set up, its progress and how to stop it.
    pub installing: Option<String>,
    pub install_progress: f32,
    pub install_status: String,
    pub install_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Say this once the engine is set up (Speak was pressed before it was).
    pub speak_after_install: Option<String>,
    pub piper_catalog: Option<Vec<yappatone_tts::install::PiperVoice>>,
    loading_catalog: bool,
    /// Routing for the next utterance (to mic, to me), overriding the page's switches.
    pub route: Option<(bool, bool)>,
    routes: HashMap<u64, (bool, bool)>,
}

/// Engines Yappatone can download by itself, and roughly how much.
fn install_note(engine: &str) -> Option<&'static str> {
    Some(match engine {
        "sapi4" => "Yappatone can download OpenSAPI4 (Microsoft Sam, Mike, Mary and the TruVoice voices) and set it up for you. It's about 15 MB, from the OpenSAPI4 project.",
        "piper" => "Yappatone can download Piper and a natural English voice and set them up for you. It's about 90 MB, from the Piper project. You can get more voices afterwards.",
        "espeak" if cfg!(windows) => "Yappatone can download eSpeak NG and set it up for you. It's about 13 MB, from the eSpeak NG project.",
        "espeak" => "Yappatone can download eSpeak NG and set it up for you. It comes with Piper's download, about 26 MB.",
        _ => return None,
    })
}

impl App {
    /// Use programs set up earlier for any engine the user hasn't pointed elsewhere.
    fn adopt_installed_tools(&mut self) {
        use yappatone_tts::install as inst;
        let tools = self.paths.tools_dir();
        let t = &mut self.settings.tts;
        if t.opensapi4_path.is_none() {
            t.opensapi4_path = inst::installed_opensapi4(&tools);
        }
        if t.piper_path.is_none() {
            t.piper_path = inst::installed_piper(&tools);
        }
        if t.piper_voices_dir.is_none() && inst::piper_voices_dir(&tools).is_dir() {
            t.piper_voices_dir = Some(inst::piper_voices_dir(&tools));
        }
        if t.espeak_path.is_none() {
            // Prefer an installed eSpeak NG; fall back to the one we set up.
            let system = yappatone_tts::Espeak::new(None).check().is_ok();
            if !system {
                t.espeak_path = inst::installed_espeak(&tools);
            }
        }
    }

    /// Download and set up an engine on a background thread.
    pub(crate) fn install_engine(&mut self, engine: &str, speak_after: bool) {
        if self.speak.installing.is_some() || install_note(engine).is_none() {
            return;
        }
        if speak_after {
            let text = self.ui().global::<SpeakState>().get_text().to_string();
            self.speak.speak_after_install = Some(text);
        }
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.speak.install_cancel = Some(cancel.clone());
        self.speak.installing = Some(engine.to_string());
        self.speak.install_progress = 0.0;
        self.speak.install_status = "Starting…".into();
        let tools = self.paths.tools_dir();
        let engine = engine.to_string();
        self.spawn(move |tx| {
            use yappatone_tts::install as inst;
            let phase = |label: &'static str, from: f32, span: f32| {
                let tx = tx.clone();
                let mut last = 0.0f32;
                move |got: u64, total: Option<u64>| {
                    let p = from + span * total.map(|t| got as f32 / t.max(1) as f32).unwrap_or(0.0);
                    if p - last >= 0.01 || p >= from + span {
                        last = p;
                        let mb = got as f32 / 1_048_576.0;
                        let _ = tx.send(Work::InstallProgress(p, format!("{label} {mb:.1} MB")));
                    }
                }
            };
            let result = (|| -> anyhow::Result<Option<std::path::PathBuf>> {
                match engine.as_str() {
                    "sapi4" => Ok(Some(inst::install_opensapi4(&tools, &mut phase("Downloading OpenSAPI4", 0.0, 1.0), &cancel)?)),
                    "espeak" => Ok(Some(inst::install_espeak(&tools, &mut phase("Downloading eSpeak NG", 0.0, 1.0), &cancel)?)),
                    "piper" => {
                        let program = inst::install_piper(&tools, &mut phase("Downloading Piper", 0.0, 0.3), &cancel)?;
                        let voices = inst::piper_voices_dir(&tools);
                        let has_voice = std::fs::read_dir(&voices).map(|d| d.flatten().any(|e| e.path().extension().is_some_and(|x| x == "onnx"))).unwrap_or(false);
                        if !has_voice {
                            inst::install_piper_voice_by_key(inst::DEFAULT_PIPER_VOICE, &voices, &mut phase("Downloading a voice", 0.3, 0.7), &cancel)?;
                        }
                        Ok(Some(program))
                    }
                    _ => Ok(None),
                }
            })();
            let _ = tx.send(Work::Installed { engine, result: result.map_err(|e| format!("{e:#}")) });
        });
        self.refresh_speak();
    }

    pub(crate) fn on_install_progress(&mut self, p: f32, text: String) {
        self.speak.install_progress = p;
        self.speak.install_status = text;
        if let Some(ui) = self.ui.upgrade() {
            let s = ui.global::<SpeakState>();
            s.set_install_progress(p);
            s.set_install_status(self.speak.install_status.clone().into());
        }
    }

    pub(crate) fn on_installed(&mut self, engine: String, result: Result<Option<std::path::PathBuf>, String>) {
        use yappatone_tts::install as inst;
        self.speak.installing = None;
        self.speak.install_cancel = None;
        let tools = self.paths.tools_dir();
        match result {
            Ok(path) => {
                let t = &mut self.settings.tts;
                match engine.as_str() {
                    "sapi4" => t.opensapi4_path = path,
                    "espeak" => t.espeak_path = path,
                    "piper" | "piper-voice" => {
                        if path.is_some() {
                            t.piper_path = path;
                        }
                        t.piper_voices_dir = Some(inst::piper_voices_dir(&tools));
                        // Piper's download also brings eSpeak NG on Linux and macOS.
                        if t.espeak_path.is_none() && yappatone_tts::Espeak::new(None).check().is_err() {
                            t.espeak_path = inst::installed_espeak(&tools);
                        }
                    }
                    _ => {}
                }
                self.settings_dirty = true;
                self.toast(if engine == "piper-voice" { "Voice downloaded." } else { "All set: the voices are ready." }, false);
                self.tts_init();
                self.refresh_settings_pub();
                if let Some(text) = self.speak.speak_after_install.take().filter(|t| !t.trim().is_empty()) {
                    self.tts_say(&text, None);
                }
            }
            Err(e) => {
                self.speak.speak_after_install = None;
                if e != "cancelled" {
                    self.toast(&format!("Setting it up failed: {e}"), true);
                }
            }
        }
        self.refresh_speak();
    }

    fn load_piper_catalog(&mut self) {
        if self.speak.piper_catalog.is_some() || self.speak.loading_catalog {
            return;
        }
        self.speak.loading_catalog = true;
        self.spawn(|tx| {
            let r = yappatone_tts::install::piper_catalog().map_err(|e| format!("{e:#}"));
            let _ = tx.send(Work::PiperCatalog(r));
        });
    }

    pub(crate) fn on_piper_catalog(&mut self, result: Result<Vec<yappatone_tts::install::PiperVoice>, String>) {
        self.speak.loading_catalog = false;
        match result {
            Ok(v) => self.speak.piper_catalog = Some(v),
            Err(e) => log::warn!("Piper voice list: {e}"),
        }
        self.refresh_speak();
    }

    /// Catalog voices not downloaded yet.
    fn piper_missing(&self) -> Vec<yappatone_tts::install::PiperVoice> {
        let dir = self.settings.tts.piper_voices_dir.clone().unwrap_or_else(|| yappatone_tts::install::piper_voices_dir(&self.paths.tools_dir()));
        self.speak
            .piper_catalog
            .iter()
            .flatten()
            .filter(|v| !dir.join(format!("{}.onnx", v.key)).exists())
            .cloned()
            .collect()
    }

    fn install_piper_voice(&mut self, i: usize) {
        let Some(voice) = self.piper_missing().get(i).cloned() else { return };
        if self.speak.installing.is_some() {
            return;
        }
        let dir = self.settings.tts.piper_voices_dir.clone().unwrap_or_else(|| yappatone_tts::install::piper_voices_dir(&self.paths.tools_dir()));
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.speak.install_cancel = Some(cancel.clone());
        self.speak.installing = Some("piper-voice".into());
        self.speak.install_progress = 0.0;
        self.speak.install_status = format!("Downloading {}", voice.label);
        self.spawn(move |tx| {
            let tx2 = tx.clone();
            let label = voice.label.clone();
            let total = voice.bytes.max(1);
            let mut done_before = 0u64;
            let mut last_total = 0u64;
            let result = yappatone_tts::install::install_piper_voice(
                &voice,
                &dir,
                &mut |got, _| {
                    // Several files: count bytes across them against the voice's size.
                    if got < last_total {
                        done_before += last_total;
                    }
                    last_total = got;
                    let p = ((done_before + got) as f32 / total as f32).min(1.0);
                    let _ = tx2.send(Work::InstallProgress(p, format!("Downloading {label}")));
                },
                &cancel,
            );
            let _ = tx.send(Work::Installed { engine: "piper-voice".into(), result: result.map(|_| None).map_err(|e| format!("{e:#}")) });
        });
        self.refresh_speak();
    }

    pub(crate) fn tts_init(&mut self) {
        self.adopt_installed_tools();
        self.speak.engines = yappatone_tts::engines(&self.settings.tts);
        self.speak.voices.clear();
        self.refresh_speak();
    }

    fn tts_engine(&self) -> Option<Arc<dyn TtsEngine>> {
        let id = &self.settings.speak.engine;
        self.speak.engines.iter().find(|e| e.id() == id).or(self.speak.engines.first()).cloned()
    }

    fn tts_voice_id(&self, engine: &str) -> Option<String> {
        let voices = self.speak.voices.get(engine)?;
        let chosen = self.settings.speak.voices.get(engine);
        chosen
            .and_then(|c| voices.iter().find(|v| &v.id == c))
            .or_else(|| voices.iter().find(|v| v.id == "en" || v.name.starts_with("English")))
            .or(voices.first())
            .map(|v| v.id.clone())
    }

    /// Load an engine's voices in the background (some engines run a program to list them).
    fn tts_load_voices(&mut self, engine: Arc<dyn TtsEngine>) {
        let id = engine.id().to_string();
        if self.speak.voices.contains_key(&id) || self.speak.loading_voices.as_deref() == Some(&id) || engine.check().is_err() {
            return;
        }
        self.speak.loading_voices = Some(id.clone());
        self.spawn(move |tx| {
            let result = engine.voices().map_err(|e| format!("{e:#}"));
            let _ = tx.send(Work::TtsVoices { engine: id, result });
        });
    }

    pub(crate) fn on_tts_voices(&mut self, engine: String, result: Result<Vec<VoiceInfo>, String>) {
        self.speak.loading_voices = None;
        match result {
            Ok(v) => {
                self.speak.voices.insert(engine, v);
            }
            Err(e) => {
                self.speak.voices.insert(engine, Vec::new());
                self.speak.status = format!("Couldn't list voices: {e}");
            }
        }
        self.refresh_speak();
    }

    pub(crate) fn refresh_speak(&mut self) {
        let Some(engine) = self.tts_engine() else { return };
        let id = engine.id().to_string();
        self.tts_load_voices(engine.clone());
        let ui = self.ui();
        let s = ui.global::<SpeakState>();
        let names: Vec<SharedString> = self.speak.engines.iter().map(|e| SharedString::from(short_name(e.id(), e.name()))).collect();
        s.set_engines(ModelRc::new(VecModel::from(names)));
        s.set_engine(self.speak.engines.iter().position(|e| e.id() == id).unwrap_or(0) as i32);
        match engine.check() {
            Ok(()) => s.set_available(true),
            Err(hint) => {
                s.set_available(false);
                s.set_setup_hint(hint.message.clone().into());
                s.set_setup_url(hint.url.clone().unwrap_or_default().into());
            }
        }
        // A Piper that's installed but has no voice yet can still be fixed with one click.
        let piper_without_voice = id == "piper" && self.settings.tts.piper_path.is_some() && engine.check().is_err();
        s.set_can_install(install_note(&id).is_some() && (engine.check().is_err() || piper_without_voice));
        s.set_install_note(install_note(&id).unwrap_or("").into());
        s.set_installing(self.speak.installing.is_some());
        s.set_install_progress(self.speak.install_progress);
        s.set_install_status(self.speak.install_status.clone().into());
        let show_catalog = id == "piper" && engine.check().is_ok();
        if show_catalog {
            self.load_piper_catalog();
        }
        let catalog: Vec<SharedString> =
            self.piper_missing().iter().map(|v| SharedString::from(format!("{} ({} MB)", v.label, v.bytes / 1_048_576))).collect();
        s.set_show_catalog(show_catalog && !catalog.is_empty());
        s.set_piper_catalog(ModelRc::new(VecModel::from(catalog)));
        let voices = self.speak.voices.get(&id).cloned().unwrap_or_default();
        let voice = self.tts_voice_id(&id);
        let labels: Vec<SharedString> = voices
            .iter()
            .map(|v| {
                let mut l = v.name.clone();
                if let Some(g) = &v.gender {
                    l.push_str(&format!(" ({g})"));
                }
                SharedString::from(l)
            })
            .collect();
        s.set_voices(ModelRc::new(VecModel::from(labels)));
        s.set_voice(voice.as_ref().and_then(|v| voices.iter().position(|x| &x.id == v)).map(|i| i as i32).unwrap_or(-1));
        s.set_voices_status(if self.speak.loading_voices.is_some() { "Loading voices…".into() } else { "".into() });
        let specs = engine.params(voice.as_deref());
        let saved = self.settings.speak.params.get(&id);
        let params: Vec<ParamItem> = specs.iter().map(|p| param_item(p, p.sanitize(saved.and_then(|m| m.get(&p.id)).copied().unwrap_or(p.default)))).collect();
        if !crate::util::update_rows(&s.get_params(), &params) {
            s.set_params(ModelRc::new(VecModel::from(params)));
        }
        s.set_to_mic(self.settings.speak.to_mic);
        s.set_to_me(self.settings.speak.to_me);
        s.set_busy(self.speak.busy);
        s.set_status(self.speak.status.clone().into());
        let history: Vec<SpokenItem> = self.speak.history.iter().map(|h| SpokenItem { text: h.text.clone().into(), detail: h.detail.clone().into() }).collect();
        s.set_history(ModelRc::new(VecModel::from(history)));
    }

    /// Say `text` with the current engine/voice (also used by voice commands and scripts).
    pub(crate) fn tts_say(&mut self, text: &str, voice_override: Option<String>) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(engine) = self.tts_engine() else { return };
        if let Err(hint) = engine.check() {
            self.toast(&hint.message, true);
            return;
        }
        let id = engine.id().to_string();
        let voice = voice_override.or_else(|| self.tts_voice_id(&id));
        let mut req = TtsRequest::new(text.clone());
        req.voice = voice.clone();
        for p in engine.params(voice.as_deref()) {
            let v = self.settings.speak.params.get(&id).and_then(|m| m.get(&p.id)).copied().unwrap_or(p.default);
            req.params.insert(p.id.clone(), p.sanitize(v));
        }
        if let Some(c) = self.speak.cancel.take() {
            c.cancel();
        }
        let cancel = Cancel::new();
        self.speak.cancel = Some(cancel.clone());
        self.speak.seq += 1;
        let seq = self.speak.seq;
        if let Some(r) = self.speak.route.take() {
            self.speak.routes.insert(seq, r);
        }
        self.speak.busy = true;
        self.speak.status = String::new();
        let rate = self.audio.sample_rate() as u32;
        self.spawn(move |tx| {
            let result = engine
                .synthesize(&req, &cancel)
                .and_then(|pcm| SoundData::from_interleaved(&pcm.samples, pcm.channels as usize, pcm.sample_rate).resampled(rate))
                .map_err(|e| if e.downcast_ref::<Cancelled>().is_some() { "Stopped.".to_string() } else { format!("{e:#}") });
            let _ = tx.send(Work::TtsDone { seq, text: req.text, result });
        });
        self.refresh_speak();
    }

    pub(crate) fn on_tts_done(&mut self, seq: u64, text: String, result: Result<SoundData, String>) {
        if seq != self.speak.seq {
            return;
        }
        self.speak.busy = false;
        self.speak.cancel = None;
        match result {
            Ok(data) => {
                let data = Arc::new(data);
                let detail = {
                    let engine = self.tts_engine();
                    let name = engine.as_ref().map(|e| short_name(e.id(), e.name())).unwrap_or_default();
                    let voice = engine
                        .and_then(|e| {
                            let id = self.tts_voice_id(e.id())?;
                            self.speak.voices.get(e.id())?.iter().find(|v| v.id == id).map(|v| v.name.clone())
                        })
                        .unwrap_or_default();
                    format!("{name}  {voice}  {:.1} s", data.duration_secs())
                };
                let (to_mic, to_me) = self
                    .speak
                    .routes
                    .remove(&seq)
                    .unwrap_or((self.settings.speak.to_mic, self.settings.speak.to_me));
                self.play_data(TTS_KEY, data.clone(), to_mic && self.settings.sounds_to_mic, to_me);
                self.speak.history.insert(0, Spoken { text, detail, audio: data });
                self.speak.history.truncate(HISTORY);
                self.speak.status.clear();
            }
            Err(e) => {
                self.speak.status = e.clone();
                if e != "Stopped." {
                    self.toast(&format!("Speech failed: {e}"), true);
                }
            }
        }
        self.refresh_speak();
    }

    pub(crate) fn tts_tick(&mut self) {}

    /// Say something for a command or script, choosing whether it goes to the mic.
    pub(crate) fn tts_say_routed(&mut self, text: &str, voice: Option<String>, to_mic: bool) {
        self.speak.route = Some((to_mic, true));
        self.tts_say(text, voice);
    }

    fn tts_save(&mut self, i: usize) {
        let Some(h) = self.speak.history.get(i) else {
            self.toast("Say something first.", false);
            return;
        };
        let name: String = h.text.chars().take(32).collect();
        let audio = h.audio.clone();
        let tab = self.board.library.tabs.first().cloned().unwrap_or_else(|| "Main".into());
        if self.add_generated(&name, &audio, &tab).is_some() {
            self.toast(&format!("Saved \"{name}\" to the soundboard."), false);
        }
    }
}

fn short_name(id: &str, name: &str) -> String {
    match id {
        "gtts" => "Google".into(),
        "sapi4" => "SAPI4".into(),
        "espeak" => "eSpeak".into(),
        "piper" => "Piper".into(),
        "system" => "System".into(),
        _ => name.into(),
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
    let s = ui.global::<SpeakState>();
    on!(s, on_select_engine, app, |a, i| {
        if let Some(e) = a.speak.engines.get(i as usize) {
            a.settings.speak.engine = e.id().into();
            a.settings_dirty = true;
            a.speak.status.clear();
        }
        a.refresh_speak();
    });
    on!(s, on_select_voice, app, |a, i| {
        let Some(engine) = a.tts_engine() else { return };
        let id = engine.id().to_string();
        if let Some(v) = a.speak.voices.get(&id).and_then(|v| v.get(i as usize)).map(|v| v.id.clone()) {
            a.settings.speak.voices.insert(id, v);
            a.settings_dirty = true;
        }
        a.refresh_speak();
    });
    on!(s, on_set_param, app, |a, i, norm| {
        let Some(engine) = a.tts_engine() else { return };
        let id = engine.id().to_string();
        let voice = a.tts_voice_id(&id);
        if let Some(p) = engine.params(voice.as_deref()).get(i as usize) {
            a.settings.speak.params.entry(id).or_default().insert(p.id.clone(), p.from_normalized(norm));
            a.settings_dirty = true;
        }
        a.refresh_speak();
    });
    on!(s, on_speak, app, |a| {
        let text = a.ui().global::<SpeakState>().get_text().to_string();
        if text.trim().is_empty() {
            a.toast("Type something to say first.", false);
            return;
        }
        let missing = a.tts_engine().filter(|e| e.check().is_err()).map(|e| e.id().to_string());
        match missing {
            // Not set up yet: set it up, then say it.
            Some(engine) if install_note(&engine).is_some() => a.install_engine(&engine, true),
            _ => a.tts_say(&text, None),
        }
    });
    on!(s, on_install_engine, app, |a| {
        if let Some(e) = a.tts_engine() {
            let id = e.id().to_string();
            a.install_engine(&id, false);
        }
    });
    on!(s, on_cancel_install, app, |a| {
        if let Some(c) = &a.speak.install_cancel {
            c.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    on!(s, on_install_voice, app, |a, i| a.install_piper_voice(i as usize));
    on!(s, on_stop, app, |a| {
        if let Some(c) = a.speak.cancel.take() {
            c.cancel();
        }
        a.speak.busy = false;
        a.audio.send(EngineCmd::Stop { key: TTS_KEY });
        a.refresh_speak();
    });
    on!(s, on_toggle_to_mic, app, |a| {
        a.settings.speak.to_mic = !a.settings.speak.to_mic;
        a.settings_dirty = true;
        a.refresh_speak();
    });
    on!(s, on_toggle_to_me, app, |a| {
        a.settings.speak.to_me = !a.settings.speak.to_me;
        a.settings_dirty = true;
        a.refresh_speak();
    });
    on!(s, on_save_sound, app, |a| a.tts_save(0));
    on!(s, on_save_history, app, |a, i| a.tts_save(i as usize));
    on!(s, on_replay, app, |a, i| {
        if let Some(h) = a.speak.history.get(i as usize) {
            let audio = h.audio.clone();
            let (to_mic, to_me) = (a.settings.speak.to_mic && a.settings.sounds_to_mic, a.settings.speak.to_me);
            a.play_data(TTS_KEY, audio, to_mic, to_me);
        }
    });
    on!(s, on_open_url, app, |_a, url| crate::util::open(&url));
    on!(s, on_open_setup, app, |a| a.ui().global::<AppState>().set_page(6));
}
