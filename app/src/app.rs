//! The application controller: owns all state on the UI thread and wires the UI callbacks.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use yappatone_core::chain::ChainSpec;
use yappatone_core::dsp::{self, ModuleFactory, ModuleSpec, eq};
use yappatone_core::engine::vmic::{self, VmicState};
use yappatone_core::engine::{ChainSlot, EngineCmd, MonitorSource, Returned};
use yappatone_core::params::ParamSpec;

use crate::audio::Audio;
use crate::settings::{Paths, Settings, write_json_atomic};
use crate::voice::{self, Editing, History, VoiceDoc};
use crate::*;

pub type Shared = Rc<RefCell<App>>;

const BUFFER_SIZES: [u32; 7] = [0, 64, 128, 256, 512, 1024, 2048];
const REC_TEST_SECONDS: usize = 10;

pub struct App {
    pub(crate) ui: slint::Weak<AppWindow>,
    pub paths: Paths,
    pub settings: Settings,
    pub factory: ModuleFactory,
    pub audio: Audio,
    pub(crate) doc: VoiceDoc,
    pub(crate) history: History,
    pub(crate) editing: Editing,
    /// The other side of A/B for the current preset (`None` = A/B not in use).
    pub(crate) ab_other: Option<ChainSpec>,
    pub(crate) on_b: bool,
    pub(crate) eq_selected: Vec<i32>,
    pub(crate) modules_model: Rc<VecModel<ModuleItem>>,
    pub(crate) pending_label: Option<String>,
    pub(crate) rec_testing: bool,
    pub(crate) test_audio: Option<Arc<Vec<f32>>>,
    pub(crate) loop_testing: bool,
    pub(crate) settings_dirty: bool,
    pub(crate) voices_dirty: bool,
    pub(crate) last_save: Instant,
    pub(crate) toast_until: Option<Instant>,
    pub(crate) sys: sysinfo::System,
    pub(crate) pid: Option<sysinfo::Pid>,
    pub(crate) last_ram: Instant,
    pub(crate) meters: [f32; 7],
    pub(crate) mixer_specs: Vec<(String, String, ParamSpec)>,
    pub(crate) rng: rand::rngs::ThreadRng,
    pub(crate) board: crate::soundboard::Board,
    pub(crate) speak: crate::tts_ui::Speak,
    pub(crate) cmds: crate::commands_ui::Cmds,
    pub(crate) scripts: crate::scripts_ui::Scripts,
    pub(crate) pass: crate::passthrough_ui::Pass,
    pub(crate) tray: Option<crate::tray::Tray>,
    pub(crate) work_tx: std::sync::mpsc::Sender<crate::work::Work>,
    pub(crate) work_rx: std::sync::mpsc::Receiver<crate::work::Work>,
}

impl App {
    pub fn new(ui: &AppWindow) -> Shared {
        let paths = Paths::detect();
        if let Err(e) = paths.ensure() {
            log::error!("can't create {}: {e}", paths.root.display());
        }
        let settings = Settings::load(&paths);
        let doc = VoiceDoc::load(&paths.voices_file());
        let history = History::new(&doc);
        let mixer_specs = vec![
            ("Microphone".into(), "Your mic before effects".into(), ParamSpec::float("input", "Microphone", -30.0, 24.0, 0.0, "dB")),
            ("Voice".into(), "Your voice after effects".into(), ParamSpec::float("voice", "Voice", -60.0, 12.0, 0.0, "dB")),
            ("Sounds to mic".into(), "Soundboard and TTS in the virtual mic".into(), ParamSpec::float("sfx_mic", "Sounds", -60.0, 12.0, 0.0, "dB")),
            ("Sounds to me".into(), "Soundboard and TTS in your headphones".into(), ParamSpec::float("sfx_me", "Sounds", -60.0, 12.0, -6.0, "dB")),
            ("Listen to self".into(), "Your voice in your headphones".into(), ParamSpec::float("sidetone", "Self", -60.0, 12.0, 0.0, "dB")),
            ("Headphones".into(), "Everything you hear".into(), ParamSpec::float("monitor", "Monitor", -60.0, 12.0, 0.0, "dB")),
            ("App audio".into(), "Apps passed through (see the right)".into(), ParamSpec::float("passthrough", "Apps", -60.0, 12.0, 0.0, "dB")),
        ];
        let mut sys = sysinfo::System::new();
        let pid = sysinfo::get_current_pid().ok();
        if let Some(pid) = pid {
            sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
        }
        let (work_tx, work_rx) = std::sync::mpsc::channel();
        let app = App {
            ui: ui.as_weak(),
            paths,
            settings,
            factory: ModuleFactory::new(),
            audio: Audio::new(),
            history,
            doc,
            editing: Editing::Voice,
            ab_other: None,
            on_b: false,
            eq_selected: Vec::new(),
            modules_model: Rc::new(VecModel::default()),
            pending_label: None,
            rec_testing: false,
            test_audio: None,
            loop_testing: false,
            settings_dirty: false,
            voices_dirty: false,
            last_save: Instant::now(),
            toast_until: None,
            sys,
            pid,
            last_ram: Instant::now() - Duration::from_secs(5),
            meters: [0.0; 7],
            mixer_specs,
            rng: rand::rng(),
            board: Default::default(),
            speak: Default::default(),
            cmds: Default::default(),
            scripts: Default::default(),
            pass: Default::default(),
            tray: None,
            work_tx,
            work_rx,
        };
        let shared = Rc::new(RefCell::new(app));
        {
            let mut a = shared.borrow_mut();
            ui.global::<VoiceState>().set_modules(ModelRc::from(a.modules_model.clone()));
            ui.global::<AppState>().set_page(a.settings.page);
            a.scripts_init();
            a.start_audio(true);
            a.board_init();
            a.tts_init();
            a.commands_init();
            a.refresh_scripts();
            a.refresh_all();
        }
        wire_callbacks(ui, &shared);
        shared
    }

    /// Run `f` on a background thread; it reports back through the work channel.
    pub(crate) fn spawn(&self, f: impl FnOnce(std::sync::mpsc::Sender<crate::work::Work>) + Send + 'static) {
        let tx = self.work_tx.clone();
        std::thread::spawn(move || f(tx));
    }

    fn handle_work(&mut self) {
        use crate::work::Work;
        while let Ok(w) = self.work_rx.try_recv() {
            match w {
                Work::SoundLoaded { id, rate, data } => {
                    self.board.loading = self.board.loading.saturating_sub(1);
                    if rate == self.board.cache_rate {
                        self.board.cache.insert(id, data);
                    }
                    if self.board.loading == 0 {
                        self.refresh_board();
                    }
                }
                Work::SoundFailed { id, error } => {
                    self.board.loading = self.board.loading.saturating_sub(1);
                    let name = self.board.library.get(&id).map(|e| e.name.clone()).unwrap_or(id);
                    self.toast(&format!("Couldn't load \"{name}\": {error}"), true);
                }
                Work::Decoded { path, result } => self.on_decoded(path, result),
                Work::FolderDecoded { path, tab, result } => self.on_folder_decoded(path, tab, result),
                Work::OnlineResults { seq, results } => self.on_online_results(seq, results),
                Work::OnlineFetched { name, add, result } => self.on_online_fetched(name, add, result),
                Work::TtsVoices { engine, result } => self.on_tts_voices(engine, result),
                Work::TtsDone { seq, text, result } => self.on_tts_done(seq, text, result),
                Work::Listener(result) => self.on_listener(result),
                Work::VoskProgress(p) => self.on_vosk_progress(p),
                Work::VoskDone(result) => self.on_vosk_done(result),
                Work::InstallProgress(p, text) => self.on_install_progress(p, text),
                Work::Installed { engine, result } => self.on_installed(engine, result),
                Work::PiperCatalog(result) => self.on_piper_catalog(result),
            }
        }
    }

    pub(crate) fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("UI is gone")
    }

    // ---------- audio lifecycle ----------

    /// Create the virtual mic if wanted, then (re)start the engine and push all state into it.
    pub fn start_audio(&mut self, first: bool) {
        self.audio.stop();
        if first && cfg!(target_os = "linux") && self.settings.auto_vmic
            && let Err(e) = self.audio.vmic.create() {
                log::warn!("virtual mic: {e:#}");
                self.toast(&format!("Couldn't create the virtual mic: {e:#}"), true);
            }
        self.audio.refresh_devices(self.settings.engine.host.as_deref());
        let mut cfg = self.audio.effective_config(&self.settings.engine, self.settings.mic_output_off);
        cfg.passthrough = self.passthrough_source();
        self.audio.start(&cfg);
        self.apply_all_chains();
        self.audio.set_flags(self.settings.flags);
        self.audio.set_levels(self.settings.levels);
        if let Some(e) = &self.audio.error {
            self.toast(&format!("Audio couldn't start: {e}"), true);
        }
        self.start_mic_forwarder();
        if !first && self.audio.sample_rate() as u32 != self.board.cache_rate {
            self.board_preload();
        }
    }

    pub fn shutdown(&mut self) {
        self.save_now();
        self.passthrough_shutdown();
        let _ = self.board.library.save();
        self.audio.stop();
        if self.settings.keep_vmic {
            self.audio.vmic.keep();
        } else {
            self.audio.vmic.remove();
        }
    }

    fn apply_chain(&mut self, editing: Editing) {
        let slot = match editing {
            Editing::Voice => ChainSlot::Voice,
            Editing::Pre => ChainSlot::Pre,
            Editing::Post => ChainSlot::Post,
        };
        let errors = self.audio.set_chain(slot, self.doc.chain(editing), &self.factory);
        if let Some(e) = errors.first() {
            self.toast(e, true);
        }
    }

    fn apply_all_chains(&mut self) {
        for e in [Editing::Pre, Editing::Voice, Editing::Post] {
            self.apply_chain(e);
        }
    }

    // ---------- persistence ----------

    fn save_now(&mut self) {
        if let Err(e) = self.settings.save(&self.paths) {
            log::error!("saving settings: {e:#}");
        }
        if let Err(e) = write_json_atomic(&self.paths.voices_file(), &self.doc) {
            log::error!("saving voices: {e:#}");
        }
        self.settings_dirty = false;
        self.voices_dirty = false;
        self.last_save = Instant::now();
    }

    fn maybe_save(&mut self) {
        if (self.settings_dirty || self.voices_dirty) && self.last_save.elapsed() > Duration::from_secs(2) {
            self.save_now();
        }
    }

    pub(crate) fn toast(&mut self, msg: &str, error: bool) {
        if let Some(ui) = self.ui.upgrade() {
            let s = ui.global::<AppState>();
            s.set_toast(msg.into());
            s.set_toast_error(error);
        }
        self.toast_until = Some(Instant::now() + Duration::from_secs(if error { 8 } else { 4 }));
    }

    // ---------- refreshing the UI ----------

    pub fn refresh_all(&mut self) {
        self.refresh_passthrough();
        self.refresh_voice();
        self.refresh_flags();
        self.refresh_mixer();
        self.refresh_settings();
    }

    fn refresh_history(&self) {
        let ui = self.ui();
        let s = ui.global::<AppState>();
        s.set_can_undo(self.history.can_undo());
        s.set_can_redo(self.history.can_redo());
        let labels: Vec<SharedString> = self.history.labels().into_iter().map(Into::into).collect();
        s.set_history(ModelRc::new(VecModel::from(labels)));
        s.set_history_pos(self.history.pos() as i32);
    }

    fn refresh_voice(&mut self) {
        let ui = self.ui();
        let vs = ui.global::<VoiceState>();
        let presets: Vec<PresetItem> = self.doc.presets.iter().map(|p| PresetItem { name: p.name.clone().into(), builtin: false }).collect();
        vs.set_presets(ModelRc::new(VecModel::from(presets)));
        vs.set_current(self.doc.current as i32);
        vs.set_editing(self.editing.index());
        vs.set_chain_name(self.doc.chain(self.editing).name.clone().into());
        vs.set_ab_on_b(self.on_b);
        let mut names: Vec<SharedString> = dsp::REGISTRY.iter().map(|m| SharedString::from(m.name)).collect();
        names.extend(self.scripts.effects.iter().map(|(n, _)| SharedString::from(format!("Script: {n}"))));
        vs.set_module_names(ModelRc::new(VecModel::from(names)));
        vs.set_rec_testing(self.rec_testing);
        vs.set_loop_testing(self.loop_testing);
        vs.set_has_test(self.test_audio.is_some());
        let voices: Vec<SharedString> = self.doc.presets.iter().map(|p| p.name.clone().into()).collect();
        let app = ui.global::<AppState>();
        app.set_voices(ModelRc::new(VecModel::from(voices)));
        app.set_current_voice(self.doc.current as i32);
        self.rebuild_modules();
        self.refresh_history();
        self.refresh_voice_hotkey();
    }

    /// Rebuild every chain (e.g. after a script changed).
    pub(crate) fn reload_chains(&mut self) {
        self.apply_all_chains();
        self.refresh_voice();
    }

    /// Add a module to the chain being edited.
    pub(crate) fn add_module_spec(&mut self, spec: ModuleSpec, label: &str) {
        let editing = self.editing;
        self.doc.chain_mut(editing).modules.push(spec);
        self.structural(label);
    }

    pub(crate) fn refresh_settings_pub(&mut self) {
        self.refresh_settings();
    }

    pub(crate) fn refresh_flags_pub(&self) {
        self.refresh_flags();
    }

    fn module_latency_ms(&self, spec: &ModuleSpec) -> f32 {
        if !spec.enabled {
            return 0.0;
        }
        let sr = self.audio.sample_rate();
        match self.factory.create(spec) {
            Ok(mut m) => {
                m.prepare(sr, 512);
                let specs = self.factory.params(spec);
                for (i, v) in spec.values(&specs).into_iter().enumerate() {
                    m.set_param(i, v);
                }
                m.latency() as f32 / sr * 1000.0
            }
            Err(_) => 0.0,
        }
    }

    fn eq_size(&self) -> (f32, f32) {
        let ui = self.ui();
        let vs = ui.global::<VoiceState>();
        (vs.get_eq_width().max(1.0), vs.get_eq_height().max(1.0))
    }

    fn rebuild_modules(&mut self) {
        let chain = self.doc.chain(self.editing).clone();
        self.eq_selected.resize(chain.modules.len(), -1);
        let items: Vec<ModuleItem> = chain
            .modules
            .iter()
            .enumerate()
            .map(|(i, m)| voice::module_item(m, &self.factory, self.module_latency_ms(m), self.eq_selected[i], self.eq_size()))
            .collect();
        self.modules_model.set_vec(items);
    }

    fn refresh_module(&mut self, i: usize) {
        let Some(m) = self.doc.chain(self.editing).modules.get(i).cloned() else { return };
        let sel = self.eq_selected.get(i).copied().unwrap_or(-1);
        let mut item = voice::module_item(&m, &self.factory, self.module_latency_ms(&m), sel, self.eq_size());
        if i < self.modules_model.row_count() {
            // Update the lists inside the card in place: replacing them would rebuild the
            // controls and end a drag that's in progress.
            if let Some(old) = self.modules_model.row_data(i) {
                use crate::util::merge_model;
                item.params = merge_model(&old.params, item.params);
                item.eq_bands = merge_model(&old.eq_bands, item.eq_bands);
                item.eq_band_params = merge_model(&old.eq_band_params, item.eq_band_params);
                item.eq_footer = merge_model(&old.eq_footer, item.eq_footer);
            }
            self.modules_model.set_row_data(i, item);
        }
    }

    fn refresh_flags(&self) {
        let ui = self.ui();
        let s = ui.global::<AppState>();
        let f = &self.settings.flags;
        s.set_voice_fx(f.voice_fx);
        s.set_hear_myself(f.hear_myself);
        s.set_mic_live(f.mic_live);
        s.set_private_mode(f.private);
        s.set_feedback_guard(f.feedback_guard);
        s.set_monitor_source(match f.monitor_source {
            MonitorSource::Processed => 0,
            MonitorSource::Raw => 1,
            MonitorSource::Split => 2,
        });
        let l = &self.settings.levels;
        s.set_sidetone(voice::param_item(&self.mixer_specs[4].2, l.sidetone_db));
        let delay = ParamSpec::float("delay", "Delay", 0.0, 500.0, 0.0, "ms");
        s.set_monitor_delay(voice::param_item(&delay, l.monitor_delay_ms));
        s.set_monitor_is_speaker(self.audio.info().is_some_and(|i| i.monitor_is_speaker));
    }

    fn level_values(&self) -> [f32; 7] {
        let l = &self.settings.levels;
        [l.input_db, l.voice_db, l.sfx_to_mic_db, l.sfx_to_me_db, l.sidetone_db, l.monitor_db, l.passthrough_db]
    }

    fn refresh_mixer(&self) {
        let ui = self.ui();
        let values = self.level_values();
        let channels: Vec<MixerChannel> = self
            .mixer_specs
            .iter()
            .zip(values)
            .enumerate()
            .map(|(i, ((name, hint, spec), v))| MixerChannel {
                name: name.into(),
                hint: hint.into(),
                param: voice::param_item(spec, v),
                level: self.meters[i],
            })
            .collect();
        ui.global::<MixerState>().set_channels(ModelRc::new(VecModel::from(channels)));
    }

    fn refresh_settings(&mut self) {
        let ui = self.ui();
        let s = ui.global::<SettingsState>();
        let hosts = yappatone_core::engine::devices::hosts();
        let current_host = self.audio.devices.host.clone();
        s.set_host(hosts.iter().position(|h| *h == current_host).unwrap_or(0) as i32);
        s.set_hosts(str_model(&hosts));

        let devs = &self.audio.devices;
        let inputs: Vec<&yappatone_core::engine::devices::DeviceEntry> = devs.inputs.iter().filter(|d| !vmic::is_own_device(&d.id)).collect();
        let mut input_names = vec!["System default".to_string()];
        input_names.extend(inputs.iter().map(|d| d.name.clone()));
        let input_idx = match self.settings.engine.input.as_deref() {
            None | Some("") => 0,
            Some(id) => inputs.iter().position(|d| d.id == id).map(|i| i + 1).unwrap_or(0),
        };
        s.set_inputs(str_model(&input_names));
        s.set_input(input_idx as i32);

        let auto = self.audio.auto_mic_output().and_then(|id| devs.outputs.iter().find(|d| d.id == id).map(|d| d.name.clone()));
        let mut mic_names = vec!["Off".to_string(), format!("Automatic ({})", auto.as_deref().unwrap_or("none found"))];
        mic_names.extend(devs.outputs.iter().map(|d| d.name.clone()));
        let mic_idx = if self.settings.mic_output_off {
            0
        } else {
            match self.settings.engine.mic_output.as_deref() {
                None | Some("") => 1,
                Some(id) => devs.outputs.iter().position(|d| d.id == id).map(|i| i + 2).unwrap_or(1),
            }
        };
        s.set_mic_outputs(str_model(&mic_names));
        s.set_mic_output(mic_idx as i32);

        let monitors: Vec<_> = devs.outputs.iter().filter(|d| !vmic::is_own_device(&d.id)).collect();
        let mut mon_names = vec!["System default".to_string()];
        mon_names.extend(monitors.iter().map(|d| d.name.clone()));
        let mon_idx = match self.settings.engine.monitor.as_deref() {
            None | Some("") => 0,
            Some(id) => monitors.iter().position(|d| d.id == id).map(|i| i + 1).unwrap_or(0),
        };
        s.set_outputs(str_model(&mon_names));
        s.set_monitor(mon_idx as i32);
        s.set_buffer(BUFFER_SIZES.iter().position(|&b| b == self.settings.engine.buffer_frames).unwrap_or(0) as i32);

        match (self.audio.info(), &self.audio.error) {
            (Some(info), _) => {
                let mut text = format!(
                    "Running on {} at {} Hz. Mic: {}. Virtual mic: {}. Headphones: {}.",
                    info.host,
                    info.sample_rate,
                    info.input.as_deref().unwrap_or("none"),
                    info.mic_output.as_deref().unwrap_or("off"),
                    info.monitor.as_deref().unwrap_or("none"),
                );
                for w in &info.warnings {
                    text.push(' ');
                    text.push_str(w);
                }
                s.set_engine_status(text.into());
                s.set_engine_ok(info.warnings.is_empty());
            }
            (None, Some(e)) => {
                s.set_engine_status(format!("Not running: {e}").into());
                s.set_engine_ok(false);
            }
            (None, None) => {
                s.set_engine_status("Not running".into());
                s.set_engine_ok(false);
            }
        }

        let state = self.audio.vmic.state();
        s.set_vmic_supported(cfg!(target_os = "linux"));
        let (text, ready) = match &state {
            VmicState::Ready { ours: true } => (format!("Ready: \"{}\" is available to other apps.", vmic::SOURCE_DESCRIPTION), true),
            VmicState::Ready { ours: false } => (format!("Ready: \"{}\" exists (created earlier).", vmic::SOURCE_DESCRIPTION), true),
            VmicState::Missing => ("Not created.".to_string(), false),
            VmicState::NeedsCable { url } => {
                s.set_vmic_help_url((*url).into());
                match &self.audio.info().and_then(|i| i.mic_output.clone()) {
                    Some(name) => (format!("Sending to \"{name}\"."), true),
                    None => ("No virtual cable found.".to_string(), false),
                }
            }
            VmicState::Error(e) => (e.clone(), false),
        };
        s.set_vmic_status(text.into());
        s.set_vmic_ready(ready);
        s.set_keep_vmic(self.settings.keep_vmic);

        let tts = &self.settings.tts;
        let engines = yappatone_tts::engines(tts);
        let status_of = |id: &str| -> (String, bool) {
            match engines.iter().find(|e| e.id() == id).map(|e| e.check()) {
                Some(Ok(())) => ("Found.".into(), true),
                Some(Err(hint)) => (hint.to_string(), false),
                None => (String::new(), false),
            }
        };
        let p = |o: &Option<std::path::PathBuf>| o.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let (sapi_status, sapi_ok) = status_of("sapi4");
        let (espeak_status, espeak_ok) = status_of("espeak");
        let (piper_status, piper_ok) = status_of("piper");
        let paths = vec![
            PathSetting {
                label: "OpenSAPI4 program".into(),
                hint: "opensapi4 (for Microsoft Sam & co.)".into(),
                value: p(&tts.opensapi4_path).into(),
                kind: "file".into(),
                status: sapi_status.into(),
                ok: sapi_ok,
                download: true,
            },
            PathSetting {
                label: "OpenSAPI4 voices".into(),
                hint: "Optional: the voices folder, if not next to the program".into(),
                value: p(&tts.opensapi4_voices).into(),
                kind: "dir".into(),
                status: "".into(),
                ok: true,
                download: false,
            },
            PathSetting {
                label: "eSpeak NG program".into(),
                hint: "espeak-ng (found automatically if installed)".into(),
                value: p(&tts.espeak_path).into(),
                kind: "file".into(),
                status: espeak_status.into(),
                ok: espeak_ok,
                download: true,
            },
            PathSetting {
                label: "Piper program".into(),
                hint: "piper (neural voices)".into(),
                value: p(&tts.piper_path).into(),
                kind: "file".into(),
                status: piper_status.into(),
                ok: piper_ok,
                download: true,
            },
            PathSetting {
                label: "Piper voices".into(),
                hint: "Folder with .onnx voices".into(),
                value: p(&tts.piper_voices_dir).into(),
                kind: "dir".into(),
                status: "".into(),
                ok: true,
                download: false,
            },
        ];
        s.set_paths(ModelRc::new(VecModel::from(paths)));
        s.set_data_dir(self.paths.root.display().to_string().into());
        s.set_version(env!("CARGO_PKG_VERSION").into());
        s.set_autostart(crate::autostart::is_enabled());
        s.set_has_tray(self.tray.is_some());
        s.set_close_to_tray(self.settings.close_to_tray);
    }

    // ---------- periodic work ----------

    /// Create the tray icon (once the event loop runs). Returns whether there is one.
    pub fn start_tray(&mut self) -> bool {
        if std::env::var_os("YAPPATONE_SNAPSHOT").is_some() {
            return false;
        }
        match crate::tray::Tray::new() {
            Ok(t) => self.tray = Some(t),
            Err(e) => log::info!("no tray icon: {e:#}"),
        }
        self.refresh_settings();
        self.tray.is_some()
    }

    /// The window's close button: hide to the tray, or quit.
    pub fn close_requested(&mut self) -> bool {
        let to_tray = self.tray.is_some() && self.settings.close_to_tray;
        if !to_tray {
            let _ = slint::quit_event_loop();
        }
        to_tray
    }

    pub(crate) fn show_window(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let _ = ui.show();
            ui.window().set_minimized(false);
        }
    }

    fn tray_tick(&mut self) {
        let Some(tray) = &self.tray else { return };
        let f = self.settings.flags;
        tray.sync(f.mic_live, f.voice_fx, f.hear_myself);
        for action in tray.actions() {
            use crate::tray::TrayAction::*;
            match action {
                Show => self.show_window(),
                ToggleMic => self.settings.flags.mic_live = !self.settings.flags.mic_live,
                ToggleFx => self.settings.flags.voice_fx = !self.settings.flags.voice_fx,
                ToggleHear => self.settings.flags.hear_myself = !self.settings.flags.hear_myself,
                StopSounds => self.audio.send(EngineCmd::StopAll),
                Quit => {
                    let _ = slint::quit_event_loop();
                }
            }
            if matches!(action, ToggleMic | ToggleFx | ToggleHear) {
                self.audio.set_flags(self.settings.flags);
                self.settings_dirty = true;
                self.refresh_flags();
            }
        }
    }

    pub fn tick(&mut self) {
        self.handle_work();
        self.tray_tick();
        self.board_tick();
        self.tts_tick();
        self.commands_tick();
        self.scripts_tick();
        self.passthrough_tick();
        for r in self.audio.poll() {
            match r {
                Returned::RecTest(buf) => {
                    self.rec_testing = false;
                    if buf.is_empty() {
                        self.toast("Nothing was recorded. Is your mic working?", true);
                    } else {
                        let secs = buf.len() as f32 / self.audio.sample_rate();
                        self.test_audio = Some(Arc::new(buf));
                        self.toast(&format!("Recorded {secs:.1} s. Press Loop Test to hear it through your voice."), false);
                    }
                    self.refresh_test_ui();
                }
                Returned::LoopTestEnded => {
                    self.loop_testing = false;
                    self.refresh_test_ui();
                }
                Returned::FeedbackDetected => {
                    self.settings.flags.hear_myself = false;
                    self.settings_dirty = true;
                    self.refresh_flags();
                    self.toast("Feedback detected: Hear Myself was turned off. Use headphones.", true);
                }
                _ => {}
            }
        }

        let ui = self.ui();
        let stats = self.audio.stats().clone();
        let sr = self.audio.sample_rate();
        let running = self.audio.engine().is_some();
        let s = ui.global::<AppState>();
        s.set_live(running);
        let buf = stats.buffer_frames.load(Relaxed) as f32;
        let chain = stats.chain_latency.load(Relaxed) as f32;
        let fill = stats.input_fill.load(Relaxed) as f32;
        s.set_status_buf(format!("buf {:.0} ms", buf / sr * 1000.0).into());
        // Input buffer + what waits in the ring + effects + output buffer.
        s.set_status_lat(format!("lat ~{:.0} ms", (buf * 2.0 + fill + chain) / sr * 1000.0).into());
        s.set_status_dsp(format!("dsp {:.1}%", stats.dsp_load.load() * 100.0).into());
        s.set_status_sfx(format!("sfx {}", stats.active_count.load(Relaxed)).into());
        s.set_sounds_playing(stats.active_count.load(Relaxed) > 0);

        let m = &stats.meters;
        let peaks = [m.input.take(), m.voice.take(), m.sfx.take(), m.sfx.load(), m.voice.load(), m.monitor.take(), m.passthrough.take()];
        for (slot, p) in self.meters.iter_mut().zip(peaks) {
            *slot = (*slot * 0.8).max(crate::util::meter_pos(p));
        }
        let _ = m.mic_out.take();
        s.set_mic_level(self.meters[0]);

        if self.last_ram.elapsed() > Duration::from_secs(1) {
            self.last_ram = Instant::now();
            if let Some(pid) = self.pid {
                self.sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
                if let Some(p) = self.sys.process(pid) {
                    s.set_status_ram(format!("ram {:.1} MB", p.memory() as f64 / 1_048_576.0).into());
                }
            }
        }

        let page = s.get_page();
        if page != self.settings.page {
            self.settings.page = page;
            self.settings_dirty = true;
        }
        s.set_scope(crate::util::mirrored_wave_path(&stats.scope(), s.get_scope_width(), s.get_scope_height()).into());
        if page == 0 {
            let vs = ui.global::<VoiceState>();
            if self.rec_testing || self.loop_testing {
                let pos = stats.test_pos.load(Relaxed) as f32 / sr;
                vs.set_test_status(if self.rec_testing { format!("Recording… {pos:.1} s (max {REC_TEST_SECONDS} s)") } else { format!("Loop test {pos:.1} s") }.into());
            } else {
                vs.set_test_status("".into());
            }
        }
        if page == 3 {
            let channels = ui.global::<MixerState>().get_channels();
            for (i, level) in self.meters.iter().enumerate().take(channels.row_count()) {
                if let Some(mut c) = channels.row_data(i) {
                    c.level = *level;
                    channels.set_row_data(i, c);
                }
            }
        }
        if self.toast_until.is_some_and(|t| Instant::now() > t) {
            self.toast_until = None;
            s.set_toast("".into());
        }
        self.maybe_save();
    }

    fn refresh_test_ui(&self) {
        let ui = self.ui();
        let vs = ui.global::<VoiceState>();
        vs.set_rec_testing(self.rec_testing);
        vs.set_loop_testing(self.loop_testing);
        vs.set_has_test(self.test_audio.is_some());
    }

    // ---------- voice actions ----------

    fn commit(&mut self, label: &str) {
        self.history.commit(label, &self.doc);
        self.voices_dirty = true;
        self.refresh_history();
    }

    fn editing_slot(&self) -> ChainSlot {
        match self.editing {
            Editing::Voice => ChainSlot::Voice,
            Editing::Pre => ChainSlot::Pre,
            Editing::Post => ChainSlot::Post,
        }
    }

    pub(crate) fn select_preset(&mut self, i: usize) {
        if i >= self.doc.presets.len() {
            return;
        }
        self.ab_other = None;
        self.on_b = false;
        let changed = self.doc.current != i;
        self.doc.current = i;
        self.editing = Editing::Voice;
        self.eq_selected.clear();
        if changed {
            self.apply_chain(Editing::Voice);
            let name = self.doc.presets[i].name.clone();
            self.commit(&format!("Voice: {name}"));
        }
        self.refresh_voice();
    }

    fn edit_chain(&mut self, e: Editing) {
        self.editing = e;
        self.eq_selected.clear();
        self.refresh_voice();
    }

    fn set_param(&mut self, m: usize, p: usize, norm: f32) {
        let editing = self.editing;
        let Some(spec) = self.doc.chain_mut(editing).modules.get_mut(m) else { return };
        let specs = self.factory.params(spec);
        let Some(ps) = specs.get(p) else { return };
        let value = ps.from_normalized(norm);
        spec.params.insert(ps.id.clone(), value);
        let label = format!("{}: {}", self.factory.name(spec), ps.name);
        let slot = self.editing_slot();
        self.audio.send(EngineCmd::SetParam { slot, module: m, param: p, value });
        self.pending_label.get_or_insert(label);
        self.refresh_module(m);
    }

    /// Set parameters of a module by id (used by the EQ), sending each to the engine.
    fn set_module_values(&mut self, m: usize, values: &[(usize, f32)]) {
        let editing = self.editing;
        let slot = self.editing_slot();
        let Some(spec) = self.doc.chain_mut(editing).modules.get_mut(m) else { return };
        let specs = self.factory.params(spec);
        for &(p, v) in values {
            if let Some(ps) = specs.get(p) {
                let v = ps.sanitize(v);
                spec.params.insert(ps.id.clone(), v);
                self.audio.send(EngineCmd::SetParam { slot, module: m, param: p, value: v });
            }
        }
        self.refresh_module(m);
    }

    fn module_values(&self, m: usize) -> Option<Vec<f32>> {
        let spec = self.doc.chain(self.editing).modules.get(m)?;
        Some(spec.values(&self.factory.params(spec)))
    }

    fn end_edit(&mut self) {
        if let Some(label) = self.pending_label.take() {
            self.commit(&label);
        }
    }

    pub(crate) fn structural(&mut self, label: &str) {
        self.apply_chain(self.editing);
        self.rebuild_modules();
        self.commit(label);
    }

    fn restore(&mut self, doc: VoiceDoc) {
        let preset_changed = doc.current != self.doc.current;
        self.doc = doc;
        if preset_changed {
            self.ab_other = None;
            self.on_b = false;
        }
        self.doc.current = self.doc.current.min(self.doc.presets.len().saturating_sub(1));
        self.eq_selected.clear();
        self.apply_all_chains();
        self.voices_dirty = true;
        self.refresh_voice();
    }
}

fn str_model(v: &[String]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.iter().map(SharedString::from).collect::<Vec<_>>()))
}

/// Shorthand for registering a callback that borrows the app mutably.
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

fn wire_callbacks(ui: &AppWindow, app: &Shared) {
    wire_top_bar(ui, app);
    wire_voice(ui, app);
    wire_mixer(ui, app);
    wire_settings(ui, app);
    crate::soundboard::wire(ui, app);
    crate::tts_ui::wire(ui, app);
    crate::commands_ui::wire(ui, app);
    crate::scripts_ui::wire(ui, app);
    crate::passthrough_ui::wire(ui, app);
}

fn wire_top_bar(ui: &AppWindow, app: &Shared) {
    let s = ui.global::<AppState>();
    fn flags_changed(a: &mut App) {
        a.audio.set_flags(a.settings.flags);
        a.settings_dirty = true;
        a.refresh_flags();
    }
    on!(s, on_toggle_voice_fx, app, |a| {
        a.settings.flags.voice_fx = !a.settings.flags.voice_fx;
        flags_changed(&mut a);
    });
    on!(s, on_toggle_hear_myself, app, |a| {
        a.settings.flags.hear_myself = !a.settings.flags.hear_myself;
        flags_changed(&mut a);
    });
    on!(s, on_toggle_mic_live, app, |a| {
        a.settings.flags.mic_live = !a.settings.flags.mic_live;
        flags_changed(&mut a);
    });
    on!(s, on_set_private, app, |a, on| {
        a.settings.flags.private = on;
        if on {
            a.settings.flags.hear_myself = true;
        }
        flags_changed(&mut a);
    });
    on!(s, on_set_feedback_guard, app, |a, on| {
        a.settings.flags.feedback_guard = on;
        flags_changed(&mut a);
    });
    on!(s, on_set_monitor_source, app, |a, i| {
        a.settings.flags.monitor_source = match i {
            1 => MonitorSource::Raw,
            2 => MonitorSource::Split,
            _ => MonitorSource::Processed,
        };
        a.settings.flags.hear_myself = true;
        flags_changed(&mut a);
    });
    on!(s, on_set_sidetone, app, |a, norm| {
        a.settings.levels.sidetone_db = a.mixer_specs[4].2.from_normalized(norm);
        a.audio.set_levels(a.settings.levels);
        a.settings_dirty = true;
        a.refresh_flags();
        a.refresh_mixer();
    });
    on!(s, on_set_monitor_delay, app, |a, norm| {
        let spec = ParamSpec::float("delay", "Delay", 0.0, 500.0, 0.0, "ms");
        a.settings.levels.monitor_delay_ms = spec.from_normalized(norm);
        a.audio.set_levels(a.settings.levels);
        a.settings_dirty = true;
        a.refresh_flags();
    });
    on!(s, on_begin_edit, app, |_a| {});
    on!(s, on_select_voice, app, |a, i| a.select_preset(i as usize));
    on!(s, on_prev_voice, app, |a| {
        let n = a.doc.presets.len();
        let i = (a.doc.current + n - 1) % n;
        a.select_preset(i);
    });
    on!(s, on_next_voice, app, |a| {
        let i = (a.doc.current + 1) % a.doc.presets.len();
        a.select_preset(i);
    });
    on!(s, on_undo, app, |a| {
        if let Some(doc) = a.history.undo() {
            a.restore(doc);
        }
    });
    on!(s, on_redo, app, |a| {
        if let Some(doc) = a.history.redo() {
            a.restore(doc);
        }
    });
    on!(s, on_jump_history, app, |a, i| {
        if let Some(doc) = a.history.jump(i as usize) {
            a.restore(doc);
        }
    });
    on!(s, on_stop_sounds, app, |a| a.audio.send(EngineCmd::StopAll));
    on!(s, on_save_clip, app, |a| a.save_clip());
}

fn wire_voice(ui: &AppWindow, app: &Shared) {
    let vs = ui.global::<VoiceState>();
    on!(vs, on_select_preset, app, |a, i| a.select_preset(i as usize));
    on!(vs, on_edit_pre, app, |a| a.edit_chain(Editing::Pre));
    on!(vs, on_edit_post, app, |a| a.edit_chain(Editing::Post));
    on!(vs, on_new_preset, app, |a| {
        let name = a.doc.unique_name("New voice");
        a.doc.presets.push(ChainSpec::new(&name));
        let i = a.doc.presets.len() - 1;
        a.commit("New voice");
        a.select_preset(i);
    });
    on!(vs, on_duplicate_preset, app, |a| {
        let mut copy = a.doc.presets[a.doc.current].clone();
        copy.name = a.doc.unique_name(&format!("{} copy", copy.name));
        let i = a.doc.current + 1;
        a.doc.presets.insert(i, copy);
        a.commit("Duplicate voice");
        a.select_preset(i);
    });
    on!(vs, on_random_preset, app, |a| {
        let name = a.doc.unique_name("Random voice");
        let App { factory, rng, .. } = &mut *a;
        let v = voice::random_voice(name, factory, rng);
        a.doc.presets.push(v);
        let i = a.doc.presets.len() - 1;
        a.commit("Random voice");
        a.select_preset(i);
    });
    on!(vs, on_delete_preset, app, |a| {
        if a.doc.presets.len() <= 1 {
            a.toast("You need at least one voice.", true);
            return;
        }
        let i = a.doc.current;
        let name = a.doc.presets.remove(i).name;
        a.doc.current = i.min(a.doc.presets.len() - 1);
        a.ab_other = None;
        a.on_b = false;
        a.editing = Editing::Voice;
        a.apply_chain(Editing::Voice);
        a.commit(&format!("Delete {name}"));
        a.refresh_voice();
    });
    on!(vs, on_import_preset, app, |a| {
        let Some(path) = rfd::FileDialog::new().add_filter("Yappatone voice", &["json"]).pick_file() else { return };
        let result = std::fs::read_to_string(&path).map_err(anyhow::Error::from).and_then(|s| {
            serde_json::from_str::<Vec<ChainSpec>>(&s).or_else(|_| serde_json::from_str::<ChainSpec>(&s).map(|c| vec![c])).map_err(Into::into)
        });
        match result {
            Ok(chains) if !chains.is_empty() => {
                let n = chains.len();
                for mut c in chains {
                    c.name = a.doc.unique_name(&c.name);
                    a.doc.presets.push(c);
                }
                let i = a.doc.presets.len() - 1;
                a.commit("Import voices");
                a.select_preset(i);
                a.toast(&format!("Imported {n} voice(s)."), false);
            }
            Ok(_) => a.toast("That file has no voices in it.", true),
            Err(e) => a.toast(&format!("Couldn't import: {e}"), true),
        }
    });
    on!(vs, on_export_preset, app, |a| {
        let chain = a.doc.chain(a.editing).clone();
        let Some(path) = rfd::FileDialog::new().add_filter("Yappatone voice", &["json"]).set_file_name(format!("{}.json", chain.name)).save_file() else {
            return;
        };
        match write_json_atomic(&path, &chain) {
            Ok(()) => a.toast(&format!("Exported to {}", path.display()), false),
            Err(e) => a.toast(&format!("Couldn't export: {e}"), true),
        }
    });
    on!(vs, on_rename, app, |a, name| {
        let name = name.trim().to_string();
        if a.editing != Editing::Voice || name.is_empty() {
            return;
        }
        let i = a.doc.current;
        a.doc.presets[i].name = name;
        a.commit("Rename voice");
        a.refresh_voice();
    });
    on!(vs, on_set_param, app, |a, m, p, v| a.set_param(m as usize, p as usize, v));
    on!(vs, on_begin_edit, app, |_a| {});
    on!(vs, on_end_edit, app, |a| a.end_edit());
    on!(vs, on_toggle_module, app, |a, m, on| {
        let slot = a.editing_slot();
        let editing = a.editing;
        if let Some(spec) = a.doc.chain_mut(editing).modules.get_mut(m as usize) {
            spec.enabled = on;
            a.audio.send(EngineCmd::SetEnabled { slot, module: m as usize, enabled: on });
            a.refresh_module(m as usize);
            a.commit(if on { "Enable module" } else { "Bypass module" });
        }
    });
    on!(vs, on_move_module, app, |a, from, to| {
        let editing = a.editing;
        let modules = &mut a.doc.chain_mut(editing).modules;
        let (from, to) = (from as usize, to as usize);
        if from < modules.len() && to < modules.len() {
            modules.swap(from, to);
            if a.eq_selected.len() > from.max(to) {
                a.eq_selected.swap(from, to);
            }
            a.structural("Move module");
        }
    });
    on!(vs, on_remove_module, app, |a, m| {
        let editing = a.editing;
        let modules = &mut a.doc.chain_mut(editing).modules;
        if (m as usize) < modules.len() {
            modules.remove(m as usize);
            if (m as usize) < a.eq_selected.len() {
                a.eq_selected.remove(m as usize);
            }
            a.structural("Remove module");
        }
    });
    on!(vs, on_add_module, app, |a, i| {
        let i = i as usize;
        if let Some(info) = dsp::REGISTRY.get(i) {
            a.add_module_spec(ModuleSpec::new(info.id), &format!("Add {}", info.name));
        } else if let Some((name, _)) = a.scripts.effects.get(i - dsp::REGISTRY.len()).cloned() {
            let spec = a.scripts.library.module_spec(&name);
            a.add_module_spec(spec, &format!("Add script {name}"));
        }
    });
    on!(vs, on_randomize, app, |a| {
        let editing = a.editing;
        let App { doc, factory, rng, .. } = &mut *a;
        for m in &mut doc.chain_mut(editing).modules {
            voice::randomize_module(m, factory, rng);
        }
        a.structural("Randomize");
    });
    on!(vs, on_kill, app, |a| {
        a.settings.flags.mic_live = false;
        a.audio.send(EngineCmd::StopAll);
        a.audio.send(EngineCmd::ResetDsp);
        a.audio.set_flags(a.settings.flags);
        a.settings_dirty = true;
        a.refresh_flags();
        a.toast("Signal killed: mic muted and sounds stopped. Press Mic Live to go back on.", false);
    });
    on!(vs, on_ab_toggle, app, |a| {
        if a.editing != Editing::Voice {
            a.toast("A/B compares versions of a voice: select a voice first.", false);
            return;
        }
        let i = a.doc.current;
        let other = a.ab_other.take().unwrap_or_else(|| a.doc.presets[i].clone());
        let mine = std::mem::replace(&mut a.doc.presets[i], other);
        a.ab_other = Some(mine);
        a.on_b = !a.on_b;
        a.apply_chain(Editing::Voice);
        a.voices_dirty = true;
        a.refresh_voice();
        if a.on_b {
            a.toast("Editing B (a copy of A). Toggle to compare; the version showing when you switch voices is kept.", false);
        }
    });
    on!(vs, on_rec_test, app, |a| {
        if a.audio.engine().is_none() {
            a.toast("Audio isn't running.", true);
            return;
        }
        if a.rec_testing {
            a.audio.send(EngineCmd::StopRecTest);
        } else {
            if a.loop_testing {
                a.audio.send(EngineCmd::StopLoopTest);
                a.loop_testing = false;
            }
            let cap = a.audio.sample_rate() as usize * REC_TEST_SECONDS;
            a.audio.send(EngineCmd::StartRecTest(Vec::with_capacity(cap)));
            a.rec_testing = true;
        }
        a.refresh_test_ui();
    });
    on!(vs, on_loop_test, app, |a| {
        if a.loop_testing {
            a.audio.send(EngineCmd::StopLoopTest);
            a.loop_testing = false;
        } else if let Some(audio) = a.test_audio.clone() {
            a.audio.send(EngineCmd::StartLoopTest { audio, looping: true });
            a.loop_testing = true;
        }
        a.refresh_test_ui();
    });
    on!(vs, on_set_hotkey, app, |a| a.begin_hotkey_capture(crate::commands_ui::HotkeyTarget::Voice));

    // ---- EQ ----
    {
        // Redraw the EQ curves for the new size. This can fire during a layout pass that
        // happens while the app is busy, so defer it to the event loop.
        let app = app.clone();
        vs.on_eq_resized(move || {
            let app = app.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Ok(mut a) = app.try_borrow_mut() {
                    for i in 0..a.doc.chain(a.editing).modules.len() {
                        if a.doc.chain(a.editing).modules[i].kind == "eq" {
                            a.refresh_module(i);
                        }
                    }
                }
            });
        });
    }
    on!(vs, on_eq_select, app, |a, m, b| {
        let m = m as usize;
        if a.eq_selected.len() <= m {
            a.eq_selected.resize(m + 1, -1);
        }
        a.eq_selected[m] = b;
        a.refresh_module(m);
    });
    on!(vs, on_eq_move, app, |a, m, b, x, y| {
        let (m, b) = (m as usize, b as usize);
        let Some(values) = a.module_values(m) else { return };
        let range = voice::eq_range(&values);
        let kind = yappatone_core::dsp::biquad::FilterType::from_index(values[eq::band_param(b, 1)] as usize);
        let mut changes = vec![(eq::band_param(b, 2), voice::eq_freq(x))];
        if kind.uses_gain() {
            changes.push((eq::band_param(b, 3), voice::eq_db(y, range)));
        }
        a.set_module_values(m, &changes);
        a.pending_label.get_or_insert_with(|| "Move EQ band".into());
    });
    on!(vs, on_eq_add, app, |a, m, x, y| {
        let m = m as usize;
        let Some(values) = a.module_values(m) else { return };
        let Some(b) = (0..eq::BANDS).find(|&b| values[eq::band_param(b, 0)] < 0.5) else {
            a.toast("All 8 bands are in use.", false);
            return;
        };
        let range = voice::eq_range(&values);
        a.set_module_values(
            m,
            &[
                (eq::band_param(b, 0), 1.0),
                (eq::band_param(b, 1), 0.0),
                (eq::band_param(b, 2), voice::eq_freq(x)),
                (eq::band_param(b, 3), voice::eq_db(y, range)),
                (eq::band_param(b, 4), 1.0),
            ],
        );
        if a.eq_selected.len() <= m {
            a.eq_selected.resize(m + 1, -1);
        }
        a.eq_selected[m] = b as i32;
        a.refresh_module(m);
        a.commit("Add EQ band");
    });
    on!(vs, on_eq_remove, app, |a, m, b| {
        a.set_module_values(m as usize, &[(eq::band_param(b as usize, 0), 0.0)]);
        if let Some(sel) = a.eq_selected.get_mut(m as usize) {
            *sel = -1;
        }
        a.refresh_module(m as usize);
        a.commit("Remove EQ band");
    });
    on!(vs, on_eq_q, app, |a, m, b, dir| {
        let (m, b) = (m as usize, b as usize);
        let Some(values) = a.module_values(m) else { return };
        let q = values[eq::band_param(b, 4)] * if dir > 0.0 { 1.12 } else { 1.0 / 1.12 };
        a.set_module_values(m, &[(eq::band_param(b, 4), q)]);
        a.commit("EQ band width");
    });
    on!(vs, on_eq_band_param, app, |a, m, field, norm| {
        let m = m as usize;
        let Some(sel) = a.eq_selected.get(m).copied().filter(|s| *s >= 0) else { return };
        let p = eq::band_param(sel as usize, 1 + field as usize);
        a.set_param(m, p, norm);
    });
}

fn wire_mixer(ui: &AppWindow, app: &Shared) {
    let ms = ui.global::<MixerState>();
    on!(ms, on_set_level, app, |a, i, norm| {
        let Some(spec) = a.mixer_specs.get(i as usize).map(|m| m.2.clone()) else { return };
        let v = spec.from_normalized(norm);
        let l = &mut a.settings.levels;
        match i {
            0 => l.input_db = v,
            1 => l.voice_db = v,
            2 => l.sfx_to_mic_db = v,
            3 => l.sfx_to_me_db = v,
            4 => l.sidetone_db = v,
            5 => l.monitor_db = v,
            _ => l.passthrough_db = v,
        }
        a.audio.set_levels(a.settings.levels);
        a.settings_dirty = true;
        let ui = a.ui();
        let channels = ui.global::<MixerState>().get_channels();
        if let Some(mut c) = channels.row_data(i as usize) {
            c.param = voice::param_item(&spec, v);
            channels.set_row_data(i as usize, c);
        }
        a.refresh_flags();
    });
    on!(ms, on_begin_edit, app, |_a| {});
}

fn wire_settings(ui: &AppWindow, app: &Shared) {
    let s = ui.global::<SettingsState>();
    fn restart(a: &mut App) {
        a.settings_dirty = true;
        a.start_audio(false);
        a.refresh_settings();
        a.refresh_flags();
    }
    on!(s, on_select_host, app, |a, i| {
        let hosts = yappatone_core::engine::devices::hosts();
        a.settings.engine.host = hosts.get(i as usize).cloned();
        // Device ids are per audio system.
        a.settings.engine.input = None;
        a.settings.engine.monitor = None;
        a.settings.engine.mic_output = None;
        restart(&mut a);
    });
    on!(s, on_select_input, app, |a, i| {
        let inputs: Vec<String> = a.audio.devices.inputs.iter().filter(|d| !vmic::is_own_device(&d.id)).map(|d| d.id.clone()).collect();
        a.settings.engine.input = if i == 0 { None } else { inputs.get(i as usize - 1).cloned() };
        restart(&mut a);
    });
    on!(s, on_select_mic_output, app, |a, i| {
        a.settings.mic_output_off = i == 0;
        a.settings.engine.mic_output = if i <= 1 { None } else { a.audio.devices.outputs.get(i as usize - 2).map(|d| d.id.clone()) };
        restart(&mut a);
    });
    on!(s, on_select_monitor, app, |a, i| {
        let outs: Vec<String> = a.audio.devices.outputs.iter().filter(|d| !vmic::is_own_device(&d.id)).map(|d| d.id.clone()).collect();
        a.settings.engine.monitor = if i == 0 { None } else { outs.get(i as usize - 1).cloned() };
        restart(&mut a);
    });
    on!(s, on_select_buffer, app, |a, i| {
        a.settings.engine.buffer_frames = BUFFER_SIZES.get(i as usize).copied().unwrap_or(0);
        restart(&mut a);
    });
    on!(s, on_restart_engine, app, |a| restart(&mut a));
    on!(s, on_create_vmic, app, |a| {
        a.audio.stop();
        if let Err(e) = a.audio.vmic.create() {
            a.toast(&format!("Couldn't create the virtual mic: {e:#}"), true);
        }
        a.settings.auto_vmic = true;
        restart(&mut a);
    });
    on!(s, on_remove_vmic, app, |a| {
        a.audio.stop();
        if let Err(e) = a.audio.vmic.remove_any() {
            a.toast(&format!("Couldn't remove the virtual mic: {e:#}"), true);
        }
        a.settings.auto_vmic = false;
        restart(&mut a);
    });
    on!(s, on_set_keep_vmic, app, |a, on| {
        a.settings.keep_vmic = on;
        a.settings_dirty = true;
    });
    on!(s, on_open_url, app, |_a, url| crate::util::open(&url));
    on!(s, on_open_data_dir, app, |a| crate::util::open_path(&a.paths.root));
    on!(s, on_set_path, app, |a, i, value| {
        let v = value.trim();
        let v = (!v.is_empty()).then(|| std::path::PathBuf::from(v));
        set_tts_path(&mut a.settings, i, v);
        a.settings_dirty = true;
        a.tts_init();
        a.refresh_settings();
    });
    on!(s, on_set_close_to_tray, app, |a, on| {
        a.settings.close_to_tray = on;
        a.settings_dirty = true;
        a.refresh_settings();
    });
    on!(s, on_set_autostart, app, |a, on| {
        match crate::autostart::set_enabled(on) {
            Ok(()) => a.toast(if on { "Yappatone will start when you log in." } else { "Yappatone won't start by itself." }, false),
            Err(e) => a.toast(&format!("Couldn't change that: {e:#}"), true),
        }
        a.refresh_settings();
    });
    on!(s, on_download_path, app, |a, i| {
        let engine = match i {
            0 => "sapi4",
            2 => "espeak",
            _ => "piper",
        };
        a.install_engine(engine, false);
    });
    on!(s, on_browse_path, app, |a, i| {
        let dir = matches!(i, 1 | 4);
        let picked = if dir { rfd::FileDialog::new().pick_folder() } else { rfd::FileDialog::new().pick_file() };
        if let Some(p) = picked {
            set_tts_path(&mut a.settings, i, Some(p));
            a.settings_dirty = true;
            a.tts_init();
            a.refresh_settings();
        }
    });
}

fn set_tts_path(settings: &mut Settings, i: i32, v: Option<std::path::PathBuf>) {
    let t = &mut settings.tts;
    match i {
        0 => t.opensapi4_path = v,
        1 => t.opensapi4_voices = v,
        2 => t.espeak_path = v,
        3 => t.piper_path = v,
        _ => t.piper_voices_dir = v,
    }
}
