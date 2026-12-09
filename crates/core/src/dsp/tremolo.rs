//! Tremolo: rhythmic volume modulation.

use super::util::{lfo, Smoothed, LFO_SHAPES};
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "tremolo",
    name: "Tremolo",
    description: "Wobbling volume",
    category: Category::Modulation,
    params: || {
        vec![
            ParamSpec::log_float("rate", "Rate", 0.1, 20.0, 5.0, "Hz"),
            ParamSpec::float("depth", "Depth", 0.0, 1.0, 0.5, ""),
            ParamSpec::choice("shape", "Shape", &LFO_SHAPES, 0),
        ]
    },
    create: || Box::new(Tremolo { sample_rate: 48_000.0, rate: 5.0, depth: Smoothed::new(0.5), shape: 0, phase: 0.0 }),
    no_randomize: &[],
};

pub struct Tremolo {
    sample_rate: f32,
    rate: f32,
    depth: Smoothed,
    shape: usize,
    phase: f32,
}

impl Module for Tremolo {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.depth.set_time(20.0, sample_rate);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.rate = value,
            1 => self.depth.set(value),
            2 => self.shape = value as usize,
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let m = 0.5 + 0.5 * lfo(self.phase, self.shape);
            *s *= 1.0 - self.depth.next() * m;
            self.phase += self.rate / self.sample_rate;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
        }
    }

    fn reset(&mut self) {
        self.phase = 0.0;
        self.depth.snap();
    }
}
