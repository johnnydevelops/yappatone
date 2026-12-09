//! Parametric equalizer with up to [`BANDS`] bands.
//!
//! Parameters per band `n` (1-based): `b{n}_on`, `b{n}_type`, `b{n}_freq`, `b{n}_gain`, `b{n}_q`,
//! followed by `output` (dB) and `range` (graph range, display only).

use super::biquad::{Biquad, Coeffs, FilterType};
use super::util::Smoothed;
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

pub const BANDS: usize = 8;
/// Parameters per band.
pub const PER_BAND: usize = 5;
pub const OUTPUT_PARAM: usize = BANDS * PER_BAND;
pub const RANGE_PARAM: usize = OUTPUT_PARAM + 1;

/// Default frequencies for newly added bands, spread over the voice range.
pub const DEFAULT_FREQS: [f32; BANDS] = [80.0, 200.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 12000.0];

pub const INFO: ModuleInfo = ModuleInfo {
    id: "eq",
    name: "Equalizer",
    description: "Shape the frequencies",
    category: Category::Filter,
    params,
    create: || Box::new(Equalizer::new()),
    no_randomize: &["output", "range"],
};

pub fn band_param(band: usize, field: usize) -> usize {
    band * PER_BAND + field
}

pub fn params() -> Vec<ParamSpec> {
    let mut v = Vec::with_capacity(BANDS * PER_BAND + 2);
    for (b, &freq) in DEFAULT_FREQS.iter().enumerate() {
        let n = b + 1;
        v.push(ParamSpec::toggle(&format!("b{n}_on"), &format!("Band {n}"), false));
        v.push(ParamSpec::choice(&format!("b{n}_type"), "Type", &FilterType::NAMES, 0));
        v.push(ParamSpec::log_float(&format!("b{n}_freq"), "Freq", 20.0, 20_000.0, freq, "Hz"));
        v.push(ParamSpec::float(&format!("b{n}_gain"), "Gain", -24.0, 24.0, 0.0, "dB"));
        v.push(ParamSpec::log_float(&format!("b{n}_q"), "Q", 0.1, 18.0, 1.0, ""));
    }
    v.push(ParamSpec::float("output", "Output", -24.0, 24.0, 0.0, "dB"));
    v.push(ParamSpec::choice("range", "Range", &["±12 dB", "±24 dB"], 0));
    v
}

#[derive(Debug, Clone, Copy)]
pub struct Band {
    pub on: bool,
    pub kind: FilterType,
    pub freq: f32,
    pub gain: f32,
    pub q: f32,
}

/// Read the bands out of a parameter vector (in [`params`] order).
pub fn bands_from_values(values: &[f32]) -> [Band; BANDS] {
    std::array::from_fn(|b| {
        let get = |f: usize| values.get(band_param(b, f)).copied().unwrap_or(0.0);
        Band {
            on: get(0) >= 0.5,
            kind: FilterType::from_index(get(1) as usize),
            freq: get(2).max(1.0),
            gain: get(3),
            q: get(4).max(0.01),
        }
    })
}

impl Band {
    pub fn coeffs(&self, sample_rate: f32) -> Coeffs {
        Coeffs::new(self.kind, sample_rate, self.freq, self.q, self.gain)
    }
}

/// Total response in dB of the enabled bands plus output gain, at each frequency in `freqs`.
pub fn response_db(values: &[f32], sample_rate: f32, freqs: &[f32]) -> Vec<f32> {
    let bands = bands_from_values(values);
    let out = values.get(OUTPUT_PARAM).copied().unwrap_or(0.0);
    let coeffs: Vec<Coeffs> = bands.iter().filter(|b| b.on).map(|b| b.coeffs(sample_rate)).collect();
    freqs
        .iter()
        .map(|&f| out + coeffs.iter().map(|c| c.magnitude_db(f, sample_rate)).sum::<f32>())
        .collect()
}

pub struct Equalizer {
    sample_rate: f32,
    values: Vec<f32>,
    filters: [Biquad; BANDS],
    active: [bool; BANDS],
    gain: Smoothed,
    dirty: bool,
}

impl Equalizer {
    pub fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            values: params().iter().map(|p| p.default).collect(),
            filters: [Biquad::default(); BANDS],
            active: [false; BANDS],
            gain: Smoothed::new(1.0),
            dirty: true,
        }
    }

    fn update(&mut self) {
        let bands = bands_from_values(&self.values);
        for (i, b) in bands.iter().enumerate() {
            self.active[i] = b.on;
            if b.on {
                self.filters[i].set(b.coeffs(self.sample_rate));
            }
        }
        self.gain.set(crate::db_to_lin(self.values[OUTPUT_PARAM]));
        self.dirty = false;
    }
}

impl Default for Equalizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Equalizer {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        self.gain.set_time(20.0, sample_rate);
        self.dirty = true;
    }

    fn set_param(&mut self, index: usize, value: f32) {
        if let Some(v) = self.values.get_mut(index) {
            *v = value;
            self.dirty = true;
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        if self.dirty {
            self.update();
        }
        for (f, on) in self.filters.iter_mut().zip(self.active) {
            if on {
                f.process(buf);
            }
        }
        for s in buf {
            *s *= self.gain.next();
        }
    }

    fn reset(&mut self) {
        self.filters.iter_mut().for_each(Biquad::reset);
        self.gain.snap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_by_default() {
        let values: Vec<f32> = params().iter().map(|p| p.default).collect();
        let r = response_db(&values, 48_000.0, &[100.0, 1000.0, 10_000.0]);
        assert!(r.iter().all(|v| v.abs() < 1e-3));
    }

    #[test]
    fn one_band_boost() {
        let mut values: Vec<f32> = params().iter().map(|p| p.default).collect();
        values[band_param(0, 0)] = 1.0;
        values[band_param(0, 2)] = 1000.0;
        values[band_param(0, 3)] = 6.0;
        let r = response_db(&values, 48_000.0, &[1000.0]);
        assert!((r[0] - 6.0).abs() < 0.05);
    }
}
