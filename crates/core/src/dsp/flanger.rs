//! Flanger: a short modulated delay with feedback.

use super::util::{DelayLine, Smoothed};
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

const MIN_MS: f32 = 0.1;
const MAX_MS: f32 = 5.0;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "flanger",
    name: "Flanger",
    description: "Jet-plane swoosh",
    category: Category::Modulation,
    params: || {
        vec![
            ParamSpec::log_float("rate", "Rate", 0.05, 5.0, 0.25, "Hz"),
            ParamSpec::float("depth", "Depth", 0.0, 1.0, 0.7, ""),
            ParamSpec::float("feedback", "Feedback", -0.95, 0.95, 0.5, ""),
            ParamSpec::float("mix", "Mix", 0.0, 1.0, 0.5, ""),
        ]
    },
    create: || Box::new(Flanger::new()),
    no_randomize: &[],
};

pub struct Flanger {
    sample_rate: f32,
    line: DelayLine,
    rate: f32,
    depth: Smoothed,
    feedback: f32,
    mix: Smoothed,
    phase: f32,
    last: f32,
}

impl Flanger {
    fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            line: DelayLine::new(512),
            rate: 0.25,
            depth: Smoothed::new(0.7),
            feedback: 0.5,
            mix: Smoothed::new(0.5),
            phase: 0.0,
            last: 0.0,
        }
    }
}

impl Module for Flanger {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.line = DelayLine::new(((MAX_MS + 1.0) * 0.001 * sample_rate) as usize + 4);
        self.depth.set_time(50.0, sample_rate);
        self.mix.set_time(20.0, sample_rate);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.rate = value,
            1 => self.depth.set(value),
            2 => self.feedback = value,
            3 => self.mix.set(value),
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        let ms = 0.001 * self.sample_rate;
        for s in buf {
            let dry = *s;
            self.line.push(dry + self.last * self.feedback);
            let m = 0.5 + 0.5 * (std::f32::consts::TAU * self.phase).sin();
            let delay_ms = MIN_MS + (MAX_MS - MIN_MS) * self.depth.next() * m;
            let wet = self.line.read(delay_ms * ms);
            self.last = wet;
            self.phase += self.rate / self.sample_rate;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            *s = super::util::mix(dry, wet, self.mix.next());
        }
    }

    fn reset(&mut self) {
        self.line.clear();
        self.last = 0.0;
        self.depth.snap();
        self.mix.snap();
    }
}
