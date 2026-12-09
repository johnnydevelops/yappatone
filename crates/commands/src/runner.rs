//! Runs a command's actions in order.
//!
//! Keys, typing, clicks, waits and programs are done here, on a thread per run, so a long
//! `Wait` never blocks anything else. Everything that changes Yappatone itself (play a sound,
//! switch voice, speak…) is sent to the app as a [`RunnerEvent::App`] at the right moment.

use std::collections::HashMap;
use std::process::Stdio;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::input::{InputInjector, key_code};
use crate::model::{Action, Hotkey};

/// What the runner reports.
#[derive(Debug, Clone, PartialEq)]
pub enum RunnerEvent {
    /// The app should do this action now.
    App { command_id: String, action: Action },
    /// An action failed; the rest of the sequence was skipped.
    Error { command_id: String, message: String },
    Finished { command_id: String },
}

type InjectorFactory = dyn Fn() -> anyhow::Result<Box<dyn InputInjector>> + Send + Sync;

struct Shared {
    factory: Box<InjectorFactory>,
    injector: Mutex<Option<Box<dyn InputInjector>>>,
    cancels: Mutex<HashMap<String, Vec<Arc<AtomicBool>>>>,
    events: Sender<RunnerEvent>,
}

/// Runs action sequences.
pub struct Runner {
    shared: Arc<Shared>,
    events: Receiver<RunnerEvent>,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new()
    }
}

impl Runner {
    /// A runner that simulates input with the best injector for this system (created on first use).
    pub fn new() -> Self {
        Self::with_injector(Box::new(crate::input::auto_injector))
    }

    /// A runner with a custom way of making the input injector (for tests).
    pub fn with_injector(factory: Box<InjectorFactory>) -> Self {
        let (tx, rx) = unbounded();
        Self {
            shared: Arc::new(Shared { factory, injector: Mutex::new(None), cancels: Mutex::new(HashMap::new()), events: tx }),
            events: rx,
        }
    }

    pub fn events(&self) -> &Receiver<RunnerEvent> {
        &self.events
    }

    /// Start running `actions` for `command_id` on a new thread.
    pub fn run(&self, command_id: &str, actions: Vec<Action>) {
        if actions.is_empty() {
            return;
        }
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut c) = self.shared.cancels.lock() {
            c.entry(command_id.to_string()).or_default().push(flag.clone());
        }
        let shared = self.shared.clone();
        let id = command_id.to_string();
        let spawned = std::thread::Builder::new().name("yappatone-command".into()).spawn(move || {
            let result = run_sequence(&shared, &id, &actions, &flag);
            if let Err(e) = result {
                let _ = shared.events.send(RunnerEvent::Error { command_id: id.clone(), message: format!("{e:#}") });
            }
            if let Ok(mut c) = shared.cancels.lock()
                && let Some(v) = c.get_mut(&id) {
                    v.retain(|f| !Arc::ptr_eq(f, &flag));
                }
            let _ = shared.events.send(RunnerEvent::Finished { command_id: id });
        });
        if let Err(e) = spawned {
            log::error!("couldn't start a command: {e}");
        }
    }

    /// Stop every running sequence of a command (at its next step or during a wait).
    pub fn cancel(&self, command_id: &str) {
        if let Ok(c) = self.shared.cancels.lock() {
            for f in c.get(command_id).into_iter().flatten() {
                f.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn cancel_all(&self) {
        if let Ok(c) = self.shared.cancels.lock() {
            for f in c.values().flatten() {
                f.store(true, Ordering::Relaxed);
            }
        }
    }
}

fn with_injector<T>(shared: &Shared, f: impl FnOnce(&mut dyn InputInjector) -> anyhow::Result<T>) -> anyhow::Result<T> {
    let mut guard = shared.injector.lock().map_err(|_| anyhow::anyhow!("input injector crashed"))?;
    if guard.is_none() {
        *guard = Some((shared.factory)()?);
    }
    f(guard.as_mut().unwrap().as_mut())
}

fn run_sequence(shared: &Shared, id: &str, actions: &[Action], cancel: &AtomicBool) -> anyhow::Result<()> {
    for action in actions {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        match action {
            Action::Wait { ms } => {
                let mut left = *ms;
                while left > 0 && !cancel.load(Ordering::Relaxed) {
                    let step = left.min(20);
                    std::thread::sleep(Duration::from_millis(step));
                    left -= step;
                }
            }
            Action::PressKeys { keys } => {
                let hk = Hotkey::from_str(keys)?;
                with_injector(shared, |i| i.press_combo(&hk))?;
            }
            Action::HoldKey { key } => {
                let code = key_code(key)?;
                with_injector(shared, |i| i.key_down(code))?;
            }
            Action::ReleaseKey { key } => {
                let code = key_code(key)?;
                with_injector(shared, |i| i.key_up(code))?;
            }
            Action::TypeText { text } => with_injector(shared, |i| i.type_text(text))?,
            Action::MouseClick { button } => with_injector(shared, |i| i.click(*button))?,
            Action::RunProgram { program, args } => run_program(program, args)?,
            other => {
                let _ = shared.events.send(RunnerEvent::App { command_id: id.to_string(), action: other.clone() });
            }
        }
    }
    Ok(())
}

/// Start a program directly (never through a shell) and let it run on its own.
fn run_program(program: &str, args: &[String]) -> anyhow::Result<()> {
    if program.trim().is_empty() {
        anyhow::bail!("no program given");
    }
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| anyhow::anyhow!("couldn't start {program}: {e}"))?;
    // Reap it when it exits so it doesn't linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::model::MouseButton;

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<String>>>);

    struct Rec(Log);

    impl InputInjector for Rec {
        fn key_down(&mut self, code: &str) -> anyhow::Result<()> {
            self.0.0.lock().unwrap().push(format!("down {code}"));
            Ok(())
        }
        fn key_up(&mut self, code: &str) -> anyhow::Result<()> {
            self.0.0.lock().unwrap().push(format!("up {code}"));
            Ok(())
        }
        fn type_text(&mut self, text: &str) -> anyhow::Result<()> {
            self.0.0.lock().unwrap().push(format!("type {text}"));
            Ok(())
        }
        fn click(&mut self, b: MouseButton) -> anyhow::Result<()> {
            self.0.0.lock().unwrap().push(format!("click {b:?}"));
            Ok(())
        }
        fn name(&self) -> &str {
            "rec"
        }
    }

    fn runner(log: &Log) -> Runner {
        let log = log.clone();
        Runner::with_injector(Box::new(move || Ok(Box::new(Rec(log.clone())) as Box<dyn InputInjector>)))
    }

    fn collect(r: &Runner, id: &str) -> Vec<RunnerEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = r.events().recv_timeout(Duration::from_secs(5)) {
            let done = matches!(&ev, RunnerEvent::Finished { command_id } if command_id == id);
            out.push(ev);
            if done {
                break;
            }
        }
        out
    }

    #[test]
    fn runs_in_order_and_forwards_app_actions() {
        let log = Log::default();
        let r = runner(&log);
        r.run(
            "c1",
            vec![
                Action::PressKeys { keys: "ctrl+m".into() },
                Action::PlaySound { sound: "Airhorn".into() },
                Action::Wait { ms: 30 },
                Action::TypeText { text: "gg".into() },
                Action::MouseClick { button: MouseButton::Left },
            ],
        );
        let events = collect(&r, "c1");
        assert!(events.contains(&RunnerEvent::App { command_id: "c1".into(), action: Action::PlaySound { sound: "Airhorn".into() } }));
        assert_eq!(*log.0.lock().unwrap(), ["down ControlLeft", "down KeyM", "up KeyM", "up ControlLeft", "type gg", "click Left"]);
    }

    #[test]
    fn errors_stop_the_sequence() {
        let log = Log::default();
        let r = runner(&log);
        r.run("c2", vec![Action::PressKeys { keys: "ctrl+banana".into() }, Action::TypeText { text: "never".into() }]);
        let events = collect(&r, "c2");
        assert!(events.iter().any(|e| matches!(e, RunnerEvent::Error { .. })));
        assert!(log.0.lock().unwrap().is_empty());
    }

    #[test]
    fn cancel_interrupts_waits() {
        let log = Log::default();
        let r = runner(&log);
        let start = Instant::now();
        r.run("c3", vec![Action::Wait { ms: 5_000 }, Action::TypeText { text: "late".into() }]);
        std::thread::sleep(Duration::from_millis(50));
        r.cancel("c3");
        collect(&r, "c3");
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(log.0.lock().unwrap().is_empty());
    }

    #[test]
    fn missing_program_is_an_error() {
        assert!(run_program("/definitely/not/a/program", &[]).is_err());
        assert!(run_program("  ", &[]).is_err());
    }
}
