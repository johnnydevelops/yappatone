//! Freeverb-style reverb (8 damped combs into 4 allpasses), mono.

use super::util::{DelayLine, Smoothed};
use super::{Category, Module, ModuleInfo};
use crate::params::ParamSpec;

/// Freeverb's tunings, in samples at 44.1 kHz.
const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASSES: [usize; 4] = [556, 441, 341, 225];
const MAX_PREDELAY_MS: f32 = 200.0;

pub const INFO: ModuleInfo = ModuleInfo {
    id: "reverb",
    name: "Reverb",
    description: "Rooms, halls and caves",
    category: Category::Space,
    params: || {
        vec![
            ParamSpec::float("size", "Room size", 0.0, 1.0, 0.5, ""),
            ParamSpec::float("damping", "Damping", 0.0, 1.0, 0.5, ""),
            ParamSpec::float("predelay", "Pre-delay", 0.0, MAX_PREDELAY_MS, 10.0, "ms"),
            ParamSpec::float("mix", "Mix", 0.0, 1.0, 0.3, ""),
        ]
    },
    create: || Box::new(Reverb::new()),
    no_randomize: &[],
};

struct Comb {
    buf: Vec<f32>,
    pos: usize,
    store: f32,
}

impl Comb {
    #[inline]
    fn tick(&mut self, x: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.pos];
        self.store = out + (self.store - out) * damp;
        if self.store.abs() < 1e-20 {
            self.store = 0.0;
        }
        self.buf[self.pos] = x + self.store * feedback;
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
        }
        out
    }
}

struct Allpass {
    buf: Vec<f32>,
    pos: usize,
}

impl Allpass {
    #[inline]
    fn tick(&mut self, x: f32) -> f32 {
        let delayed = self.buf[self.pos];
        let out = delayed - x;
        self.buf[self.pos] = x + delayed * 0.5;
        self.pos += 1;
        if self.pos == self.buf.len() {
            self.pos = 0;
        }
        out
    }
}

pub struct Reverb {
    sample_rate: f32,
    combs: Vec<Comb>,
    allpasses: Vec<Allpass>,
    predelay: DelayLine,
    predelay_ms: f32,
    feedback: f32,
    damp: f32,
    mix: Smoothed,
}

impl Reverb {
    fn new() -> Self {
        let mut r = Self {
            sample_rate: 0.0,
            combs: Vec::new(),
            allpasses: Vec::new(),
            predelay: DelayLine::new(16),
            predelay_ms: 10.0,
            feedback: 0.0,
            damp: 0.0,
            mix: Smoothed::new(0.3),
        };
        r.prepare(48_000.0, 512);
        r.set_param(0, 0.5);
        r.set_param(1, 0.5);
        r
    }
}

impl Module for Reverb {
    fn prepare(&mut self, sample_rate: f32, _max_block: usize) {
        if sample_rate != self.sample_rate {
            let scale = sample_rate / 44_100.0;
            let len = |n: usize| ((n as f32 * scale) as usize).max(1);
            self.combs = COMBS.iter().map(|&n| Comb { buf: vec![0.0; len(n)], pos: 0, store: 0.0 }).collect();
            self.allpasses = ALLPASSES.iter().map(|&n| Allpass { buf: vec![0.0; len(n)], pos: 0 }).collect();
            self.predelay = DelayLine::new((MAX_PREDELAY_MS * 0.001 * sample_rate) as usize + 4);
            self.sample_rate = sample_rate;
        }
        self.mix.set_time(20.0, sample_rate);
    }

    fn set_param(&mut self, index: usize, value: f32) {
        match index {
            // Freeverb's room scale/offset; keeps the feedback below 0.98.
            0 => self.feedback = 0.7 + value * 0.28,
            1 => self.damp = value * 0.4,
            2 => self.predelay_ms = value,
            3 => self.mix.set(value),
            _ => {}
        }
    }

    fn process(&mut self, buf: &mut [f32]) {
        let pre = self.predelay_ms * 0.001 * self.sample_rate;
        for s in buf {
            let dry = *s;
            self.predelay.push(dry);
            let input = self.predelay.read(pre) * 0.015;
            let mut wet = 0.0;
            for c in &mut self.combs {
                wet += c.tick(input, self.feedback, self.damp);
            }
            for a in &mut self.allpasses {
                wet = a.tick(wet);
            }
            // Freeverb's wet scale.
            wet *= 3.0;
            *s = super::util::mix(dry, wet, self.mix.next());
        }
    }

    fn reset(&mut self) {
        for c in &mut self.combs {
            c.buf.iter_mut().for_each(|x| *x = 0.0);
            c.store = 0.0;
        }
        for a in &mut self.allpasses {
            a.buf.iter_mut().for_each(|x| *x = 0.0);
        }
        self.predelay.clear();
        self.mix.snap();
    }
}
