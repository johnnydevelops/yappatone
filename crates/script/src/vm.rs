//! Creating sandboxed Luau VMs with memory and time limits.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use mlua::{Lua, LuaOptions, StdLib, VmState};

/// Memory a script VM may use.
pub const MEMORY_LIMIT: usize = 64 * 1024 * 1024;

/// A deadline the interrupt handler enforces. `0` = no deadline.
#[derive(Clone)]
pub struct Deadline {
    base: Instant,
    /// Nanoseconds since `base` after which the running call is aborted.
    at: Arc<AtomicU64>,
}

impl Deadline {
    fn new() -> Self {
        Self { base: Instant::now(), at: Arc::new(AtomicU64::new(0)) }
    }

    /// Allow the next call to run for `limit`.
    pub fn arm(&self, limit: Duration) {
        let t = (self.base.elapsed() + limit).as_nanos() as u64;
        self.at.store(t.max(1), Relaxed);
    }

    /// Push the deadline back (e.g. while a script deliberately waits).
    pub fn extend(&self, by: Duration) {
        let cur = self.at.load(Relaxed);
        if cur != 0 {
            self.at.store(cur + by.as_nanos() as u64, Relaxed);
        }
    }

    pub fn disarm(&self) {
        self.at.store(0, Relaxed);
    }

    fn expired(&self) -> bool {
        let at = self.at.load(Relaxed);
        at != 0 && self.base.elapsed().as_nanos() as u64 > at
    }
}

/// A Luau VM with the safe standard libraries, a memory limit, and an interrupt that
/// aborts any call running past its [`Deadline`]. The globals are sandboxed: the standard
/// library is read-only and scripts get their own global table.
pub fn new_vm() -> mlua::Result<(Lua, Deadline)> {
    let lua = Lua::new_with(
        StdLib::MATH | StdLib::STRING | StdLib::TABLE | StdLib::UTF8 | StdLib::BIT | StdLib::BUFFER | StdLib::VECTOR,
        LuaOptions::default(),
    )?;
    lua.set_memory_limit(MEMORY_LIMIT)?;
    let deadline = Deadline::new();
    let d = deadline.clone();
    // The interrupt fires often (loop back-edges, calls), so only look at the clock now and then.
    let counter = std::cell::Cell::new(0u32);
    lua.set_interrupt(move |_| {
        let n = counter.get().wrapping_add(1);
        counter.set(n);
        if n.is_multiple_of(64) && d.expired() {
            d.disarm();
            return Err(mlua::Error::runtime("the script took too long and was stopped"));
        }
        Ok(VmState::Continue)
    });
    lua.sandbox(true)?;
    Ok((lua, deadline))
}

/// Compile without running, to report syntax errors.
pub fn check_syntax(source: &str) -> Result<(), String> {
    let (lua, _) = new_vm().map_err(|e| e.to_string())?;
    lua.load(source).set_name("=script").into_function().map(|_| ()).map_err(|e| clean_error(&e))
}

/// Make Lua errors readable in the console: drop the Rust-side traceback noise.
pub fn clean_error(e: &mlua::Error) -> String {
    let s = match e {
        mlua::Error::CallbackError { cause, .. } => return clean_error(cause),
        mlua::Error::MemoryError(_) => "the script used too much memory".to_string(),
        other => other.to_string(),
    };
    s.lines().take_while(|l| !l.starts_with("stack traceback")).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// The `dsp` helper library, written in Luau so per-sample calls stay inside the VM.
pub const DSP_PRELUDE: &str = r#"
local dsp = {}
dsp.pi = math.pi
dsp.sr = 48000

local tanh, sin, cos, sqrt, floor = math.tanh, math.sin, math.cos, math.sqrt, math.floor
local TAU = 2 * math.pi

function dsp.tanh(x) return tanh(x) end
function dsp.mix(a, b, t) return a + (b - a) * t end
function dsp.clamp(x, lo, hi)
  if x < lo then return lo elseif x > hi then return hi end
  return x
end
function dsp.db2lin(db) return 10 ^ (db / 20) end
function dsp.lin2db(x) return 20 * math.log10(math.max(math.abs(x), 1e-9)) end
function dsp.noise() return math.random() * 2 - 1 end

-- RBJ "Audio EQ Cookbook" biquad.
local Biquad = {}
Biquad.__index = Biquad

function Biquad:set(freq, q, gain)
  self.freq, self.q, self.gain = freq or self.freq, q or self.q, gain or self.gain
  local sr = dsp.sr
  local f = math.clamp(self.freq, 1, sr * 0.499)
  local w0 = TAU * f / sr
  local cw, sw = cos(w0), sin(w0)
  local alpha = sw / (2 * math.max(self.q, 0.01))
  local A = 10 ^ (self.gain / 40)
  local k = self.kind
  local b0, b1, b2, a0, a1, a2
  if k == "lowpass" then
    b0, b1, b2, a0, a1, a2 = (1 - cw) / 2, 1 - cw, (1 - cw) / 2, 1 + alpha, -2 * cw, 1 - alpha
  elseif k == "highpass" then
    b0, b1, b2, a0, a1, a2 = (1 + cw) / 2, -(1 + cw), (1 + cw) / 2, 1 + alpha, -2 * cw, 1 - alpha
  elseif k == "bandpass" then
    b0, b1, b2, a0, a1, a2 = alpha, 0, -alpha, 1 + alpha, -2 * cw, 1 - alpha
  elseif k == "notch" then
    b0, b1, b2, a0, a1, a2 = 1, -2 * cw, 1, 1 + alpha, -2 * cw, 1 - alpha
  elseif k == "lowshelf" then
    local s = 2 * sqrt(A) * alpha
    b0 = A * ((A + 1) - (A - 1) * cw + s)
    b1 = 2 * A * ((A - 1) - (A + 1) * cw)
    b2 = A * ((A + 1) - (A - 1) * cw - s)
    a0 = (A + 1) + (A - 1) * cw + s
    a1 = -2 * ((A - 1) + (A + 1) * cw)
    a2 = (A + 1) + (A - 1) * cw - s
  elseif k == "highshelf" then
    local s = 2 * sqrt(A) * alpha
    b0 = A * ((A + 1) + (A - 1) * cw + s)
    b1 = -2 * A * ((A - 1) + (A + 1) * cw)
    b2 = A * ((A + 1) + (A - 1) * cw - s)
    a0 = (A + 1) - (A - 1) * cw + s
    a1 = 2 * ((A - 1) - (A + 1) * cw)
    a2 = (A + 1) - (A - 1) * cw - s
  else -- "peak"
    b0, b1, b2, a0, a1, a2 = 1 + alpha * A, -2 * cw, 1 - alpha * A, 1 + alpha / A, -2 * cw, 1 - alpha / A
  end
  self.b0, self.b1, self.b2, self.a1, self.a2 = b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0
end

function Biquad:process(x)
  local y = self.b0 * x + self.z1
  self.z1 = self.b1 * x - self.a1 * y + self.z2
  self.z2 = self.b2 * x - self.a2 * y
  return y
end

function Biquad:reset() self.z1, self.z2 = 0, 0 end

function dsp.biquad(kind, freq, q, gain)
  local b = setmetatable({ kind = kind or "peak", freq = 1000, q = 0.707, gain = 0, z1 = 0, z2 = 0 }, Biquad)
  b:set(freq or 1000, q or 0.707, gain or 0)
  return b
end

-- Circular delay line. read(0) is the sample pushed last; fractional delays interpolate.
local Delay = {}
Delay.__index = Delay

function Delay:push(x)
  local pos = self.pos + 1
  if pos > self.size then pos = 1 end
  self.pos = pos
  self.buf[pos] = x
end

function Delay:read(d)
  local size = self.size
  d = math.clamp(d, 0, size - 2)
  local i = floor(d)
  local frac = d - i
  local a = (self.pos - i - 1) % size + 1
  local b = (self.pos - i - 2) % size + 1
  local va, vb = self.buf[a], self.buf[b]
  return va + (vb - va) * frac
end

function Delay:clear() table.clear(self.buf); for i = 1, self.size do self.buf[i] = 0 end end

function dsp.delay(max_samples)
  local size = math.max(2, floor(max_samples or 48000) + 2)
  return setmetatable({ buf = table.create(size, 0), size = size, pos = 0 }, Delay)
end

-- Sine LFO: next() returns -1..1 and advances by one sample.
local Lfo = {}
Lfo.__index = Lfo
function Lfo:next()
  local v = sin(TAU * self.phase)
  self.phase = self.phase + self.rate / dsp.sr
  if self.phase >= 1 then self.phase = self.phase - 1 end
  return v
end
function Lfo:set(rate) self.rate = rate end
function dsp.lfo(rate) return setmetatable({ phase = 0, rate = rate or 1 }, Lfo) end

return dsp
"#;
