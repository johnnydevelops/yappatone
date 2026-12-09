//! Decoding audio files with symphonia and resampling with rubato.

use std::fs::File;
use std::io::Cursor;
use std::path::Path;

use anyhow::{Context, anyhow};
use rubato::{FftFixedIn, Resampler};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::SoundData;

/// File extensions the soundboard accepts.
pub const EXTENSIONS: &[&str] = &["wav", "mp3", "ogg", "oga", "flac", "m4a", "aac", "opus", "aiff", "aif", "webm", "mka", "mkv", "mp4", "caf"];

/// Audio-only formats, for synced folders (video containers are left out there).
pub const AUDIO_EXTENSIONS: &[&str] = &["wav", "mp3", "ogg", "oga", "flac", "m4a", "aac", "opus", "aiff", "aif", "caf"];

/// Duration and codec from the file's headers, without decoding (fast, even for huge files).
pub fn probe(path: &Path) -> anyhow::Result<(Option<f32>, String)> {
    let file = File::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase());
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = &ext {
        hint.with_extension(e);
    }
    let probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())?;
    let track = probed.format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or_else(|| anyhow!("no audio track"))?;
    let p = &track.codec_params;
    let duration = match (p.n_frames, p.sample_rate) {
        (Some(n), Some(r)) if r > 0 => Some(n as f32 / r as f32),
        _ => None,
    };
    let codec = symphonia::default::get_codecs()
        .get_codec(p.codec)
        .map(|d| friendly_codec(d.short_name, ext.as_deref()))
        .unwrap_or_else(|| ext.unwrap_or_default());
    Ok((duration, codec))
}

/// A decoded file plus what it was.
#[derive(Debug, Clone)]
pub struct Decoded {
    pub data: SoundData,
    /// Codec/container name, e.g. "mp3".
    pub format: String,
    pub source_channels: usize,
    pub source_rate: u32,
}

/// Decode a file; resample to `target_rate` if given.
pub fn decode_file(path: &Path, target_rate: Option<u32>) -> anyhow::Result<Decoded> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let ext = path.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase());
    decode_source(Box::new(file), ext.as_deref(), target_rate)
}

/// Decode bytes in memory (downloads, TTS output).
pub fn decode_bytes(bytes: Vec<u8>, ext_hint: Option<&str>, target_rate: Option<u32>) -> anyhow::Result<Decoded> {
    decode_source(Box::new(Cursor::new(bytes)), ext_hint, target_rate)
}

fn decode_source(src: Box<dyn MediaSource>, ext: Option<&str>, target_rate: Option<u32>) -> anyhow::Result<Decoded> {
    let mss = MediaSourceStream::new(src, Default::default());
    let mut hint = Hint::new();
    if let Some(e) = ext {
        hint.with_extension(e);
    }
    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .context("unsupported or unrecognised audio format")?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("no audio track"))?;
    let track_id = track.id;
    let codec_name = symphonia::default::get_codecs()
        .get_codec(track.codec_params.codec)
        .map(|d| friendly_codec(d.short_name, ext))
        .unwrap_or_else(|| ext.unwrap_or("audio").to_string());
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("no decoder for this codec")?;

    let mut samples: Vec<f32> = Vec::new();
    let mut channels = track.codec_params.channels.map(|c| c.count()).unwrap_or(0);
    let mut rate = track.codec_params.sample_rate.unwrap_or(0);
    let mut buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                channels = spec.channels.count();
                rate = spec.rate;
                let needed = decoded.capacity() as u64;
                if buf.as_ref().is_none_or(|b| b.capacity() < needed as usize * channels) {
                    buf = Some(SampleBuffer::new(needed, spec));
                }
                let b = buf.as_mut().unwrap();
                b.copy_interleaved_ref(decoded);
                samples.extend_from_slice(b.samples());
            }
            // Skip corrupt packets, like most players do.
            Err(SymError::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    if channels == 0 || rate == 0 {
        return Err(anyhow!("could not determine the audio format"));
    }
    let mut data = SoundData::from_interleaved(&samples, channels, rate);
    if let Some(target) = target_rate {
        data = data.resampled(target)?;
    }
    Ok(Decoded { data, format: codec_name, source_channels: channels, source_rate: rate })
}

/// "pcm_s16le" says little to most people; call uncompressed audio by its container.
fn friendly_codec(codec: &str, ext: Option<&str>) -> String {
    if codec.starts_with("pcm") {
        return ext.unwrap_or("wav").to_string();
    }
    codec.to_string()
}

/// Offline resampling of interleaved audio.
pub fn resample_interleaved(samples: &[f32], channels: usize, from: u32, to: u32) -> anyhow::Result<Vec<f32>> {
    if from == to || samples.is_empty() {
        return Ok(samples.to_vec());
    }
    let frames = samples.len() / channels;
    let planar: Vec<Vec<f32>> = (0..channels).map(|c| samples.iter().skip(c).step_by(channels).copied().collect()).collect();
    let chunk = 1024;
    let mut rs = FftFixedIn::<f32>::new(from as usize, to as usize, chunk, 2, channels)?;
    let delay = rs.output_delay();
    let expected = (frames as u64 * to as u64 / from as u64) as usize;
    let mut out: Vec<Vec<f32>> = vec![Vec::with_capacity(expected + chunk * 4); channels];
    let mut pos = 0;
    while pos + chunk <= frames {
        let input: Vec<&[f32]> = planar.iter().map(|c| &c[pos..pos + chunk]).collect();
        let res = rs.process(&input, None)?;
        for (o, r) in out.iter_mut().zip(res) {
            o.extend_from_slice(&r);
        }
        pos += chunk;
    }
    // Remaining frames (if any: an empty final chunk is an error), then flush the resampler's delay.
    if pos < frames {
        let input: Vec<&[f32]> = planar.iter().map(|c| &c[pos..]).collect();
        let res = rs.process_partial(Some(&input), None)?;
        for (o, r) in out.iter_mut().zip(res) {
            o.extend_from_slice(&r);
        }
    }
    while out[0].len() < expected + delay {
        let res = rs.process_partial::<&[f32]>(None, None)?;
        if res[0].is_empty() {
            break;
        }
        for (o, r) in out.iter_mut().zip(res) {
            o.extend_from_slice(&r);
        }
    }
    let mut result = Vec::with_capacity(expected * channels);
    for i in delay..(delay + expected).min(out[0].len()) {
        for c in out.iter() {
            result.push(c[i]);
        }
    }
    Ok(result)
}
