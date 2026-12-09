//! Brick-wall peak limiter (instant attack, smooth release, no lookahead).

use super::util::smoothing_coeff;
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "limiter",
    name: "Limiter",
    description: "Stop clipping and loud peaks",
    category: Category::Dynamics,
    params: || {
        vec![
            ParamSpec::float("ceiling", "Ceiling", -24.0, 0.0, -1.0, "dB"),
            ParamSpec::float("release", "Release", 1.0, 500.0, 60.0, "ms"),
        ]
    },
    create: || Box::new(Limiter { sample_rate: 48_000.0, ceiling: crate::db_to_lin(-1.0), release_ms: 60.0, release: 0.0, gain: 1.0 }),
    no_randomize: &["ceiling"],
};

pub struct Limiter {
    sample_rate: f32,
    ceiling: f32,
    release_ms: f32,
    release: f32,
    gain: f32,
}

impl Module for Limiter {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.release = smoothing_coeff(self.release_ms, sample_rate);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.ceiling = crate::db_to_lin(value),
            1 => {
                self.release_ms = value;
                self.release = smoothing_coeff(value, self.sample_rate);
            }
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let peak = s.abs();
            let needed = if peak > self.ceiling { self.ceiling / peak } else { 1.0 };
            self.gain = if needed < self.gain { needed } else { needed + (self.gain - needed) * self.release };
            // The gain alone keeps peaks at the ceiling; the clamp guards rounding.
            *s = (*s * self.gain).clamp(-self.ceiling, self.ceiling);
        }
    }

    fn reset(&mut self) {
        self.gain = 1.0;
    }
}
