//! Bit depth and sample rate reduction.

use super::util::Smoothed;
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "bitcrush",
    name: "Lo-Fi / Bitcrush",
    description: "Old, cheap, crunchy audio",
    category: Category::Distortion,
    params: || {
        vec![
            ParamSpec::float("bits", "Bits", 1.0, 16.0, 8.0, "bit"),
            ParamSpec::float("downsample", "Downsample", 1.0, 50.0, 4.0, "x"),
            ParamSpec::float("mix", "Mix", 0.0, 1.0, 1.0, ""),
        ]
    },
    create: || Box::new(Bitcrush { bits: 8.0, factor: 4.0, mix: Smoothed::new(1.0), held: 0.0, counter: 0.0 }),
    no_randomize: &[],
};

pub struct Bitcrush {
    bits: f32,
    factor: f32,
    mix: Smoothed,
    held: f32,
    counter: f32,
}

impl Module for Bitcrush {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.mix.set_time(20.0, sample_rate);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.bits = value,
            1 => self.factor = value.max(1.0),
            2 => self.mix.set(value),
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        // Fractional bit depths work too: the number of levels is continuous.
        let levels = 2f32.powf(self.bits - 1.0);
        for s in buf {
            let dry = *s;
            self.counter += 1.0;
            if self.counter >= self.factor {
                self.counter -= self.factor;
                self.held = (dry * levels).round() / levels;
            }
            *s = super::util::mix(dry, self.held, self.mix.next());
        }
    }

    fn reset(&mut self) {
        self.held = 0.0;
        self.counter = 0.0;
        self.mix.snap();
    }
}
