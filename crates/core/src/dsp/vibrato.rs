//! Vibrato: pitch wobble from a modulated delay.
//!
//! A sinusoidally modulated delay `d(t) = D0 + A·sin(ωt)` changes pitch by the factor
//! `1 − d'(t)`, whose peak deviation is `A·ω`. We pick `A` so that peak equals the requested
//! depth in cents, and `D0 = A + 2` so the delay never goes negative.

use super::util::DelayLine;
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

/// Longest delay the module will ever need (slowest rate, deepest setting), in seconds.
const MAX_DELAY_S: f32 = 0.25;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "vibrato",
    name: "Vibrato",
    description: "Wavering pitch",
    category: Category::Modulation,
    params: || {
        vec![
            ParamSpec::log_float("rate", "Rate", 0.5, 12.0, 5.0, "Hz"),
            ParamSpec::float("depth", "Depth", 0.0, 200.0, 30.0, "ct"),
        ]
    },
    create: || Box::new(Vibrato { sample_rate: 48_000.0, line: DelayLine::new(16), rate: 5.0, cents: 30.0, amp: 0.0, phase: 0.0 }),
    no_randomize: &[],
};

pub struct Vibrato {
    sample_rate: f32,
    line: DelayLine,
    rate: f32,
    cents: f32,
    /// Modulation amplitude `A`, in samples.
    amp: f32,
    phase: f32,
}

impl Vibrato {
    fn update(&mut self) {
        let omega = std::f32::consts::TAU * self.rate / self.sample_rate;
        let ratio = 2f32.powf(self.cents / 1200.0) - 1.0;
        let max_amp = MAX_DELAY_S * self.sample_rate * 0.5 - 4.0;
        self.amp = (ratio / omega).min(max_amp);
    }
}

impl Module for Vibrato {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.line = DelayLine::new((MAX_DELAY_S * sample_rate) as usize + 8);
        self.update();
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.rate = value,
            1 => self.cents = value,
            _ => {}
        }
        self.update();
    }

    fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            self.line.push(*s);
            let d = self.amp + 2.0 + self.amp * (std::f32::consts::TAU * self.phase).sin();
            *s = self.line.read(d);
            self.phase += self.rate / self.sample_rate;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
        }
    }

    fn reset(&mut self) {
        self.line.clear();
        self.phase = 0.0;
    }

    fn latency(&self) -> usize {
        (self.amp + 2.0) as usize
    }
}
