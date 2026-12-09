//! Resonant filter (low/high/band pass, notch) with optional 24 dB/oct slope.

use super::biquad::{Biquad, Coeffs, FilterType};
use super::util::Smoothed;
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

const TYPES: [FilterType; 4] = [FilterType::LowPass, FilterType::HighPass, FilterType::BandPass, FilterType::Notch];
/// Coefficients are recomputed at most this often while the cutoff glides.
const SUB_BLOCK: usize = 32;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "filter",
    name: "Filter",
    description: "Cut lows or highs",
    category: Category::Filter,
    params: || {
        vec![
            ParamSpec::choice("type", "Type", &["Low pass", "High pass", "Band pass", "Notch"], 0),
            ParamSpec::log_float("freq", "Cutoff", 20.0, 20_000.0, 1000.0, "Hz"),
            ParamSpec::log_float("resonance", "Resonance", 0.1, 18.0, 0.707, ""),
            ParamSpec::choice("slope", "Slope", &["12 dB/oct", "24 dB/oct"], 0),
        ]
    },
    create: || Box::new(Filter::new()),
    no_randomize: &[],
};

pub struct Filter {
    sample_rate: f32,
    kind: FilterType,
    /// Cutoff smoothed in the log domain so sweeps sound even.
    log_freq: Smoothed,
    q: f32,
    steep: bool,
    stages: [Biquad; 2],
    dirty: bool,
}

impl Filter {
    fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            kind: FilterType::LowPass,
            log_freq: Smoothed::new(1000f32.ln()),
            q: 0.707,
            steep: false,
            stages: [Biquad::default(); 2],
            dirty: true,
        }
    }

    fn update(&mut self, freq: f32) {
        let c = Coeffs::new(self.kind, self.sample_rate, freq, self.q, 0.0);
        self.stages[0].set(c);
        self.stages[1].set(c);
    }
}

impl Module for Filter {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.log_freq.set_time(30.0 / SUB_BLOCK as f32, sample_rate);
        self.dirty = true;
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.kind = TYPES[(value as usize).min(TYPES.len() - 1)],
            1 => self.log_freq.set(value.max(1.0).ln()),
            2 => self.q = value,
            3 => self.steep = value >= 0.5,
            _ => {}
        }
        self.dirty = true;
    }

    fn process(&mut self, buf: &mut [f32]) {
        for chunk in buf.chunks_mut(SUB_BLOCK) {
            let gliding = (self.log_freq.current - self.log_freq.target).abs() > 1e-4;
            if gliding || self.dirty {
                // One smoother step per sub-block (time constant is scaled accordingly).
                let f = if gliding { self.log_freq.next() } else { self.log_freq.target };
                self.update(f.exp());
                self.dirty = false;
            }
            self.stages[0].process(chunk);
            if self.steep {
                self.stages[1].process(chunk);
            }
        }
    }

    fn reset(&mut self) {
        self.stages.iter_mut().for_each(Biquad::reset);
        self.log_freq.snap();
        self.dirty = true;
    }
}
