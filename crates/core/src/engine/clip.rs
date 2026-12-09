//! "Save last 30 s": a ring of what the virtual mic sent.

use std::sync::Arc;

use parking_lot::Mutex;

use crate::sounds::SoundData;

pub struct ClipRing {
    /// Interleaved stereo.
    buf: Vec<f32>,
    pos: usize,
    filled: usize,
}

pub type SharedClip = Arc<Mutex<ClipRing>>;

impl ClipRing {
    pub fn new(frames: usize) -> Self {
        Self { buf: vec![0.0; frames.max(1) * 2], pos: 0, filled: 0 }
    }

    /// Append interleaved stereo samples (audio thread).
    pub fn write(&mut self, stereo: &[f32]) {
        let len = self.buf.len();
        let mut src = stereo;
        while !src.is_empty() {
            let n = src.len().min(len - self.pos);
            self.buf[self.pos..self.pos + n].copy_from_slice(&src[..n]);
            self.pos = (self.pos + n) % len;
            self.filled = (self.filled + n).min(len);
            src = &src[n..];
        }
    }

    /// Everything recorded, oldest first.
    pub fn snapshot(&self, rate: u32) -> SoundData {
        let len = self.buf.len();
        let mut out = Vec::with_capacity(self.filled);
        let start = (self.pos + len - self.filled) % len;
        for i in 0..self.filled {
            out.push(self.buf[(start + i) % len]);
        }
        SoundData::new(out, rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_latest() {
        let mut r = ClipRing::new(4);
        r.write(&[1.0, 1.0, 2.0, 2.0]);
        assert_eq!(r.snapshot(1).frames, vec![1.0, 1.0, 2.0, 2.0]);
        r.write(&[3.0, 3.0, 4.0, 4.0, 5.0, 5.0, 6.0, 6.0]);
        assert_eq!(r.snapshot(1).frames, vec![3.0, 3.0, 4.0, 4.0, 5.0, 5.0, 6.0, 6.0]);
    }
}
