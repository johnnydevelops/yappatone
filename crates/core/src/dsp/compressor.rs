//! Feed-forward compressor with a soft knee.

use super::util::smoothing_coeff;
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "compressor",
    name: "Compressor",
    description: "Even out loud and quiet parts",
    category: Category::Dynamics,
    params: || {
        vec![
            ParamSpec::float("threshold", "Threshold", -60.0, 0.0, -18.0, "dB"),
            ParamSpec::float("ratio", "Ratio", 1.0, 20.0, 4.0, ":1"),
            ParamSpec::float("attack", "Attack", 0.1, 100.0, 5.0, "ms"),
            ParamSpec::float("release", "Release", 10.0, 1000.0, 120.0, "ms"),
            ParamSpec::float("knee", "Knee", 0.0, 24.0, 6.0, "dB"),
            ParamSpec::float("makeup", "Makeup", 0.0, 24.0, 0.0, "dB"),
        ]
    },
    create: || Box::new(Compressor::new()),
    no_randomize: &["makeup"],
};

pub struct Compressor {
    sample_rate: f32,
    threshold: f32,
    ratio: f32,
    attack_ms: f32,
    release_ms: f32,
    knee: f32,
    makeup: f32,
    attack_coeff: f32,
    release_coeff: f32,
    /// Current gain reduction in dB (<= 0).
    reduction: f32,
}

impl Compressor {
    fn new() -> Self {
        let mut c = Self {
            sample_rate: 48_000.0,
            threshold: -18.0,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 120.0,
            knee: 6.0,
            makeup: 1.0,
            attack_coeff: 0.0,
            release_coeff: 0.0,
            reduction: 0.0,
        };
        c.update();
        c
    }

    fn update(&mut self) {
        self.attack_coeff = smoothing_coeff(self.attack_ms, self.sample_rate);
        self.release_coeff = smoothing_coeff(self.release_ms, self.sample_rate);
    }

    /// Static gain computer: desired gain change (dB, <= 0) for an input level in dB.
    fn gain_db(&self, level: f32) -> f32 {
        let over = level - self.threshold;
        let slope = 1.0 / self.ratio - 1.0;
        if self.knee > 0.0 && over.abs() <= self.knee * 0.5 {
            slope * (over + self.knee * 0.5).powi(2) / (2.0 * self.knee)
        } else if over > 0.0 {
            slope * over
        } else {
            0.0
        }
    }
}

impl Module for Compressor {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.update();
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.threshold = value,
            1 => self.ratio = value.max(1.0),
            2 => self.attack_ms = value,
            3 => self.release_ms = value,
            4 => self.knee = value,
            5 => self.makeup = crate::db_to_lin(value),
            _ => {}
        }
        self.update();
    }

    fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let level = crate::lin_to_db(s.abs());
            let target = self.gain_db(level);
            // Attack when more reduction is needed, release otherwise.
            let coeff = if target < self.reduction { self.attack_coeff } else { self.release_coeff };
            self.reduction = target + (self.reduction - target) * coeff;
            *s *= crate::db_to_lin(self.reduction) * self.makeup;
        }
    }

    fn reset(&mut self) {
        self.reduction = 0.0;
    }
}
