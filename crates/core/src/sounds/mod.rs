//! Decoded audio for the soundboard, TTS and clips.

pub mod decode;
pub mod edit;
pub mod library;

use std::path::Path;

/// Decoded stereo audio at the engine's sample rate. Shared with the audio thread through `Arc`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SoundData {
    /// Interleaved stereo samples (L, R, L, R…).
    pub frames: Vec<f32>,
    pub sample_rate: u32,
}

impl SoundData {
    pub fn new(frames: Vec<f32>, sample_rate: u32) -> Self {
        debug_assert!(frames.len().is_multiple_of(2));
        Self { frames, sample_rate }
    }

    /// Build from interleaved samples with any channel count (mixed down / duplicated to stereo).
    pub fn from_interleaved(samples: &[f32], channels: usize, sample_rate: u32) -> Self {
        let channels = channels.max(1);
        let n = samples.len() / channels;
        let mut frames = Vec::with_capacity(n * 2);
        for f in samples.chunks_exact(channels) {
            let (l, r) = match channels {
                1 => (f[0], f[0]),
                _ => (f[0], f[1]),
            };
            frames.push(l);
            frames.push(r);
        }
        Self { frames, sample_rate }
    }

    pub fn len_frames(&self) -> usize {
        self.frames.len() / 2
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn duration_secs(&self) -> f32 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.len_frames() as f32 / self.sample_rate as f32
        }
    }

    /// Absolute peak per bucket over the whole sound, for waveform thumbnails.
    pub fn peaks(&self, buckets: usize) -> Vec<f32> {
        peaks_of(&self.frames, 2, 0, self.len_frames(), buckets)
    }

    /// Peaks over a range of frames.
    pub fn peaks_range(&self, start: usize, end: usize, buckets: usize) -> Vec<f32> {
        peaks_of(&self.frames, 2, start, end.min(self.len_frames()), buckets)
    }

    pub fn peak(&self) -> f32 {
        self.frames.iter().fold(0.0f32, |m, s| m.max(s.abs()))
    }

    /// Integrated loudness (EBU R128) in LUFS, or `None` for silence / very short sounds.
    pub fn loudness_lufs(&self) -> Option<f32> {
        if self.is_empty() || self.sample_rate == 0 {
            return None;
        }
        let mut meter = ebur128::EbuR128::new(2, self.sample_rate, ebur128::Mode::I).ok()?;
        meter.add_frames_f32(&self.frames).ok()?;
        // Sounds shorter than one 400 ms gating block report -inf; pad them with silence.
        let min = (self.sample_rate as usize * 2 / 5) * 2;
        if self.frames.len() < min {
            meter.add_frames_f32(&vec![0.0; min - self.frames.len()]).ok()?;
        }
        let l = meter.loudness_global().ok()?;
        l.is_finite().then_some(l as f32)
    }

    /// Mono mixdown.
    pub fn mono(&self) -> Vec<f32> {
        self.frames.as_chunks::<2>().0.iter().map(|f| 0.5 * (f[0] + f[1])).collect()
    }

    /// Resample to `rate` (high quality, offline).
    pub fn resampled(&self, rate: u32) -> anyhow::Result<SoundData> {
        if rate == self.sample_rate || self.is_empty() {
            return Ok(SoundData { frames: self.frames.clone(), sample_rate: rate });
        }
        let frames = decode::resample_interleaved(&self.frames, 2, self.sample_rate, rate)?;
        Ok(SoundData { frames, sample_rate: rate })
    }

    /// Write a 16-bit stereo WAV.
    pub fn write_wav(&self, path: &Path) -> anyhow::Result<()> {
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: self.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(path, spec)?;
        for &s in &self.frames {
            w.write_sample((s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16)?;
        }
        w.finalize()?;
        Ok(())
    }
}

fn peaks_of(samples: &[f32], channels: usize, start: usize, end: usize, buckets: usize) -> Vec<f32> {
    let buckets = buckets.max(1);
    let mut out = vec![0.0f32; buckets];
    if end <= start {
        return out;
    }
    let len = end - start;
    for (b, slot) in out.iter_mut().enumerate() {
        let s = start + b * len / buckets;
        let e = (start + (b + 1) * len / buckets).max(s + 1).min(end);
        let mut m = 0.0f32;
        for f in s..e {
            for c in 0..channels {
                m = m.max(samples[f * channels + c].abs());
            }
        }
        *slot = m;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, secs: f32, rate: u32, amp: f32) -> SoundData {
        let n = (secs * rate as f32) as usize;
        let mono: Vec<f32> = (0..n).map(|i| amp * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin()).collect();
        SoundData::from_interleaved(&mono, 1, rate)
    }

    #[test]
    fn peaks_and_loudness() {
        let s = sine(1000.0, 2.0, 48_000, 0.5);
        let p = s.peaks(10);
        assert!(p.iter().all(|&v| (v - 0.5).abs() < 0.01));
        // A 0.5 amplitude 1 kHz stereo sine is about -6 dBFS per channel → ≈ -6 LUFS + 3 dB stereo sum ≈ -6.0.
        let l = s.loudness_lufs().unwrap();
        assert!((-10.0..-2.0).contains(&l), "{l}");
    }

    #[test]
    fn wav_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.wav");
        let s = sine(440.0, 0.25, 44_100, 0.5);
        s.write_wav(&path).unwrap();
        let back = decode::decode_file(&path, None).unwrap();
        assert_eq!(back.data.sample_rate, 44_100);
        assert_eq!(back.data.len_frames(), s.len_frames());
        assert!((back.data.frames[100] - s.frames[100]).abs() < 1e-3);
    }

    #[test]
    fn resample_handles_exact_chunk_multiples() {
        // Lengths that are whole multiples of the resampler's chunk used to fail.
        for frames in [1024usize, 2048, 4096, 1023, 1] {
            let s = SoundData::new(vec![0.1; frames * 2], 44_100);
            let r = s.resampled(48_000).unwrap_or_else(|e| panic!("{frames} frames: {e}"));
            let expected = frames * 48_000 / 44_100;
            assert!((r.len_frames() as i64 - expected as i64).abs() <= 2, "{frames}: {}", r.len_frames());
        }
    }

    #[test]
    fn resample_keeps_duration() {
        let s = sine(440.0, 1.0, 44_100, 0.5);
        let r = s.resampled(48_000).unwrap();
        assert!((r.len_frames() as i64 - 48_000).abs() < 50, "{}", r.len_frames());
        assert!(r.peak() > 0.45 && r.peak() < 0.55);
    }
}
