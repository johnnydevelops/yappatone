//! Simple gain and stereo-free utility module.

use super::util::Smoothed;
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "gain",
    name: "Gain",
    description: "Make it louder or quieter",
    category: Category::Utility,
    params: || {
        vec![
            ParamSpec::float("gain", "Gain", -36.0, 24.0, 0.0, "dB"),
            ParamSpec::toggle("invert", "Invert", false),
        ]
    },
    create: || Box::new(Gain { gain: Smoothed::new(1.0), db: 0.0, invert: false }),
    no_randomize: &["gain"],
};

pub struct Gain {
    gain: Smoothed,
    db: f32,
    invert: bool,
}

impl Gain {
    fn target(&self) -> f32 {
        crate::db_to_lin(self.db) * if self.invert { -1.0 } else { 1.0 }
    }
}

impl Module for Gain {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.gain.set_time(20.0, sample_rate);
    }
    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.db = value,
            1 => self.invert = value >= 0.5,
            _ => {}
        }
        self.gain.set(self.target());
    }
    fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            *s *= self.gain.next();
        }
    }
    fn reset(&mut self) {
        self.gain.snap();
    }
}
