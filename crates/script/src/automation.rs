//! Automation scripts: Luau that reacts to commands, hotkeys and timers and drives the app.
//!
//! ```lua
//! function on_start()
//!   app.notify("Automation loaded")
//! end
//!
//! function on_command(name)
//!   if name == "hype" then
//!     app.play_sound("Airhorn")
//!     wait(500)
//!     app.say("Let's go!")
//!   end
//! end
//! ```

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use mlua::{Function, Lua, MultiValue, RegistryKey, Value, Variadic};
use parking_lot::Mutex;

use crate::vm::{self, Deadline, clean_error};

/// What a script asks the app to do.
#[derive(Debug, Clone, PartialEq)]
pub enum AppRequest {
    PlaySound(String),
    StopSounds,
    Say { text: String, voice: Option<String> },
    SetVoice(String),
    SetFx(bool),
    SetMic(bool),
    /// A key combination such as "ctrl+shift+m".
    Press(String),
    Type(String),
    Notify(String),
}

/// A line for the scripts console.
#[derive(Debug, Clone, PartialEq)]
pub enum ConsoleLine {
    Print(String),
    Error(String),
}

/// How long one handler may run before it's stopped (time spent in `wait` doesn't count).
pub const HANDLER_TIME_LIMIT: Duration = Duration::from_secs(2);
/// Longest single `wait`.
const MAX_WAIT: Duration = Duration::from_secs(30);

enum Cmd {
    Call(String, Vec<String>),
    Reload(Vec<(String, String)>),
    Stop,
}

struct Timer {
    due: Instant,
    every: Option<Duration>,
    func: RegistryKey,
    id: u64,
}

/// A running automation VM on its own thread.
pub struct Automation {
    tx: Sender<Cmd>,
    thread: Option<JoinHandle<()>>,
}

impl Automation {
    /// Start with these (name, source) scripts, all loaded into one VM in order.
    pub fn start(sources: Vec<(String, String)>) -> (Self, Receiver<AppRequest>, Receiver<ConsoleLine>) {
        Self::start_with(sources, HANDLER_TIME_LIMIT)
    }

    /// Like [`start`](Self::start) with a custom per-handler time limit.
    pub fn start_with(sources: Vec<(String, String)>, limit: Duration) -> (Self, Receiver<AppRequest>, Receiver<ConsoleLine>) {
        let (tx, rx) = unbounded();
        let (app_tx, app_rx) = unbounded();
        let (con_tx, con_rx) = unbounded();
        let thread = std::thread::Builder::new()
            .name("yappatone-automation".into())
            .spawn(move || run(sources, rx, app_tx, con_tx, limit))
            .expect("spawning the automation thread");
        (Self { tx, thread: Some(thread) }, app_rx, con_rx)
    }

    /// Call a global function by name with string arguments.
    pub fn call(&self, function: &str, args: Vec<String>) {
        let _ = self.tx.send(Cmd::Call(function.to_string(), args));
    }

    /// Tell scripts a command fired: calls `on_command(name)` if a script defines it.
    pub fn command(&self, name: &str) {
        self.call("on_command", vec![name.to_string()]);
    }

    /// Replace all scripts (timers are cleared, `on_start` runs again).
    pub fn reload(&self, sources: Vec<(String, String)>) {
        let _ = self.tx.send(Cmd::Reload(sources));
    }

    pub fn stop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Automation {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Vm {
    lua: Lua,
    deadline: Deadline,
    timers: Arc<Mutex<Vec<Timer>>>,
}

fn to_text(v: &Value) -> String {
    match v {
        Value::Nil => "nil".into(),
        Value::Boolean(b) => b.to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.to_string_lossy(),
        other => format!("<{}>", other.type_name()),
    }
}

fn build_vm(app_tx: &Sender<AppRequest>, con_tx: &Sender<ConsoleLine>) -> mlua::Result<Vm> {
    let (lua, deadline) = vm::new_vm()?;
    let g = lua.globals();
    let timers: Arc<Mutex<Vec<Timer>>> = Arc::default();

    let con = con_tx.clone();
    g.set(
        "print",
        lua.create_function(move |_, args: Variadic<Value>| {
            let line = args.iter().map(to_text).collect::<Vec<_>>().join("\t");
            let _ = con.send(ConsoleLine::Print(line));
            Ok(())
        })?,
    )?;

    let d = deadline.clone();
    g.set(
        "wait",
        lua.create_function(move |_, ms: f64| {
            let dur = Duration::from_secs_f64((ms / 1000.0).max(0.0)).min(MAX_WAIT);
            d.extend(dur);
            std::thread::sleep(dur);
            Ok(())
        })?,
    )?;

    let next_id = Arc::new(Mutex::new(0u64));
    for (name, repeat) in [("after", false), ("every", true)] {
        let timers = timers.clone();
        let next_id = next_id.clone();
        g.set(
            name,
            lua.create_function(move |lua, (ms, f): (f64, Function)| {
                let dur = Duration::from_secs_f64((ms / 1000.0).max(if repeat { 0.01 } else { 0.0 }));
                let mut id = next_id.lock();
                *id += 1;
                timers.lock().push(Timer { due: Instant::now() + dur, every: repeat.then_some(dur), func: lua.create_registry_value(f)?, id: *id });
                Ok(*id)
            })?,
        )?;
    }
    let t = timers.clone();
    g.set(
        "cancel",
        lua.create_function(move |_, id: u64| {
            t.lock().retain(|t| t.id != id);
            Ok(())
        })?,
    )?;

    let app = lua.create_table()?;
    macro_rules! req {
        ($name:literal, $args:ty, |$a:ident| $make:expr) => {{
            let tx = app_tx.clone();
            app.set(
                $name,
                lua.create_function(move |_, $a: $args| {
                    let _ = tx.send($make);
                    Ok(())
                })?,
            )?;
        }};
    }
    req!("play_sound", String, |n| AppRequest::PlaySound(n));
    req!("stop_sounds", (), |_x| AppRequest::StopSounds);
    req!("say", (String, Option<String>), |a| AppRequest::Say { text: a.0, voice: a.1 });
    req!("set_voice", String, |n| AppRequest::SetVoice(n));
    req!("set_fx", bool, |b| AppRequest::SetFx(b));
    req!("set_mic", bool, |b| AppRequest::SetMic(b));
    req!("press", String, |k| AppRequest::Press(k));
    req!("type", String, |t| AppRequest::Type(t));
    req!("notify", String, |t| AppRequest::Notify(t));
    g.set("app", app)?;
    Ok(Vm { lua, deadline, timers })
}

fn load_sources(vm: &Vm, sources: &[(String, String)], limit: Duration, con: &Sender<ConsoleLine>) {
    for (name, src) in sources {
        vm.deadline.arm(limit);
        let r = vm.lua.load(src.as_str()).set_name(format!("={name}")).exec();
        vm.deadline.disarm();
        if let Err(e) = r {
            let _ = con.send(ConsoleLine::Error(format!("{name}: {}", clean_error(&e))));
        }
    }
}

fn call_global(vm: &Vm, function: &str, args: &[String], limit: Duration, con: &Sender<ConsoleLine>, quiet_if_missing: bool) {
    let f = match vm.lua.globals().get::<Value>(function) {
        Ok(Value::Function(f)) => f,
        _ => {
            if !quiet_if_missing {
                let _ = con.send(ConsoleLine::Error(format!("no function called {function}")));
            }
            return;
        }
    };
    let args: MultiValue = args.iter().filter_map(|a| vm.lua.create_string(a).ok().map(Value::String)).collect();
    run_fn(vm, &f, args, limit, con);
}

fn run_fn(vm: &Vm, f: &Function, args: MultiValue, limit: Duration, con: &Sender<ConsoleLine>) {
    vm.deadline.arm(limit);
    let r = f.call::<()>(args);
    vm.deadline.disarm();
    if let Err(e) = r {
        let _ = con.send(ConsoleLine::Error(clean_error(&e)));
    }
}

fn run(sources: Vec<(String, String)>, rx: Receiver<Cmd>, app_tx: Sender<AppRequest>, con_tx: Sender<ConsoleLine>, limit: Duration) {
    let start = |sources: &[(String, String)]| -> Option<Vm> {
        match build_vm(&app_tx, &con_tx) {
            Ok(vm) => {
                load_sources(&vm, sources, limit, &con_tx);
                call_global(&vm, "on_start", &[], limit, &con_tx, true);
                Some(vm)
            }
            Err(e) => {
                let _ = con_tx.send(ConsoleLine::Error(format!("couldn't start scripts: {}", clean_error(&e))));
                None
            }
        }
    };
    let mut vm = start(&sources);
    loop {
        // Sleep until the next timer or a command.
        let next_due = vm.as_ref().and_then(|v| v.timers.lock().iter().map(|t| t.due).min());
        let wait = next_due.map(|d| d.saturating_duration_since(Instant::now())).unwrap_or(Duration::from_secs(3600));
        match rx.recv_timeout(wait) {
            Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Cmd::Reload(s)) => vm = start(&s),
            Ok(Cmd::Call(f, args)) => {
                if let Some(v) = &vm {
                    call_global(v, &f, &args, limit, &con_tx, f == "on_command");
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        let Some(v) = &vm else { continue };
        // Fire due timers (collect first so handlers can add or cancel timers).
        let now = Instant::now();
        let due: Vec<(u64, Function)> = {
            let mut timers = v.timers.lock();
            let mut fired = Vec::new();
            timers.retain_mut(|t| {
                if t.due > now {
                    return true;
                }
                if let Ok(f) = v.lua.registry_value::<Function>(&t.func) {
                    fired.push((t.id, f));
                }
                match t.every {
                    Some(p) => {
                        t.due = now + p;
                        true
                    }
                    None => false,
                }
            });
            fired
        };
        for (_, f) in due {
            run_fn(v, &f, MultiValue::new(), limit, &con_tx);
        }
        v.lua.expire_registry_values();
    }
}
