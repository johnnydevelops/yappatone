//! Lock-free statistics and meters the audio thread publishes for the UI.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};

/// An `f32` stored in an `AtomicU32`.
#[derive(Default)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }
    pub fn load(&self) -> f32 {
        f32::from_bits(self.0.load(Relaxed))
    }
    pub fn store(&self, v: f32) {
        self.0.store(v.to_bits(), Relaxed)
    }
    /// Store the maximum of the current and new value (peak-hold until the UI reads it).
    pub fn max(&self, v: f32) {
        let mut cur = self.0.load(Relaxed);
        while f32::from_bits(cur) < v {
            match self.0.compare_exchange_weak(cur, v.to_bits(), Relaxed, Relaxed) {
                Ok(_) => break,
                Err(c) => cur = c,
            }
        }
    }
    /// Read and reset to zero.
    pub fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Relaxed))
    }
}

pub const MAX_ACTIVE: usize = 32;
pub const SCOPE_LEN: usize = 512;

/// Peak meters, in linear amplitude, held until read.
#[derive(Default)]
pub struct Meters {
    pub input: AtomicF32,
    pub voice: AtomicF32,
    pub sfx: AtomicF32,
    pub mic_out: AtomicF32,
    pub monitor: AtomicF32,
    pub passthrough: AtomicF32,
}

/// Ring of recent output peaks.
pub struct Scope(pub [AtomicF32; SCOPE_LEN]);

impl Default for Scope {
    fn default() -> Self {
        Self(std::array::from_fn(|_| AtomicF32::default()))
    }
}

#[derive(Default)]
pub struct Stats {
    pub running: AtomicBool,
    pub sample_rate: AtomicU32,
    /// Frames per callback of the master stream.
    pub buffer_frames: AtomicU32,
    /// Fraction of the callback's time budget spent processing (0..1+), smoothed.
    pub dsp_load: AtomicF32,
    /// Chain latency in samples.
    pub chain_latency: AtomicU32,
    /// Frames waiting in the input ring.
    pub input_fill: AtomicU32,
    /// Mic frames received (to tell "no signal" from "no device").
    pub input_frames: AtomicU64,
    pub underruns: AtomicU64,
    pub overruns: AtomicU64,
    pub meters: Meters,
    /// Keys of the sounds currently playing.
    pub active: [AtomicU64; MAX_ACTIVE],
    pub active_count: AtomicUsize,
    /// The most recently started sound that is still playing: key, position and length (frames).
    pub transport_key: AtomicU64,
    pub transport_pos: AtomicU64,
    pub transport_len: AtomicU64,
    /// Rec test: frames recorded so far; loop test: playback position.
    pub test_pos: AtomicU64,
    /// Peaks of the processed voice for the "Output" scope, written as a ring.
    pub scope: Scope,
    pub scope_pos: AtomicUsize,
    /// Rough correlation between what the monitor plays and what the mic hears (feedback guard).
    pub feedback: AtomicF32,
}

impl Stats {
    pub fn active_keys(&self) -> Vec<u64> {
        let n = self.active_count.load(Relaxed).min(MAX_ACTIVE);
        (0..n).map(|i| self.active[i].load(Relaxed)).collect()
    }

    /// The scope ring in chronological order.
    pub fn scope(&self) -> Vec<f32> {
        let pos = self.scope_pos.load(Relaxed);
        (0..SCOPE_LEN).map(|i| self.scope.0[(pos + i) % SCOPE_LEN].load()).collect()
    }
}
