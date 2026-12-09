//! Effect modules written in Luau.
//!
//! ```lua
//! params = {
//!   { name = "Drive", min = 0, max = 1, default = 0.3 },
//! }
//! function process(buf, n)
//!   for i = 1, n do buf[i] = dsp.tanh(buf[i] * (1 + p.Drive * 30)) end
//! end
//! ```

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mlua::{Function, Lua, Table, Value};
use parking_lot::{Mutex, RwLock};
use yappatone_core::dsp::{ExternalModules, Module, ModuleSpec};
use yappatone_core::params::ParamSpec;

use crate::vm::{self, DSP_PRELUDE, Deadline, clean_error};

/// The `ModuleSpec::kind` of script modules; `ModuleSpec::source` holds the script's name.
pub const SCRIPT_KIND: &str = "script";

/// How long one `process` call may take before it's stopped.
pub const PROCESS_TIME_LIMIT: Duration = Duration::from_millis(20);

/// Where a running module reports its error for the UI.
pub type ErrorSlot = Arc<Mutex<Option<String>>>;

/// A loaded script: its VM and the pieces `process` needs.
struct Loaded {
    lua: Lua,
    deadline: Deadline,
    p: Table,
    process: Function,
    init: Option<Function>,
    reset: Option<Function>,
    params: Vec<ParamSpec>,
    latency: usize,
}

fn load(source: &str, name: &str, sample_rate: f32) -> mlua::Result<Loaded> {
    let (lua, deadline) = vm::new_vm()?;
    let globals = lua.globals();
    let dsp: Table = lua.load(DSP_PRELUDE).set_name("=dsp").eval()?;
    // Luau resolves paths like `dsp.sr` once when a script loads (sandboxed globals are
    // treated as constant), so the rate must be right before the script is loaded.
    dsp.raw_set("sr", sample_rate as f64)?;
    globals.set("dsp", dsp.clone())?;
    let p = lua.create_table()?;
    globals.set("p", p.clone())?;

    deadline.arm(Duration::from_millis(500));
    let res = lua.load(source).set_name(format!("={name}")).exec();
    deadline.disarm();
    res?;

    let params = parse_params(&globals)?;
    // `p` is filled only now, after loading: had its fields existed at load time, Luau would
    // have baked their values into the script (see above) and parameter changes would be ignored.
    for spec in &params {
        p.set(spec.id.as_str(), spec.default)?;
    }
    let process: Function = match globals.get::<Value>("process")? {
        Value::Function(f) => f,
        _ => return Err(mlua::Error::runtime("the script needs a `function process(buf, n)`")),
    };
    let init = globals.get::<Option<Function>>("init")?;
    let reset = globals.get::<Option<Function>>("reset")?;
    let latency = globals.get::<Option<f64>>("latency")?.unwrap_or(0.0).max(0.0) as usize;
    Ok(Loaded { lua, deadline, p, process, init, reset, params, latency })
}

fn num(t: &Table, key: &str) -> mlua::Result<Option<f32>> {
    Ok(t.get::<Option<f64>>(key)?.map(|v| v as f32))
}

/// Read the script's `params` table into parameter specs.
fn parse_params(globals: &Table) -> mlua::Result<Vec<ParamSpec>> {
    let Some(list) = globals.get::<Option<Table>>("params")? else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for (i, entry) in list.sequence_values::<Table>().enumerate() {
        let entry = entry.map_err(|_| mlua::Error::runtime(format!("params[{}] must be a table like {{ name = \"Drive\" }}", i + 1)))?;
        let name: String = entry
            .get::<Option<String>>("name")?
            .ok_or_else(|| mlua::Error::runtime(format!("params[{}] needs a name", i + 1)))?;
        if out.iter().any(|p: &ParamSpec| p.id == name) {
            return Err(mlua::Error::runtime(format!("two params are called \"{name}\"")));
        }
        let unit = entry.get::<Option<String>>("unit")?.unwrap_or_default();
        let spec = if let Some(choices) = entry.get::<Option<Table>>("choices")? {
            let choices: Vec<String> = choices.sequence_values::<String>().collect::<mlua::Result<_>>()?;
            if choices.is_empty() {
                return Err(mlua::Error::runtime(format!("\"{name}\" has no choices")));
            }
            let refs: Vec<&str> = choices.iter().map(String::as_str).collect();
            let default = num(&entry, "default")?.unwrap_or(0.0).max(0.0) as usize;
            ParamSpec::choice(&name, &name, &refs, default.min(choices.len() - 1))
        } else if entry.get::<Option<bool>>("toggle")?.unwrap_or(false) {
            ParamSpec::toggle(&name, &name, num(&entry, "default")?.unwrap_or(0.0) >= 0.5)
        } else {
            let min = num(&entry, "min")?.unwrap_or(0.0);
            let max = num(&entry, "max")?.unwrap_or(1.0);
            if max <= min {
                return Err(mlua::Error::runtime(format!("\"{name}\": max must be bigger than min")));
            }
            let default = num(&entry, "default")?.unwrap_or(min).clamp(min, max);
            let log = entry.get::<Option<bool>>("log")?.unwrap_or(false) && min > 0.0;
            if log {
                ParamSpec::log_float(&name, &name, min, max, default, &unit)
            } else {
                ParamSpec::float(&name, &name, min, max, default, &unit)
            }
        };
        out.push(spec);
    }
    Ok(out)
}

/// Check a script the way the editor's Apply button does: it must load and define `process`.
/// Returns its parameters.
pub fn compile_check(source: &str) -> Result<Vec<ParamSpec>, String> {
    load(source, "script", 48_000.0).map(|l| l.params).map_err(|e| clean_error(&e))
}

/// A Luau effect running in the voice chain.
pub struct ScriptModule {
    s: Loaded,
    buf: Table,
    buf_len: usize,
    /// Pre-made Lua strings for the parameter names, so setting `p` doesn't allocate.
    keys: Vec<mlua::LuaString>,
    values: Vec<f32>,
    dirty: bool,
    failed: bool,
    error: ErrorSlot,
    sample_rate: f32,
    source: String,
    name: String,
    max_block: usize,
}

impl ScriptModule {
    pub fn new(source: &str, name: &str, error: ErrorSlot) -> anyhow::Result<Self> {
        let sample_rate = 48_000.0;
        let s = load(source, name, sample_rate).map_err(|e| anyhow::anyhow!(clean_error(&e)))?;
        let buf = s.lua.create_table_with_capacity(512, 0)?;
        let keys = s.params.iter().map(|p| s.lua.create_string(&p.id)).collect::<mlua::Result<Vec<_>>>()?;
        let values = s.params.iter().map(|p| p.default).collect();
        *error.lock() = None;
        Ok(Self {
            s,
            buf,
            buf_len: 0,
            keys,
            values,
            dirty: true,
            failed: false,
            error,
            sample_rate,
            source: source.to_string(),
            name: name.to_string(),
            max_block: 512,
        })
    }

    /// Reload the script for a new sample rate (keeps parameter values).
    fn reload(&mut self, sample_rate: f32) -> mlua::Result<()> {
        let s = load(&self.source, &self.name, sample_rate)?;
        self.buf = s.lua.create_table_with_capacity(self.max_block, 0)?;
        self.keys = s.params.iter().map(|p| s.lua.create_string(&p.id)).collect::<mlua::Result<Vec<_>>>()?;
        self.s = s;
        self.buf_len = 0;
        self.dirty = true;
        Ok(())
    }

    pub fn params(&self) -> &[ParamSpec] {
        &self.s.params
    }

    fn fail(&mut self, e: &mlua::Error) {
        let msg = clean_error(e);
        log::warn!("script module stopped: {msg}");
        *self.error.lock() = Some(msg);
        self.failed = true;
    }

    fn call_hook(&mut self, f: Option<Function>) {
        if let Some(f) = f {
            self.s.deadline.arm(Duration::from_millis(200));
            let r = f.call::<()>(());
            self.s.deadline.disarm();
            if let Err(e) = r {
                self.fail(&e);
            }
        }
    }

    fn sync_params(&mut self) -> mlua::Result<()> {
        for (k, v) in self.keys.iter().zip(&self.values) {
            self.s.p.raw_set(k, *v as f64)?;
        }
        self.dirty = false;
        Ok(())
    }

    fn run(&mut self, buf: &mut [f32]) -> mlua::Result<()> {
        if self.dirty {
            self.sync_params()?;
        }
        let n = buf.len();
        for (i, x) in buf.iter().enumerate() {
            self.buf.raw_set(i + 1, *x as f64)?;
        }
        // Drop stale samples past `n` from a previous, longer block.
        for i in n..self.buf_len {
            self.buf.raw_set(i + 1, Value::Nil)?;
        }
        self.buf_len = n;
        self.s.deadline.arm(PROCESS_TIME_LIMIT);
        let r = self.s.process.call::<()>((self.buf.clone(), n));
        self.s.deadline.disarm();
        r?;
        for (i, x) in buf.iter_mut().enumerate() {
            let v = match self.buf.raw_get::<Value>(i + 1)? {
                Value::Number(v) => v as f32,
                Value::Integer(v) => v as f32,
                _ => 0.0,
            };
            *x = if v.is_finite() { v } else { 0.0 };
        }
        Ok(())
    }
}

impl Module for ScriptModule {
    fn prepare(&mut self, sample_rate: f32, max_block: usize) {
        // Runs off the audio thread, so reloading (allocating) here is fine.
        if max_block > self.max_block {
            self.max_block = max_block;
            if let Ok(t) = self.s.lua.create_table_with_capacity(max_block, 0) {
                self.buf = t;
                self.buf_len = 0;
            }
        }
        if sample_rate != self.sample_rate {
            self.sample_rate = sample_rate;
            if let Err(e) = self.reload(sample_rate) {
                self.fail(&e);
                return;
            }
        }
        // `init` runs once the sample rate is known, so filters can be set up there.
        let init = self.s.init.clone();
        self.call_hook(init);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        if let Some(v) = self.values.get_mut(index) {
            *v = value;
            self.dirty = true;
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        if self.failed {
            return;
        }
        if let Err(e) = self.run(buf) {
            // Errors happen before the read-back, so `buf` still holds the input: a bypass.
            self.fail(&e);
        }
    }

    fn reset(&mut self) {
        let reset = self.s.reset.clone();
        self.call_hook(reset);
    }

    fn latency(&self) -> usize {
        self.s.latency
    }
}

struct Entry {
    source: String,
    params: Result<Vec<ParamSpec>, String>,
    error: ErrorSlot,
}

/// All script modules by name. Register it with `ModuleFactory::add_external`.
#[derive(Default)]
pub struct ScriptLibrary {
    scripts: RwLock<HashMap<String, Entry>>,
}

impl ScriptLibrary {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add or replace a script. Returns its parameters, or why it doesn't load.
    pub fn set_script(&self, name: &str, source: &str) -> Result<Vec<ParamSpec>, String> {
        let params = compile_check(source);
        let mut map = self.scripts.write();
        let error = map.get(name).map(|e| e.error.clone()).unwrap_or_default();
        *error.lock() = None;
        map.insert(name.to_string(), Entry { source: source.to_string(), params: params.clone(), error });
        params
    }

    pub fn remove(&self, name: &str) {
        self.scripts.write().remove(name);
    }

    pub fn list(&self) -> Vec<String> {
        let mut v: Vec<String> = self.scripts.read().keys().cloned().collect();
        v.sort();
        v
    }

    pub fn source(&self, name: &str) -> Option<String> {
        self.scripts.read().get(name).map(|e| e.source.clone())
    }

    /// The load error, or the runtime error of a running instance.
    pub fn last_error(&self, name: &str) -> Option<String> {
        let map = self.scripts.read();
        let e = map.get(name)?;
        match &e.params {
            Err(msg) => Some(msg.clone()),
            Ok(_) => e.error.lock().clone(),
        }
    }

    /// A module spec for a script with its default parameter values.
    pub fn module_spec(&self, name: &str) -> ModuleSpec {
        let mut spec = ModuleSpec { kind: SCRIPT_KIND.into(), enabled: true, params: Default::default(), source: Some(name.into()) };
        if let Some(Ok(params)) = self.scripts.read().get(name).map(|e| e.params.clone()) {
            for p in params {
                spec.params.insert(p.id, p.default);
            }
        }
        spec
    }

    /// Load every `*.luau` file in `dir`. Returns (name, error) for scripts that don't load.
    pub fn load_dir(&self, dir: &Path) -> Vec<(String, String)> {
        let mut errors = Vec::new();
        for (name, source) in read_dir(dir) {
            if let Err(e) = self.set_script(&name, &source) {
                errors.push((name, e));
            }
        }
        errors
    }
}

/// Read every `*.luau` / `*.lua` file in a folder as (name, source).
pub fn read_dir(dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(String, String)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "luau" || e == "lua"))
        .filter_map(|p| Some((p.file_stem()?.to_string_lossy().into_owned(), std::fs::read_to_string(&p).ok()?)))
        .collect();
    out.sort();
    out
}

/// A file name that is safe on every OS for a script called `name`.
pub fn file_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') { c } else { '_' })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .to_string();
    if s.is_empty() {
        s = "script".into();
    }
    format!("{s}.luau")
}

/// Save a script as `<dir>/<name>.luau`. Returns the path.
pub fn save(dir: &Path, name: &str, source: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(file_name(name));
    std::fs::write(&path, source)?;
    Ok(path)
}

impl ExternalModules for ScriptLibrary {
    fn params(&self, spec: &ModuleSpec) -> Option<Vec<ParamSpec>> {
        if spec.kind != SCRIPT_KIND {
            return None;
        }
        let name = spec.source.as_deref()?;
        Some(self.scripts.read().get(name).and_then(|e| e.params.clone().ok()).unwrap_or_default())
    }

    fn create(&self, spec: &ModuleSpec) -> Option<anyhow::Result<Box<dyn Module>>> {
        if spec.kind != SCRIPT_KIND {
            return None;
        }
        let Some(name) = spec.source.as_deref() else { return Some(Err(anyhow::anyhow!("script module without a script name"))) };
        let map = self.scripts.read();
        let Some(entry) = map.get(name) else { return Some(Err(anyhow::anyhow!("there's no script called \"{name}\""))) };
        Some(ScriptModule::new(&entry.source, name, entry.error.clone()).map(|m| Box::new(m) as Box<dyn Module>))
    }

    fn name(&self, spec: &ModuleSpec) -> Option<String> {
        (spec.kind == SCRIPT_KIND).then(|| format!("Script: {}", spec.source.as_deref().unwrap_or("?")))
    }
}
