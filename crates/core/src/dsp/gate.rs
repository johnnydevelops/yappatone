//! Noise gate: silences the signal while it stays below a threshold.

use super::util::smoothing_coeff;
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "gate",
    name: "Noise Gate",
    description: "Mute background noise",
    category: Category::Dynamics,
    params: || {
        vec![
            ParamSpec::float("threshold", "Threshold", -90.0, 0.0, -50.0, "dB"),
            ParamSpec::float("attack", "Attack", 0.1, 50.0, 1.0, "ms"),
            ParamSpec::float("hold", "Hold", 0.0, 500.0, 60.0, "ms"),
            ParamSpec::float("release", "Release", 5.0, 1000.0, 120.0, "ms"),
            ParamSpec::float("range", "Range", -90.0, 0.0, -80.0, "dB"),
        ]
    },
    create: || Box::new(Gate::new()),
    no_randomize: &["threshold", "range"],
};

pub struct Gate {
    sample_rate: f32,
    threshold: f32,
    attack_ms: f32,
    hold_ms: f32,
    release_ms: f32,
    floor: f32,
    // Derived values.
    env_coeff: f32,
    attack_coeff: f32,
    release_coeff: f32,
    hold_samples: usize,
    // State.
    env: f32,
    gain: f32,
    hold_left: usize,
}

impl Gate {
    fn new() -> Self {
        let mut g = Self {
            sample_rate: 48_000.0,
            threshold: crate::db_to_lin(-50.0),
            attack_ms: 1.0,
            hold_ms: 60.0,
            release_ms: 120.0,
            floor: crate::db_to_lin(-80.0),
            env_coeff: 0.0,
            attack_coeff: 0.0,
            release_coeff: 0.0,
            hold_samples: 0,
            env: 0.0,
            gain: 0.0,
            hold_left: 0,
        };
        g.update();
        g
    }

    fn update(&mut self) {
        let sr = self.sample_rate;
        self.env_coeff = smoothing_coeff(5.0, sr);
        self.attack_coeff = smoothing_coeff(self.attack_ms, sr);
        self.release_coeff = smoothing_coeff(self.release_ms, sr);
        self.hold_samples = (self.hold_ms * 0.001 * sr) as usize;
    }
}

impl Module for Gate {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.update();
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.threshold = crate::db_to_lin(value),
            1 => self.attack_ms = value,
            2 => self.hold_ms = value,
            3 => self.release_ms = value,
            4 => self.floor = crate::db_to_lin(value),
            _ => {}
        }
        self.update();
    }

    fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let x = s.abs();
            // Peak envelope: instant rise, smooth fall.
            self.env = if x > self.env { x } else { x + (self.env - x) * self.env_coeff };
            let open = if self.env >= self.threshold {
                self.hold_left = self.hold_samples;
                true
            } else if self.hold_left > 0 {
                self.hold_left -= 1;
                true
            } else {
                false
            };
            let (target, coeff) = if open { (1.0, self.attack_coeff) } else { (self.floor, self.release_coeff) };
            self.gain = target + (self.gain - target) * coeff;
            *s *= self.gain;
        }
    }

    fn reset(&mut self) {
        self.env = 0.0;
        self.gain = self.floor;
        self.hold_left = 0;
    }
}
