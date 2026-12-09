//! The Scripts page: effect scripts (used as voice modules) and automation scripts.

use std::sync::Arc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use yappatone_commands::Action;
use yappatone_core::dsp::ModuleSpec;
use yappatone_script::{AppRequest, Automation, ConsoleLine, ScriptLibrary, module};

use crate::app::{App, Shared};
use crate::*;

const CONSOLE_LINES: usize = 200;

pub struct Scripts {
    pub library: Arc<ScriptLibrary>,
    pub effects: Vec<(String, String)>,
    pub automations: Vec<(String, String)>,
    /// (kind, index): 0 effect, 1 automation.
    pub current: Option<(usize, usize)>,
    pub live: bool,
    pub dirty: bool,
    automation: Option<Automation>,
    requests: Option<crossbeam_channel::Receiver<AppRequest>>,
    console_rx: Option<crossbeam_channel::Receiver<ConsoleLine>>,
    console: Vec<(String, bool)>,
    shown_error: Option<String>,
}

impl Default for Scripts {
    fn default() -> Self {
        Self {
            library: Arc::new(ScriptLibrary::new()),
            effects: Vec::new(),
            automations: Vec::new(),
            current: None,
            live: false,
            dirty: false,
            automation: None,
            requests: None,
            console_rx: None,
            console: Vec::new(),
            shown_error: None,
        }
    }
}

impl App {
    fn effects_dir(&self) -> std::path::PathBuf {
        self.paths.scripts_dir().join("effects")
    }
    fn automation_dir(&self) -> std::path::PathBuf {
        self.paths.scripts_dir().join("automation")
    }

    /// Load scripts and register effect scripts as modules. Call before the chains are built.
    pub(crate) fn scripts_init(&mut self) {
        let _ = std::fs::create_dir_all(self.effects_dir());
        let _ = std::fs::create_dir_all(self.automation_dir());
        self.factory.add_external(self.scripts.library.clone());
        self.scripts.effects = self.scripts.library.load_dir(&self.effects_dir());
        self.scripts.automations = module::read_dir(&self.automation_dir());
        self.start_automation();
    }

    fn start_automation(&mut self) {
        self.scripts.automation = None;
        if self.scripts.automations.is_empty() {
            return;
        }
        let (auto, requests, console) = Automation::start(self.scripts.automations.clone());
        self.scripts.automation = Some(auto);
        self.scripts.requests = Some(requests);
        self.scripts.console_rx = Some(console);
    }

    pub(crate) fn script_call(&mut self, function: &str) {
        match &self.scripts.automation {
            Some(a) => a.call(function, Vec::new()),
            None => self.toast("There are no automation scripts to run.", true),
        }
    }

    fn console(&mut self, text: &str, error: bool) {
        self.scripts.console.push((text.to_string(), error));
        if self.scripts.console.len() > CONSOLE_LINES {
            self.scripts.console.remove(0);
        }
        if let Some(ui) = self.ui.upgrade() {
            let items: Vec<ConsoleItem> = self.scripts.console.iter().map(|(t, e)| ConsoleItem { text: t.into(), error: *e }).collect();
            ui.global::<ScriptsState>().set_console(ModelRc::new(VecModel::from(items)));
        }
    }

    pub(crate) fn scripts_tick(&mut self) {
        let lines: Vec<ConsoleLine> = self.scripts.console_rx.as_ref().map(|r| r.try_iter().collect()).unwrap_or_default();
        for l in lines {
            match l {
                ConsoleLine::Print(t) => self.console(&t, false),
                ConsoleLine::Error(t) => self.console(&t, true),
            }
        }
        let reqs: Vec<AppRequest> = self.scripts.requests.as_ref().map(|r| r.try_iter().collect()).unwrap_or_default();
        for r in reqs {
            let action = match r {
                AppRequest::PlaySound(s) => Action::PlaySound { sound: s },
                AppRequest::StopSounds => Action::StopAllSounds,
                AppRequest::Say { text, voice } => Action::Say { text, engine: None, voice, to_mic: true },
                AppRequest::SetVoice(v) => Action::SetVoice { voice: v },
                AppRequest::SetFx(on) => Action::SetVoiceFx { on },
                AppRequest::SetMic(on) => Action::SetMic { on },
                AppRequest::Press(k) => Action::PressKeys { keys: k },
                AppRequest::Type(t) => Action::TypeText { text: t },
                AppRequest::Notify(t) => Action::Notify { text: t },
            };
            self.perform(action);
        }
        // Runtime errors of the open effect script.
        if let Some((0, i)) = self.scripts.current
            && let Some((name, _)) = self.scripts.effects.get(i) {
                let err = self.scripts.library.last_error(name);
                if err.is_some() && err != self.scripts.shown_error {
                    let e = err.clone().unwrap_or_default();
                    self.console(&format!("{name}: {e}"), true);
                }
                self.scripts.shown_error = err;
            }
    }

    pub(crate) fn refresh_scripts(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let s = ui.global::<ScriptsState>();
        let names = |v: &[(String, String)]| ModelRc::new(VecModel::from(v.iter().map(|(n, _)| SharedString::from(n.as_str())).collect::<Vec<_>>()));
        s.set_effects(names(&self.scripts.effects));
        s.set_automations(names(&self.scripts.automations));
        let snippets: Vec<SharedString> = yappatone_script::snippets().iter().map(|(t, _)| SharedString::from(*t)).collect();
        s.set_snippets(ModelRc::new(VecModel::from(snippets)));
        s.set_live(self.scripts.live);
        s.set_dirty(self.scripts.dirty);
        s.set_automation_running(self.scripts.automation.is_some());
        match self.scripts.current {
            Some((kind, i)) => {
                let list = if kind == 0 { &self.scripts.effects } else { &self.scripts.automations };
                if let Some((name, src)) = list.get(i) {
                    s.set_kind(kind as i32);
                    s.set_current(i as i32);
                    s.set_name(name.into());
                    if !self.scripts.dirty {
                        s.set_code(src.into());
                    }
                } else {
                    self.scripts.current = None;
                    s.set_kind(-1);
                }
            }
            None => {
                s.set_kind(-1);
                s.set_current(-1);
            }
        }
    }

    /// Save and load the open script.
    fn script_apply(&mut self, quiet: bool) {
        let Some((kind, i)) = self.scripts.current else { return };
        let code = self.ui().global::<ScriptsState>().get_code().to_string();
        let dir = if kind == 0 { self.effects_dir() } else { self.automation_dir() };
        let list = if kind == 0 { &mut self.scripts.effects } else { &mut self.scripts.automations };
        let Some(entry) = list.get_mut(i) else { return };
        entry.1 = code.clone();
        let name = entry.0.clone();
        if let Err(e) = module::save(&dir, &name, &code) {
            self.console(&format!("Couldn't save {name}: {e}"), true);
            return;
        }
        if kind == 0 {
            match self.scripts.library.set_script(&name, &code) {
                Ok(params) => {
                    if !quiet {
                        self.console(&format!("{name}: loaded, {} parameter(s).", params.len()), false);
                    }
                    self.reload_chains();
                }
                Err(e) => self.console(&format!("{name}: {e}"), true),
            }
        } else {
            match yappatone_script::check_syntax(&code) {
                Ok(()) => {
                    match &self.scripts.automation {
                        Some(a) => a.reload(self.scripts.automations.clone()),
                        None => self.start_automation(),
                    }
                    if !quiet {
                        self.console(&format!("{name}: reloaded."), false);
                    }
                }
                Err(e) => self.console(&format!("{name}: {e}"), true),
            }
        }
        self.scripts.dirty = false;
        self.refresh_scripts();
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
    let s = ui.global::<ScriptsState>();
    on!(s, on_select, app, |a, kind, i| {
        if a.scripts.dirty {
            a.script_apply(true);
        }
        a.scripts.current = Some((kind as usize, i as usize));
        a.scripts.dirty = false;
        a.scripts.shown_error = None;
        a.refresh_scripts();
    });
    on!(s, on_new_script, app, |a, kind| {
        let (base, template) = if kind == 0 { ("Effect", yappatone_script::module_template()) } else { ("Automation", yappatone_script::automation_template()) };
        let list = if kind == 0 { &a.scripts.effects } else { &a.scripts.automations };
        let name = (1..).map(|n| format!("{base} {n}")).find(|n| !list.iter().any(|(x, _)| x == n)).unwrap();
        if kind == 0 {
            a.scripts.effects.push((name, template.to_string()));
            a.scripts.current = Some((0, a.scripts.effects.len() - 1));
        } else {
            a.scripts.automations.push((name, template.to_string()));
            a.scripts.current = Some((1, a.scripts.automations.len() - 1));
        }
        a.scripts.dirty = false;
        a.refresh_scripts();
        a.script_apply(false);
    });
    on!(s, on_delete_script, app, |a| {
        let Some((kind, i)) = a.scripts.current.take() else { return };
        let dir = if kind == 0 { a.effects_dir() } else { a.automation_dir() };
        let list = if kind == 0 { &mut a.scripts.effects } else { &mut a.scripts.automations };
        if i < list.len() {
            let (name, _) = list.remove(i);
            let _ = std::fs::remove_file(dir.join(module::file_name(&name)));
            if kind == 0 {
                a.scripts.library.remove(&name);
                a.reload_chains();
            } else {
                a.start_automation();
            }
        }
        a.scripts.dirty = false;
        a.refresh_scripts();
    });
    on!(s, on_rename, app, |a, new_name| {
        let new_name = new_name.trim().to_string();
        let Some((kind, i)) = a.scripts.current else { return };
        if new_name.is_empty() {
            return;
        }
        let dir = if kind == 0 { a.effects_dir() } else { a.automation_dir() };
        let list = if kind == 0 { &mut a.scripts.effects } else { &mut a.scripts.automations };
        if list.iter().any(|(n, _)| *n == new_name) {
            return;
        }
        let Some(entry) = list.get_mut(i) else { return };
        let old = std::mem::replace(&mut entry.0, new_name.clone());
        let _ = std::fs::rename(dir.join(module::file_name(&old)), dir.join(module::file_name(&new_name)));
        if kind == 0 {
            let src = entry.1.clone();
            a.scripts.library.remove(&old);
            let _ = a.scripts.library.set_script(&new_name, &src);
            // Voices that used the old name follow the rename.
            let doc = &mut a.doc;
            for chain in doc.presets.iter_mut().chain([&mut doc.pre, &mut doc.post]) {
                for m in chain.modules.iter_mut().filter(|m| m.source.as_deref() == Some(&old)) {
                    m.source = Some(new_name.clone());
                }
            }
            a.reload_chains();
        }
        a.refresh_scripts();
    });
    on!(s, on_apply, app, |a| a.script_apply(false));
    on!(s, on_edited, app, |a| {
        a.scripts.dirty = true;
        let live = a.scripts.live;
        if live {
            let code = a.ui().global::<ScriptsState>().get_code().to_string();
            if matches!(a.scripts.current, Some((0, _))) && yappatone_script::compile_check(&code).is_ok() {
                a.script_apply(true);
            }
        } else {
            a.ui().global::<ScriptsState>().set_dirty(true);
        }
    });
    on!(s, on_toggle_live, app, |a| {
        a.scripts.live = !a.scripts.live;
        a.refresh_scripts();
    });
    on!(s, on_use_in_voice, app, |a| {
        let Some((0, i)) = a.scripts.current else { return };
        let Some((name, _)) = a.scripts.effects.get(i).cloned() else { return };
        if a.scripts.dirty {
            a.script_apply(true);
        }
        let spec: ModuleSpec = a.scripts.library.module_spec(&name);
        a.add_module_spec(spec, &format!("Add script {name}"));
        a.ui().global::<AppState>().set_page(0);
    });
    on!(s, on_insert, app, |a, i| {
        let Some((_, code)) = yappatone_script::snippets().get(i as usize).copied() else { return };
        let ui = a.ui();
        let st = ui.global::<ScriptsState>();
        let current = st.get_code().to_string();
        let new = if current.trim().is_empty() { code.to_string() } else { format!("{current}\n\n{code}") };
        st.set_code(new.into());
        a.scripts.dirty = true;
        st.set_dirty(true);
    });
    on!(s, on_import_script, app, |a| {
        let Some(path) = rfd::FileDialog::new().add_filter("Luau script", &["luau", "lua"]).pick_file() else { return };
        let Ok(src) = std::fs::read_to_string(&path) else {
            a.toast("Couldn't read that file.", true);
            return;
        };
        let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Imported").to_string();
        // Effect scripts define `process`; everything else is automation.
        if src.contains("function process") {
            a.scripts.effects.push((name, src));
            a.scripts.current = Some((0, a.scripts.effects.len() - 1));
        } else {
            a.scripts.automations.push((name, src));
            a.scripts.current = Some((1, a.scripts.automations.len() - 1));
        }
        a.scripts.dirty = false;
        a.refresh_scripts();
        a.script_apply(false);
    });
    on!(s, on_export_script, app, |a| {
        let Some((kind, i)) = a.scripts.current else { return };
        let list = if kind == 0 { &a.scripts.effects } else { &a.scripts.automations };
        let Some((name, src)) = list.get(i).cloned() else { return };
        let Some(path) = rfd::FileDialog::new().add_filter("Luau script", &["luau"]).set_file_name(module::file_name(&name)).save_file() else { return };
        match std::fs::write(&path, src) {
            Ok(()) => a.toast(&format!("Exported to {}", path.display()), false),
            Err(e) => a.toast(&format!("Couldn't export: {e}"), true),
        }
    });
    on!(s, on_clear_console, app, |a| {
        a.scripts.console.clear();
        a.ui().global::<ScriptsState>().set_console(ModelRc::default());
    });
}
