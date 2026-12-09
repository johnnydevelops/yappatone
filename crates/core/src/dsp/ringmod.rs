//! Ring modulator: multiplies the voice by an oscillator (the classic "Dalek" sound).

use super::util::{lfo, Smoothed, LFO_SHAPES};
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "ringmod",
    name: "Ring Modulator",
    description: "Metallic, robotic tones",
    category: Category::Modulation,
    params: || {
        vec![
            ParamSpec::log_float("freq", "Frequency", 1.0, 4000.0, 30.0, "Hz"),
            ParamSpec::float("mix", "Mix", 0.0, 1.0, 1.0, ""),
            ParamSpec::choice("waveform", "Waveform", &LFO_SHAPES, 0),
        ]
    },
    create: || Box::new(RingMod { sample_rate: 48_000.0, freq: Smoothed::new(30.0), mix: Smoothed::new(1.0), shape: 0, phase: 0.0 }),
    no_randomize: &[],
};

pub struct RingMod {
    sample_rate: f32,
    freq: Smoothed,
    mix: Smoothed,
    shape: usize,
    phase: f32,
}

impl Module for RingMod {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.freq.set_time(30.0, sample_rate);
        self.mix.set_time(20.0, sample_rate);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.freq.set(value),
            1 => self.mix.set(value),
            2 => self.shape = value as usize,
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let carrier = lfo(self.phase, self.shape);
            self.phase += self.freq.next() / self.sample_rate;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            *s = super::util::mix(*s, *s * carrier, self.mix.next());
        }
    }

    fn reset(&mut self) {
        self.phase = 0.0;
        self.freq.snap();
        self.mix.snap();
    }
}
