//! Pitch and formant shifting.
//!
//! Characters:
//! - **Natural**: STFT phase vocoder. The spectral envelope (formants) is estimated per frame
//!   by cepstral liftering, divided out before the pitch shift and re-applied afterwards, so
//!   the voice keeps its formants. The `formant` parameter moves the envelope independently.
//! - **Classic**: a half-size phase vocoder without envelope correction: lower latency, and
//!   formants move with the pitch like an old tape/chipmunk effect; `formant` is ignored.
//!   (A time-domain granular shifter was tried first, but its crossfade phase jumps pull
//!   steady tones audibly off pitch.)
//! - **Robotic**: phase vocoder with every bin's phase pinned, giving a buzzy monotone at the
//!   frame rate.
//! - **Whisper**: phase vocoder with random phases: breathy, unvoiced speech.

use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};

use super::util::{DelayLine, Smoothed, XorShift};
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

use std::f32::consts::{PI, TAU};

pub const CHARACTERS: [&str; 4] = ["Natural", "Classic", "Robotic", "Whisper"];
const NATURAL: usize = 0;
const CLASSIC: usize = 1;
const ROBOTIC: usize = 2;
const WHISPER: usize = 3;

/// Overlap factor of the phase vocoder (FFT size / hop).
const OVERLAP: usize = 4;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "pitch",
    name: "Pitch / Formant",
    description: "Pitch and formant",
    category: Category::Pitch,
    params: || {
        vec![
            ParamSpec::float("pitch", "Pitch", -24.0, 24.0, 0.0, "st"),
            ParamSpec::float("fine", "Fine", -100.0, 100.0, 0.0, "ct"),
            ParamSpec::float("formant", "Formant", -12.0, 12.0, 0.0, "st"),
            ParamSpec::choice("character", "Character", &CHARACTERS, 0),
            ParamSpec::float("mix", "Mix", 0.0, 1.0, 1.0, ""),
        ]
    },
    create: || Box::new(PitchShift::new()),
    no_randomize: &["mix"],
};

pub struct PitchShift {
    sample_rate: f32,
    semitones: f32,
    cents: f32,
    formant: f32,
    character: usize,
    mix: Smoothed,
    vocoder: Vocoder,
    /// Smaller, lower-latency vocoder used by the Classic character.
    classic: Vocoder,
    /// Delays the dry signal by the effect's latency, so mixing doesn't comb-filter.
    dry: DelayLine,
}

impl PitchShift {
    fn new() -> Self {
        let mut p = Self {
            sample_rate: 0.0,
            semitones: 0.0,
            cents: 0.0,
            formant: 0.0,
            character: NATURAL,
            mix: Smoothed::new(1.0),
            vocoder: Vocoder::new(1024),
            classic: Vocoder::new(512),
            dry: DelayLine::new(16),
        };
        p.prepare(48_000.0, 512);
        p
    }

    fn ratio(&self) -> f32 {
        2f32.powf((self.semitones + self.cents / 100.0) / 12.0)
    }

    fn update(&mut self) {
        let ratio = self.ratio();
        self.vocoder.ratio = ratio;
        self.vocoder.formant_ratio = 2f32.powf(self.formant / 12.0);
        self.vocoder.mode = self.character;
        self.classic.ratio = ratio;
        self.classic.mode = CLASSIC;
    }
}

/// FFT size for a sample rate: about 21 ms, a power of two.
fn fft_size(sample_rate: f32) -> usize {
    if sample_rate > 64_000.0 {
        2048
    } else if sample_rate < 32_000.0 {
        512
    } else {
        1024
    }
}

impl Module for PitchShift {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        if sample_rate != self.sample_rate {
            self.sample_rate = sample_rate;
            let n = fft_size(sample_rate);
            self.vocoder = Vocoder::new(n);
            self.classic = Vocoder::new(n / 2);
            self.dry = DelayLine::new(n + 4);
        }
        self.vocoder.lifter = ((sample_rate * 0.001) as usize).max(4);
        self.mix.set_time(20.0, sample_rate);
        self.update();
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            0 => self.semitones = value,
            1 => self.cents = value,
            2 => self.formant = value,
            3 => {
                let c = (value as usize).min(CHARACTERS.len() - 1);
                if c != self.character {
                    self.character = c;
                    self.vocoder.reset();
                    self.classic.reset();
                }
            }
            4 => self.mix.set(value),
            _ => {}
        }
        self.update();
    }

    fn process(&mut self, buf: &mut [f32]) {
        let latency = self.latency();
        for s in buf {
            let x = *s;
            self.dry.push(x);
            let wet = if self.character == CLASSIC { self.classic.tick(x) } else { self.vocoder.tick(x) };
            *s = super::util::mix(self.dry.read_int(latency), wet, self.mix.next());
        }
    }

    fn reset(&mut self) {
        self.vocoder.reset();
        self.classic.reset();
        self.dry.clear();
        self.mix.snap();
    }

    fn latency(&self) -> usize {
        if self.character == CLASSIC { self.classic.latency() } else { self.vocoder.latency() }
    }
}

/// Streaming STFT phase vocoder (Bernsee-style FIFO, Hann analysis and synthesis windows).
struct Vocoder {
    n: usize,
    hop: usize,
    ratio: f32,
    formant_ratio: f32,
    mode: usize,
    /// Cepstral lifter cutoff, in samples (quefrency).
    lifter: usize,
    fft: Arc<dyn RealToComplex<f32>>,
    ifft: Arc<dyn ComplexToReal<f32>>,
    scratch_fwd: Vec<Complex32>,
    scratch_inv: Vec<Complex32>,
    window: Vec<f32>,
    in_fifo: Vec<f32>,
    out_fifo: Vec<f32>,
    accum: Vec<f32>,
    rover: usize,
    frame: Vec<f32>,
    spectrum: Vec<Complex32>,
    mag: Vec<f32>,
    freq: Vec<f32>,
    env: Vec<f32>,
    last_phase: Vec<f32>,
    sum_phase: Vec<f32>,
    syn_mag: Vec<f32>,
    syn_freq: Vec<f32>,
    rng: XorShift,
}

impl Vocoder {
    fn new(n: usize) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(n);
        let ifft = planner.plan_fft_inverse(n);
        let bins = n / 2 + 1;
        // Periodic Hann: with overlap 4, the sum of squared windows is exactly 1.5.
        let window = (0..n).map(|i| 0.5 - 0.5 * (TAU * i as f32 / n as f32).cos()).collect();
        Self {
            n,
            hop: n / OVERLAP,
            ratio: 1.0,
            formant_ratio: 1.0,
            mode: NATURAL,
            lifter: 48,
            scratch_fwd: fft.make_scratch_vec(),
            scratch_inv: ifft.make_scratch_vec(),
            fft,
            ifft,
            window,
            in_fifo: vec![0.0; n],
            out_fifo: vec![0.0; n],
            accum: vec![0.0; 2 * n],
            rover: n - n / OVERLAP,
            frame: vec![0.0; n],
            spectrum: vec![Complex32::default(); bins],
            mag: vec![0.0; bins],
            freq: vec![0.0; bins],
            env: vec![1.0; bins],
            last_phase: vec![0.0; bins],
            sum_phase: vec![0.0; bins],
            syn_mag: vec![0.0; bins],
            syn_freq: vec![0.0; bins],
            rng: XorShift::new(0x9E37_79B9),
        }
    }

    /// Samples kept in the input FIFO between frames.
    fn fifo_latency(&self) -> usize {
        self.n - self.hop
    }

    /// End-to-end delay: a frame's oldest sample comes out one hop after the frame is full.
    fn latency(&self) -> usize {
        self.n
    }

    fn reset(&mut self) {
        for v in [&mut self.in_fifo, &mut self.out_fifo, &mut self.accum, &mut self.last_phase, &mut self.sum_phase] {
            v.iter_mut().for_each(|x| *x = 0.0);
        }
        self.rover = self.fifo_latency();
    }

    fn is_identity(&self) -> bool {
        let unshifted = (self.ratio - 1.0).abs() < 1e-6;
        match self.mode {
            NATURAL => unshifted && (self.formant_ratio - 1.0).abs() < 1e-6,
            CLASSIC => unshifted,
            _ => false,
        }
    }

    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let latency = self.fifo_latency();
        self.in_fifo[self.rover] = x;
        let y = self.out_fifo[self.rover - latency];
        self.rover += 1;
        if self.rover >= self.n {
            self.rover = latency;
            self.process_frame();
        }
        y
    }

    fn process_frame(&mut self) {
        let n = self.n;
        for i in 0..n {
            self.frame[i] = self.in_fifo[i] * self.window[i];
        }
        if !self.is_identity() {
            self.transform();
        }
        // Overlap-add with the synthesis window; 1.5 is the Hann² overlap sum.
        let scale = 1.0 / 1.5;
        for i in 0..n {
            self.accum[i] += self.frame[i] * self.window[i] * scale;
        }
        self.out_fifo[..self.hop].copy_from_slice(&self.accum[..self.hop]);
        self.accum.copy_within(self.hop..self.hop + n, 0);
        self.in_fifo.copy_within(self.hop..n, 0);
    }

    /// Spectral processing of `self.frame` in place.
    fn transform(&mut self) {
        let n = self.n;
        let bins = n / 2 + 1;
        let osamp = OVERLAP as f32;
        let expected = TAU / osamp; // phase advance per hop of bin 1

        // Analysis: magnitude and true frequency (in bins) of each bin.
        let _ = self.fft.process_with_scratch(&mut self.frame, &mut self.spectrum, &mut self.scratch_fwd);
        for k in 0..bins {
            let c = self.spectrum[k];
            let phase = c.im.atan2(c.re);
            let mut delta = phase - self.last_phase[k] - k as f32 * expected;
            self.last_phase[k] = phase;
            delta -= TAU * (delta / TAU).round();
            self.mag[k] = c.norm();
            self.freq[k] = k as f32 + delta * osamp / TAU;
        }

        let natural = self.mode == NATURAL;
        if natural {
            self.estimate_envelope();
        }

        // Move bins to their new frequencies.
        self.syn_mag.iter_mut().for_each(|m| *m = 0.0);
        self.syn_freq.iter_mut().for_each(|f| *f = 0.0);
        for k in 0..bins {
            let j = (k as f32 * self.ratio).round() as usize;
            if j >= bins {
                break;
            }
            let m = if natural { self.mag[k] / self.env[k] } else { self.mag[k] };
            self.syn_mag[j] += m;
            self.syn_freq[j] = self.freq[k] * self.ratio;
        }

        // Re-apply the (shifted) envelope: formant ratio > 1 moves formants up.
        if natural {
            let fr = self.formant_ratio;
            for j in 0..bins {
                let src = j as f32 / fr;
                let i = src.floor() as usize;
                let e = if i + 1 < bins {
                    let t = src - i as f32;
                    self.env[i] + (self.env[i + 1] - self.env[i]) * t
                } else {
                    self.env[bins - 1]
                };
                self.syn_mag[j] *= e;
            }
        }

        // Synthesis.
        for j in 0..bins {
            let phase = match self.mode {
                // (-1)^j: a zero-phase pulse centred in the frame, where the window is widest.
                ROBOTIC => PI * j as f32,
                WHISPER => TAU * self.rng.next_f32(),
                _ => {
                    self.sum_phase[j] += TAU * self.syn_freq[j] / osamp;
                    self.sum_phase[j] -= TAU * (self.sum_phase[j] / TAU).floor();
                    self.sum_phase[j]
                }
            };
            let (s, c) = phase.sin_cos();
            self.spectrum[j] = Complex32::new(self.syn_mag[j] * c, self.syn_mag[j] * s);
        }
        self.spectrum[0].im = 0.0;
        self.spectrum[bins - 1].im = 0.0;
        let _ = self.ifft.process_with_scratch(&mut self.spectrum, &mut self.frame, &mut self.scratch_inv);
        let norm = 1.0 / n as f32;
        self.frame.iter_mut().for_each(|x| *x *= norm);
    }

    /// Smooth spectral envelope of `self.mag` into `self.env`, by cepstral liftering.
    /// Uses `self.spectrum`/`self.frame` as scratch.
    fn estimate_envelope(&mut self) {
        let n = self.n;
        let bins = n / 2 + 1;
        for k in 0..bins {
            self.spectrum[k] = Complex32::new((self.mag[k] + 1e-9).ln(), 0.0);
        }
        // Real cepstrum (log-magnitude is even, so the inverse real FFT suffices).
        let _ = self.ifft.process_with_scratch(&mut self.spectrum, &mut self.frame, &mut self.scratch_inv);
        let l = self.lifter.min(n / 2 - 1);
        for (i, c) in self.frame.iter_mut().enumerate() {
            if i >= l && i <= n - l {
                *c = 0.0;
            }
        }
        let _ = self.fft.process_with_scratch(&mut self.frame, &mut self.spectrum, &mut self.scratch_fwd);
        let norm = 1.0 / n as f32;
        for k in 0..bins {
            self.env[k] = (self.spectrum[k].re * norm).exp().max(1e-9);
        }
    }
}
