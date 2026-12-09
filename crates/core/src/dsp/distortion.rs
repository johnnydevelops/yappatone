//! Waveshaping distortion with a tone control.

use super::util::{DcBlocker, OnePole, Smoothed};
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "distortion",
    name: "Distortion",
    description: "Crunch and grit",
    category: Category::Distortion,
    params: || {
        vec![
            ParamSpec::float("drive", "Drive", 0.0, 48.0, 12.0, "dB"),
            ParamSpec::log_float("tone", "Tone", 500.0, 20_000.0, 8000.0, "Hz"),
            ParamSpec::choice("mode", "Mode", &["Soft", "Hard", "Fold", "Fuzz"], 0),
            ParamSpec::float("mix", "Mix", 0.0, 1.0, 1.0, ""),
            ParamSpec::float("output", "Output", -24.0, 12.0, 0.0, "dB"),
        ]
    },
    create: || Box::new(Distortion::new()),
    no_randomize: &["output"],
};

pub struct Distortion {
    sample_rate: f32,
    drive: Smoothed,
    tone_hz: f32,
    mode: usize,
    mix: Smoothed,
    output: Smoothed,
    tone: OnePole,
    dc: DcBlocker,
}

impl Distortion {
    fn new() -> Self {
        Self {
            sample_rate: 48_000.0,
            drive: Smoothed::new(crate::db_to_lin(12.0)),
            tone_hz: 8000.0,
            mode: 0,
            mix: Smoothed::new(1.0),
            output: Smoothed::new(1.0),
            tone: OnePole::default(),
            dc: DcBlocker::default(),
        }
    }

    #[inline]
    fn shape(&self, x: f32) -> f32 {
        match self.mode {
            1 => x.clamp(-1.0, 1.0),
            2 => {
                // Wave folding: reflect back into -1..1.
                let t = (x + 1.0) * 0.25;
                let t = t - t.floor();
                4.0 * (t - 0.5).abs() - 1.0
            }
            // Asymmetric fuzz; the DC blocker removes the offset it creates.
            3 => (x + 0.4 * x * x).tanh(),
            _ => x.tanh(),
        }
    }
}

impl Module for Distortion {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.sample_rate = sample_rate;
        for s in [&mut self.drive, &mut self.mix, &mut self.output] {
            s.set_time(20.0, sample_rate);
        }
        self.tone.set_cutoff(self.tone_hz, sample_rate);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.drive.set(crate::db_to_lin(value)),
            1 => {
                self.tone_hz = value;
                self.tone.set_cutoff(value, self.sample_rate);
            }
            2 => self.mode = value as usize,
            3 => self.mix.set(value),
            4 => self.output.set(crate::db_to_lin(value)),
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        for s in buf {
            let dry = *s;
            let drive = self.drive.next();
            // Compensate the drive so louder settings don't simply get louder.
            let wet = self.shape(dry * drive) / drive.sqrt().max(1.0);
            let wet = self.dc.tick(self.tone.tick(wet));
            *s = super::util::mix(dry, wet, self.mix.next()) * self.output.next();
        }
    }

    fn reset(&mut self) {
        self.tone.reset();
        self.dc.reset();
        for s in [&mut self.drive, &mut self.mix, &mut self.output] {
            s.snap();
        }
    }
}
