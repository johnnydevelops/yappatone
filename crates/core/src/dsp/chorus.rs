//! Two-voice chorus.

use super::util::{DelayLine, Smoothed};
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

const BASE_MS: f32 = 15.0;
const MAX_DEPTH_MS: f32 = 8.0;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "chorus",
    name: "Chorus",
    description: "Thicken into many voices",
    category: Category::Modulation,
    params: || {
        vec![
            ParamSpec::log_float("rate", "Rate", 0.05, 5.0, 0.8, "Hz"),
            ParamSpec::float("depth", "Depth", 0.0, 1.0, 0.5, ""),
            ParamSpec::float("feedback", "Feedback", 0.0, 0.9, 0.0, ""),
            ParamSpec::float("mix", "Mix", 0.0, 1.0, 0.5, ""),
        ]
    },
    create: || Box::new(Chorus::new()),
    no_randomize: &[],
};

pub struct Chorus {
    sample_rate: f32,
    line: DelayLine,
    rate: f32,
    depth: Smoothed,
    feedback: f32,
    mix: Smoothed,
    phase: f32,
    last: f32,
}

impl Chorus {
    fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            line: DelayLine::new(2048),
            rate: 0.8,
            depth: Smoothed::new(0.5),
            feedback: 0.0,
            mix: Smoothed::new(0.5),
            phase: 0.0,
            last: 0.0,
        }
    }
}

impl Module for Chorus {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.line = DelayLine::new(((BASE_MS + MAX_DEPTH_MS + 2.0) * 0.001 * sample_rate) as usize + 4);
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
            let depth = self.depth.next() * MAX_DEPTH_MS * 0.5;
            // Two voices, a third of a cycle apart.
            let mut wet = 0.0;
            for offset in [0.0, 1.0 / 3.0] {
                let m = (std::f32::consts::TAU * (self.phase + offset)).sin();
                wet += self.line.read((BASE_MS + depth * (1.0 + m)) * ms);
            }
            wet *= 0.5;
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
