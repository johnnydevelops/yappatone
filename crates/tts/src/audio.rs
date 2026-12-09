//! Decoding engine output into [`Pcm`].

use anyhow::{Context, bail};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::Pcm;

/// Decode a WAV or MP3 file held in memory.
///
/// WAV files are parsed leniently, so streamed WAVs whose headers carry placeholder
/// sizes (as eSpeak writes to standard output) still decode.
pub fn decode_audio(bytes: &[u8]) -> anyhow::Result<Pcm> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return parse_wav(bytes);
    }
    decode_with_symphonia(bytes)
}

fn decode_with_symphonia(bytes: &[u8]) -> anyhow::Result<Pcm> {
    let cursor = std::io::Cursor::new(bytes.to_vec());
    let mss = MediaSourceStream::new(Box::new(cursor), Default::default());
    let probed = symphonia::default::get_probe()
        .format(&Hint::new(), mss, &FormatOptions::default(), &MetadataOptions::default())
        .context("unrecognised audio format")?;
    let mut format = probed.format;
    let track = format.default_track().context("the audio has no tracks")?.clone();
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("unsupported audio codec")?;

    let mut pcm = Pcm::new(track.codec_params.sample_rate.unwrap_or(0), 0);
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => return Err(e).context("couldn't read the audio"),
        };
        if packet.track_id() != track.id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            // Skip corrupt frames, as players do.
            Err(SymError::DecodeError(_)) => continue,
            Err(e) => return Err(e).context("couldn't decode the audio"),
        };
        let spec = *decoded.spec();
        if pcm.channels == 0 {
            pcm.channels = spec.channels.count() as u16;
        }
        if pcm.sample_rate == 0 {
            pcm.sample_rate = spec.rate;
        }
        let mut buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        buf.copy_interleaved_ref(decoded);
        pcm.samples.extend_from_slice(buf.samples());
    }
    if pcm.channels == 0 {
        pcm.channels = 1;
    }
    if pcm.sample_rate == 0 {
        bail!("the audio has no sample rate");
    }
    Ok(pcm)
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Parse a RIFF/WAVE file with integer PCM (8/16/24/32-bit) or 32-bit float samples.
/// Chunk sizes larger than the data are clamped, and a missing or oversized `data`
/// size reads to the end of the file.
pub(crate) fn parse_wav(b: &[u8]) -> anyhow::Result<Pcm> {
    let mut pos = 12;
    let mut fmt: Option<(u16, u16, u32, u16)> = None;
    while pos + 8 <= b.len() {
        let id = &b[pos..pos + 4];
        let size = u32_at(b, pos + 4) as usize;
        let body = pos + 8;
        let end = body.saturating_add(size).min(b.len());
        match id {
            b"fmt " => {
                anyhow::ensure!(end - body >= 16, "the WAV format chunk is too short");
                let mut tag = u16_at(b, body);
                let channels = u16_at(b, body + 2);
                let rate = u32_at(b, body + 4);
                let bits = u16_at(b, body + 14);
                // WAVE_FORMAT_EXTENSIBLE: the real format is in the sub-format GUID.
                if tag == 0xFFFE && end - body >= 26 {
                    tag = u16_at(b, body + 24);
                }
                fmt = Some((tag, channels, rate, bits));
            }
            b"data" => {
                let (tag, channels, rate, bits) = fmt.context("the WAV file has no format chunk")?;
                anyhow::ensure!(channels > 0 && rate > 0, "the WAV format is invalid");
                let data = &b[body..end];
                let samples = convert_samples(data, tag, bits)?;
                return Ok(Pcm { sample_rate: rate, channels, samples });
            }
            _ => {}
        }
        // Chunks are padded to an even size.
        pos = body.saturating_add(size).saturating_add(size & 1);
    }
    bail!("the WAV file has no audio data")
}

fn convert_samples(data: &[u8], tag: u16, bits: u16) -> anyhow::Result<Vec<f32>> {
    Ok(match (tag, bits) {
        (1, 8) => data.iter().map(|&s| u8_to_f32(s)).collect(),
        (1, 16) => i16le_to_f32(data),
        (1, 24) => data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| (i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8) as f32 / 8_388_608.0)
            .collect(),
        (1, 32) => data.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes(*c) as f32 / 2_147_483_648.0).collect(),
        (3, 32) => data.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect(),
        _ => bail!("unsupported WAV sample format (format {tag}, {bits} bits)"),
    })
}

/// 16-bit signed little-endian PCM to `f32`. A trailing odd byte is ignored.
pub(crate) fn i16le_to_f32(data: &[u8]) -> Vec<f32> {
    data.as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c) as f32 / 32_768.0).collect()
}

/// 8-bit unsigned PCM sample to `f32`.
pub(crate) fn u8_to_f32(s: u8) -> f32 {
    (s as f32 - 128.0) / 128.0
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal 16-bit PCM WAV writer for tests.
    pub fn wav_bytes(rate: u32, channels: u16, samples: &[i16], data_size: Option<u32>) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data_len).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&channels.to_le_bytes());
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        v.extend_from_slice(&(channels * 2).to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data_size.unwrap_or(data_len).to_le_bytes());
        for s in samples {
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    #[test]
    fn decodes_generated_wav() {
        let samples: Vec<i16> = (0..1000).map(|i| ((i as f32 * 0.05).sin() * 16_000.0) as i16).collect();
        let pcm = decode_audio(&wav_bytes(22050, 1, &samples, None)).unwrap();
        assert_eq!(pcm.sample_rate, 22050);
        assert_eq!(pcm.channels, 1);
        assert_eq!(pcm.samples.len(), 1000);
        assert!((pcm.samples[10] - samples[10] as f32 / 32768.0).abs() < 1e-6);
    }

    #[test]
    fn decodes_streamed_wav_with_bogus_size() {
        let samples = [0i16, 1000, -1000, 32767];
        let pcm = decode_audio(&wav_bytes(16000, 2, &samples, Some(0x7fff_ffff))).unwrap();
        assert_eq!(pcm.channels, 2);
        assert_eq!(pcm.samples.len(), 4);
        assert_eq!(pcm.frames(), 2);
    }

    #[test]
    fn symphonia_path_decodes_wav_too() {
        let samples = [0i16, 16384, -16384];
        let pcm = decode_with_symphonia(&wav_bytes(8000, 1, &samples, None)).unwrap();
        assert_eq!(pcm.sample_rate, 8000);
        assert_eq!(pcm.samples.len(), 3);
        assert!((pcm.samples[1] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode_audio(b"definitely not audio").is_err());
    }

    #[test]
    fn pcm_conversions() {
        assert_eq!(u8_to_f32(128), 0.0);
        assert_eq!(u8_to_f32(0), -1.0);
        assert_eq!(i16le_to_f32(&[0x00, 0x80, 0xff]), vec![-1.0]);
    }
}
