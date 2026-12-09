//! Echo: a feedback delay with damping.

use super::util::{DelayLine, OnePole, Smoothed};
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

const MAX_MS: f32 = 2000.0;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "delay",
    name: "Echo",
    description: "Repeats that fade away",
    category: Category::Space,
    params: || {
        vec![
            ParamSpec::float("time", "Time", 1.0, MAX_MS, 300.0, "ms"),
            ParamSpec::float("feedback", "Feedback", 0.0, 0.95, 0.4, ""),
            ParamSpec::float("damping", "Damping", 0.0, 1.0, 0.3, ""),
            ParamSpec::float("mix", "Mix", 0.0, 1.0, 0.35, ""),
        ]
    },
    create: || Box::new(Echo::new()),
    no_randomize: &[],
};

pub struct Echo {
    sample_rate: f32,
    line: DelayLine,
    time: Smoothed,
    feedback: f32,
    damp: OnePole,
    mix: Smoothed,
}

impl Echo {
    fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            line: DelayLine::new(16),
            time: Smoothed::new(300.0),
            feedback: 0.4,
            damp: OnePole::default(),
            mix: Smoothed::new(0.35),
        }
    }
}

impl Module for Echo {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.line = DelayLine::new((MAX_MS * 0.001 * sample_rate) as usize + 8);
        // Slow glide: changing the time sounds like tape speeding up, not clicks.
        self.time.set_time(80.0, sample_rate);
        self.mix.set_time(20.0, sample_rate);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.time.set(value),
            1 => self.feedback = value,
            2 => self.damp.set_coeff(value * 0.9),
            3 => self.mix.set(value),
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        let ms = 0.001 * self.sample_rate;
        for s in buf {
            let dry = *s;
            let wet = self.line.read(self.time.next() * ms - 1.0);
            self.line.push(dry + self.damp.tick(wet) * self.feedback);
            *s = super::util::mix(dry, dry + wet, self.mix.next());
        }
    }

    fn reset(&mut self) {
        self.line.clear();
        self.damp.reset();
        self.time.snap();
        self.mix.snap();
    }
}
