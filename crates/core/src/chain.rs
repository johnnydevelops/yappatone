//! A chain of effect modules: the saved form ([`ChainSpec`]) and the realtime form ([`Chain`]).

use serde::{Deserialize, Serialize};

use crate::dsp::{Module, ModuleFactory, ModuleSpec};
use crate::params::ParamSpec;

/// A saved chain of modules: a voice preset, or the pre/post-processing chains.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ChainSpec {
    pub name: String,
    #[serde(default)]
    pub modules: Vec<ModuleSpec>,
}

impl ChainSpec {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), modules: Vec::new() }
    }

    pub fn with(mut self, module: ModuleSpec) -> Self {
        self.modules.push(module);
        self
    }
}

struct Slot {
    module: Box<dyn Module>,
    enabled: bool,
    specs: Vec<ParamSpec>,
}

/// The realtime form of a [`ChainSpec`]. Built off the audio thread, then sent to it.
pub struct Chain {
    slots: Vec<Slot>,
    max_block: usize,
}

impl Chain {
    pub fn empty() -> Self {
        Self { slots: Vec::new(), max_block: 1024 }
    }

    /// Build a chain. Modules that fail to build are replaced by a pass-through and
    /// their errors returned, so one broken script doesn't silence the whole voice.
    pub fn build(spec: &ChainSpec, factory: &ModuleFactory, sample_rate: f32, max_block: usize) -> (Self, Vec<String>) {
        let mut errors = Vec::new();
        let mut slots = Vec::with_capacity(spec.modules.len());
        for m in &spec.modules {
            let specs = factory.params(m);
            let (module, enabled): (Box<dyn Module>, bool) = match factory.create(m) {
                Ok(module) => (module, m.enabled),
                Err(e) => {
                    errors.push(format!("{}: {e:#}", factory.name(m)));
                    (Box::new(PassThrough), false)
                }
            };
            let mut slot = Slot { module, enabled, specs };
            slot.module.prepare(sample_rate, max_block);
            for (i, v) in m.values(&slot.specs).into_iter().enumerate() {
                slot.module.set_param(i, v);
            }
            slot.module.reset();
            slots.push(slot);
        }
        (Self { slots, max_block: max_block.max(1) }, errors)
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Set a parameter of module `module`. Safe to call on the audio thread.
    pub fn set_param(&mut self, module: usize, param: usize, value: f32) {
        if let Some(slot) = self.slots.get_mut(module)
            && let Some(spec) = slot.specs.get(param) {
                let v = spec.sanitize(value);
                slot.module.set_param(param, v);
            }
    }

    pub fn set_enabled(&mut self, module: usize, enabled: bool) {
        if let Some(slot) = self.slots.get_mut(module) {
            if slot.enabled != enabled {
                slot.module.reset();
            }
            slot.enabled = enabled;
        }
    }

    pub fn process(&mut self, buf: &mut [f32]) {
        for chunk in buf.chunks_mut(self.max_block) {
            for slot in &mut self.slots {
                if slot.enabled {
                    slot.module.process(chunk);
                }
            }
        }
        // Never let NaN/inf escape into the user's ears or the call.
        for s in buf.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            }
        }
    }

    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            slot.module.reset();
        }
    }

    /// Total latency in samples of the enabled modules.
    pub fn latency(&self) -> usize {
        self.slots.iter().filter(|s| s.enabled).map(|s| s.module.latency()).sum()
    }

    /// Latency of one module, in samples.
    pub fn module_latency(&self, module: usize) -> usize {
        self.slots.get(module).map(|s| s.module.latency()).unwrap_or(0)
    }
}

struct PassThrough;

impl Module for PassThrough {
    fn prepare(&mut self, _: f32, _: usize) {}
    fn set_param(&mut self, _: usize, _: f32) {}
    fn process(&mut self, _: &mut [f32]) {}
    fn reset(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serde_round_trip() {
        let spec = ChainSpec::new("Test").with(ModuleSpec::new("gain").with("gain", -6.0)).with(ModuleSpec::new("eq"));
        let json = serde_json::to_string(&spec).unwrap();
        let back: ChainSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(spec, back);
    }

    #[test]
    fn gain_chain_processes() {
        let spec = ChainSpec::new("Test").with(ModuleSpec::new("gain").with("gain", -6.0206));
        let (mut chain, errors) = Chain::build(&spec, &ModuleFactory::new(), 48_000.0, 256);
        assert!(errors.is_empty());
        chain.reset();
        let mut buf = vec![1.0f32; 1000];
        chain.process(&mut buf);
        assert!((buf[999] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn unknown_module_is_bypassed() {
        let spec = ChainSpec::new("Test").with(ModuleSpec { kind: "nope".into(), ..ModuleSpec::new("gain") });
        let (mut chain, errors) = Chain::build(&spec, &ModuleFactory::new(), 48_000.0, 256);
        assert_eq!(errors.len(), 1);
        let mut buf = vec![0.3f32; 10];
        chain.process(&mut buf);
        assert_eq!(buf[0], 0.3);
    }
}
