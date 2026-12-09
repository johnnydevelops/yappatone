//! Voice effect modules.
//!
//! Every effect implements [`Module`]. Effects are described by a [`ModuleInfo`] in
//! [`REGISTRY`], which gives the UI their names and parameters and builds them.
//! All values a module needs are plain `f32` parameters, so presets, undo, randomize,
//! hotkeys and scripts can treat every effect the same way.

pub mod biquad;
pub mod denoise;
pub mod bitcrush;
pub mod chorus;
pub mod compressor;
pub mod delay;
pub mod distortion;
pub mod eq;
pub mod filter;
pub mod flanger;
pub mod gain;
pub mod gate;
pub mod limiter;
pub mod pitch;
pub mod reverb;
pub mod ringmod;
pub mod tremolo;
pub mod vibrato;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::params::ParamSpec;

/// A realtime audio effect working on mono `f32` blocks.
///
/// `process` runs on the audio thread: it must not allocate, lock or block.
/// Allocate everything in `new`/`prepare`.
pub trait Module: Send {
    /// Called before processing and whenever the sample rate or block size changes.
    fn prepare(&mut self, sample_rate: f32, max_block: usize);
    /// Set parameter `index` (as listed by the module's [`ModuleInfo::params`]).
    /// The value is already sanitized.
    fn set_param(&mut self, index: usize, value: f32);
    /// Process a block in place.
    fn process(&mut self, buf: &mut [f32]);
    /// Clear all internal state (delay lines, filters…).
    fn reset(&mut self);
    /// Latency the module adds, in samples.
    fn latency(&self) -> usize {
        0
    }
}

/// Where a module shows up in the "Add module" menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Pitch,
    Filter,
    Dynamics,
    Distortion,
    Modulation,
    Space,
    Utility,
    Script,
}

/// Static description of a built-in module kind.
pub struct ModuleInfo {
    /// Stable id used in saved presets, e.g. `"pitch"`.
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub category: Category,
    pub params: fn() -> Vec<ParamSpec>,
    pub create: fn() -> Box<dyn Module>,
    /// Parameters `randomize` should leave alone (e.g. output gain).
    pub no_randomize: &'static [&'static str],
}

/// Every built-in module kind, in menu order.
pub static REGISTRY: &[ModuleInfo] = &[
    pitch::INFO,
    eq::INFO,
    filter::INFO,
    denoise::INFO,
    gate::INFO,
    compressor::INFO,
    limiter::INFO,
    distortion::INFO,
    bitcrush::INFO,
    ringmod::INFO,
    chorus::INFO,
    flanger::INFO,
    tremolo::INFO,
    vibrato::INFO,
    delay::INFO,
    reverb::INFO,
    gain::INFO,
];

pub fn info(kind: &str) -> Option<&'static ModuleInfo> {
    REGISTRY.iter().find(|m| m.id == kind)
}

/// Builds modules that are not built in, such as Luau script modules.
pub trait ExternalModules: Send + Sync {
    /// Parameters of an external module, or `None` if this factory doesn't know it.
    fn params(&self, spec: &ModuleSpec) -> Option<Vec<ParamSpec>>;
    fn create(&self, spec: &ModuleSpec) -> Option<anyhow::Result<Box<dyn Module>>>;
    /// Display name, e.g. "Script: Fuzz".
    fn name(&self, spec: &ModuleSpec) -> Option<String>;
}

/// Looks up parameters, names and constructors for both built-in and external modules.
#[derive(Clone, Default)]
pub struct ModuleFactory {
    external: Vec<Arc<dyn ExternalModules>>,
}

impl ModuleFactory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_external(&mut self, ext: Arc<dyn ExternalModules>) {
        self.external.push(ext);
    }

    pub fn params(&self, spec: &ModuleSpec) -> Vec<ParamSpec> {
        if let Some(info) = info(&spec.kind) {
            return (info.params)();
        }
        self.external.iter().find_map(|e| e.params(spec)).unwrap_or_default()
    }

    pub fn name(&self, spec: &ModuleSpec) -> String {
        if let Some(info) = info(&spec.kind) {
            return info.name.to_string();
        }
        self.external
            .iter()
            .find_map(|e| e.name(spec))
            .unwrap_or_else(|| format!("Unknown ({})", spec.kind))
    }

    pub fn create(&self, spec: &ModuleSpec) -> anyhow::Result<Box<dyn Module>> {
        if let Some(info) = info(&spec.kind) {
            return Ok((info.create)());
        }
        self.external
            .iter()
            .find_map(|e| e.create(spec))
            .unwrap_or_else(|| Err(anyhow::anyhow!("unknown module kind `{}`", spec.kind)))
    }
}

/// A module as saved in a preset: its kind, whether it's on, and its parameter values by id.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleSpec {
    pub kind: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub params: BTreeMap<String, f32>,
    /// Extra data for external modules (e.g. a script's name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

fn yes() -> bool {
    true
}

impl ModuleSpec {
    /// A built-in module with its default parameters.
    pub fn new(kind: &str) -> Self {
        let mut spec = Self { kind: kind.into(), enabled: true, params: BTreeMap::new(), source: None };
        if let Some(info) = info(kind) {
            for p in (info.params)() {
                spec.params.insert(p.id.clone(), p.default);
            }
        }
        spec
    }

    /// Builder helper: set one parameter by id.
    pub fn with(mut self, id: &str, value: f32) -> Self {
        self.params.insert(id.into(), value);
        self
    }

    /// Values in parameter order, falling back to defaults for missing ids.
    pub fn values(&self, specs: &[ParamSpec]) -> Vec<f32> {
        specs
            .iter()
            .map(|p| p.sanitize(self.params.get(&p.id).copied().unwrap_or(p.default)))
            .collect()
    }
}

/// Small helpers shared by the effects.
pub mod util {
    /// One-pole smoothing coefficient for a time constant in milliseconds.
    pub fn smoothing_coeff(ms: f32, sample_rate: f32) -> f32 {
        if ms <= 0.0 {
            return 0.0;
        }
        (-1.0 / (ms * 0.001 * sample_rate)).exp()
    }

    /// Linear parameter smoother, to avoid zipper noise.
    #[derive(Debug, Clone, Copy)]
    pub struct Smoothed {
        pub current: f32,
        pub target: f32,
        coeff: f32,
    }

    impl Smoothed {
        pub fn new(v: f32) -> Self {
            Self { current: v, target: v, coeff: 0.999 }
        }
        pub fn set_time(&mut self, ms: f32, sample_rate: f32) {
            self.coeff = smoothing_coeff(ms, sample_rate);
        }
        pub fn set(&mut self, v: f32) {
            self.target = v;
        }
        pub fn snap(&mut self) {
            self.current = self.target;
        }
        #[inline]
        #[allow(clippy::should_implement_trait)]
        pub fn next(&mut self) -> f32 {
            self.current = self.target + (self.current - self.target) * self.coeff;
            self.current
        }
    }

    /// Fixed-size circular delay line with fractional reads.
    #[derive(Debug, Clone, Default)]
    pub struct DelayLine {
        buf: Vec<f32>,
        pos: usize,
    }

    impl DelayLine {
        pub fn new(max_samples: usize) -> Self {
            Self { buf: vec![0.0; max_samples.max(2).next_power_of_two()], pos: 0 }
        }
        pub fn len(&self) -> usize {
            self.buf.len()
        }
        pub fn is_empty(&self) -> bool {
            self.buf.is_empty()
        }
        pub fn clear(&mut self) {
            self.buf.iter_mut().for_each(|s| *s = 0.0);
        }
        #[inline]
        pub fn push(&mut self, x: f32) {
            self.pos = (self.pos + 1) & (self.buf.len() - 1);
            self.buf[self.pos] = x;
        }
        /// Sample written `delay` samples ago (0 = the last pushed), linearly interpolated.
        #[inline]
        pub fn read(&self, delay: f32) -> f32 {
            let mask = self.buf.len() - 1;
            let d = delay.clamp(0.0, (self.buf.len() - 2) as f32);
            let i = d.floor();
            let frac = d - i;
            let i = i as usize;
            let a = self.buf[(self.pos + self.buf.len() - i) & mask];
            let b = self.buf[(self.pos + self.buf.len() - i - 1) & mask];
            a + (b - a) * frac
        }
        #[inline]
        pub fn read_int(&self, delay: usize) -> f32 {
            let mask = self.buf.len() - 1;
            self.buf[(self.pos + self.buf.len() - delay.min(mask)) & mask]
        }
    }

    #[inline]
    pub fn mix(dry: f32, wet: f32, amount: f32) -> f32 {
        dry + (wet - dry) * amount
    }

    /// Tiny, allocation-free random generator for use on the audio thread.
    #[derive(Debug, Clone, Copy)]
    pub struct XorShift(u32);

    impl XorShift {
        pub fn new(seed: u32) -> Self {
            Self(seed.max(1))
        }
        #[inline]
        pub fn next_u32(&mut self) -> u32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.0 = x;
            x
        }
        /// Uniform in `[0, 1)`.
        #[inline]
        pub fn next_f32(&mut self) -> f32 {
            (self.next_u32() >> 8) as f32 / (1u32 << 24) as f32
        }
    }

    /// LFO shapes shared by the modulation effects.
    pub const LFO_SHAPES: [&str; 3] = ["Sine", "Triangle", "Square"];

    /// Evaluate an LFO at `phase` (0..1). Returns -1..1. Square is slightly softened.
    #[inline]
    pub fn lfo(phase: f32, shape: usize) -> f32 {
        let p = phase - phase.floor();
        match shape {
            1 => 1.0 - 4.0 * (p - 0.5).abs(),
            2 => ((std::f32::consts::TAU * p).sin() * 6.0).tanh(),
            _ => (std::f32::consts::TAU * p).sin(),
        }
    }

    /// First-order DC blocker.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct DcBlocker {
        x1: f32,
        y1: f32,
    }

    impl DcBlocker {
        #[inline]
        pub fn tick(&mut self, x: f32) -> f32 {
            let y = x - self.x1 + 0.995 * self.y1;
            self.x1 = x;
            self.y1 = if y.abs() < 1e-20 { 0.0 } else { y };
            self.y1
        }
        pub fn reset(&mut self) {
            *self = Self::default();
        }
    }

    /// One-pole low-pass filter.
    #[derive(Debug, Clone, Copy, Default)]
    pub struct OnePole {
        a: f32,
        z: f32,
    }

    impl OnePole {
        pub fn set_cutoff(&mut self, freq: f32, sample_rate: f32) {
            let f = freq.clamp(1.0, sample_rate * 0.49);
            self.a = (-std::f32::consts::TAU * f / sample_rate).exp();
        }
        /// Set the feedback coefficient directly (0 = no filtering).
        pub fn set_coeff(&mut self, a: f32) {
            self.a = a.clamp(0.0, 0.9999);
        }
        #[inline]
        pub fn tick(&mut self, x: f32) -> f32 {
            self.z = x + (self.z - x) * self.a;
            if self.z.abs() < 1e-20 {
                self.z = 0.0;
            }
            self.z
        }
        pub fn reset(&mut self) {
            self.z = 0.0;
        }
    }
}
