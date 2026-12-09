//! Noise suppression with RNNoise (the `nnnoiseless` port): a small neural network trained to
//! keep speech and drop fans, keyboards, hum and room noise.
//!
//! RNNoise works on 10 ms frames at 48 kHz, so this module adds 10 ms of latency. At other
//! sample rates it passes audio through unchanged.

use nnnoiseless::DenoiseState;

use super::util::Smoothed;
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

const FRAME: usize = DenoiseState::FRAME_SIZE;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "denoise",
    name: "Noise Suppression",
    description: "Removes background noise (RNNoise)",
    category: Category::Dynamics,
    params: || {
        vec![
            ParamSpec::float("amount", "Amount", 0.0, 1.0, 1.0, ""),
            // Below this voice probability the output is turned down further, which also
            // removes the faint "watery" leftovers between words.
            ParamSpec::float("gate", "Voice gate", 0.0, 0.95, 0.0, ""),
            ParamSpec::float("gate_range", "Gate depth", -60.0, 0.0, -30.0, "dB"),
        ]
    },
    create: || Box::new(Denoise::new()),
    no_randomize: &["amount", "gate", "gate_range"],
};

pub struct Denoise {
    state: Box<DenoiseState<'static>>,
    active: bool,
    amount: f32,
    gate: f32,
    gate_floor: f32,
    gain: Smoothed,
    input: [f32; FRAME],
    dry: [f32; FRAME],
    output: [f32; FRAME],
    scratch: [f32; FRAME],
    pos: usize,
    first: bool,
}

impl Denoise {
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            active: true,
            amount: 1.0,
            gate: 0.0,
            gate_floor: crate::db_to_lin(-30.0),
            gain: Smoothed::new(1.0),
            input: [0.0; FRAME],
            dry: [0.0; FRAME],
            output: [0.0; FRAME],
            scratch: [0.0; FRAME],
            pos: 0,
            first: true,
        }
    }

    fn run_frame(&mut self) {
        // RNNoise expects 16-bit-range samples.
        for (s, x) in self.scratch.iter_mut().zip(&self.input) {
            *s = x * 32768.0;
        }
        let vad = self.state.process_frame(&mut self.output, &self.scratch);
        if self.first {
            // The first frame has fade-in artifacts.
            self.output.fill(0.0);
            self.first = false;
        }
        self.gain.set(if self.gate > 0.0 && vad < self.gate { self.gate_floor } else { 1.0 });
        self.dry.copy_from_slice(&self.input);
        for (o, d) in self.output.iter_mut().zip(&self.dry) {
            let wet = *o / 32768.0;
            *o = d + (wet - d) * self.amount;
        }
    }
}

impl Default for Denoise {
    fn default() -> Self {
        Self::new()
    }
}

impl Module for Denoise {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        self.active = (sample_rate - 48_000.0).abs() < 1.0;
        self.gain.set_time(30.0, sample_rate);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.amount = value,
            1 => self.gate = value,
            2 => self.gate_floor = crate::db_to_lin(value),
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        if !self.active {
            return;
        }
        for s in buf.iter_mut() {
            self.input[self.pos] = *s;
            *s = self.output[self.pos] * self.gain.next();
            self.pos += 1;
            if self.pos == FRAME {
                self.pos = 0;
                self.run_frame();
            }
        }
    }

    fn reset(&mut self) {
        self.state = DenoiseState::new();
        self.input.fill(0.0);
        self.output.fill(0.0);
        self.pos = 0;
        self.first = true;
        self.gain.snap();
    }

    fn latency(&self) -> usize {
        if self.active { FRAME } else { 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn removes_steady_noise() {
        let mut d = Denoise::new();
        d.prepare(48_000.0, 512);
        let mut seed = 1u32;
        let mut noise: Vec<f32> = (0..48_000 * 2)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed as f32 / u32::MAX as f32 - 0.5) * 0.1
            })
            .collect();
        let before = rms(&noise[48_000..]);
        for chunk in noise.chunks_mut(256) {
            d.process(chunk);
        }
        let after = rms(&noise[48_000..]);
        assert!(after < before * 0.3, "noise {before} -> {after}");
    }

    #[test]
    fn amount_zero_is_delayed_passthrough() {
        let mut d = Denoise::new();
        d.prepare(48_000.0, 512);
        d.set_param(0, 0.0);
        let input: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.01).sin() * 0.3).collect();
        let mut buf = input.clone();
        d.process(&mut buf);
        // Skip the muted first frame.
        for i in 2 * FRAME..4800 {
            assert!((buf[i] - input[i - FRAME]).abs() < 1e-5);
        }
        assert_eq!(d.latency(), FRAME);
    }
}
