//! Text-to-speech engines for Yappatone.
//!
//! Each engine implements [`TtsEngine`] and turns a [`TtsRequest`] into [`Pcm`] audio.
//! Engines that rely on external programs (OpenSAPI4, eSpeak NG, Piper) report what is
//! missing through [`TtsEngine::check`] with a [`SetupHint`] the UI can show.

mod audio;
mod espeak;
mod gtts;
pub mod http;
pub mod install;
mod piper;
mod process;
mod sapi4;
#[cfg(any(windows, target_os = "macos"))]
mod system;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
pub use yappatone_core::params::ParamSpec;

pub use audio::decode_audio;
pub use espeak::Espeak;
pub use gtts::Gtts;
pub use piper::Piper;
pub use sapi4::Sapi4;
#[cfg(any(windows, target_os = "macos"))]
pub use system::SystemVoices;

/// Longest text an engine accepts in one request, in characters.
pub const MAX_TEXT_CHARS: usize = 20_000;

/// Decoded audio: interleaved `f32` samples in -1..1.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pcm {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

impl Pcm {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        Self { sample_rate, channels, samples: Vec::new() }
    }

    /// Number of frames (samples per channel).
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels.max(1) as usize
    }

    pub fn duration_secs(&self) -> f32 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f32 / self.sample_rate as f32
        }
    }

    /// Append another clip with the same format (used to join chunks).
    pub fn append(&mut self, other: Pcm) -> anyhow::Result<()> {
        if self.samples.is_empty() {
            *self = other;
            return Ok(());
        }
        if other.samples.is_empty() {
            return Ok(());
        }
        anyhow::ensure!(
            other.sample_rate == self.sample_rate && other.channels == self.channels,
            "audio chunks have different formats ({} Hz/{} ch vs {} Hz/{} ch)",
            other.sample_rate,
            other.channels,
            self.sample_rate,
            self.channels
        );
        self.samples.extend(other.samples);
        Ok(())
    }
}

/// A voice an engine offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceInfo {
    /// What to pass back in [`TtsRequest::voice`].
    pub id: String,
    /// Name shown in the UI.
    pub name: String,
    pub language: Option<String>,
    pub gender: Option<String>,
}

/// Why an engine can't run, and where to get what it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupHint {
    pub message: String,
    pub url: Option<String>,
}

impl SetupHint {
    pub fn new(message: impl Into<String>, url: Option<&str>) -> Self {
        Self { message: message.into(), url: url.map(str::to_string) }
    }
}

impl fmt::Display for SetupHint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)?;
        if let Some(url) = &self.url {
            write!(f, " ({url})")?;
        }
        Ok(())
    }
}

impl std::error::Error for SetupHint {}

/// What to say and how.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TtsRequest {
    pub text: String,
    /// A [`VoiceInfo::id`]; `None` uses the engine's default voice.
    pub voice: Option<String>,
    /// Parameter values keyed by [`ParamSpec::id`]. Missing ones use their defaults.
    pub params: BTreeMap<String, f32>,
}

impl TtsRequest {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Default::default() }
    }

    /// The value of parameter `spec`, sanitized, or its default.
    pub fn param(&self, spec: &ParamSpec) -> f32 {
        spec.sanitize(self.params.get(&spec.id).copied().unwrap_or(spec.default))
    }

    /// Check the text is non-empty and not too long.
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(!self.text.trim().is_empty(), "there's no text to speak");
        let n = self.text.chars().count();
        anyhow::ensure!(n <= MAX_TEXT_CHARS, "the text is too long ({n} characters, the limit is {MAX_TEXT_CHARS})");
        Ok(())
    }
}

/// A shared flag that stops a synthesis in progress.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    pub(crate) fn check(&self) -> anyhow::Result<()> {
        if self.is_cancelled() { Err(anyhow::anyhow!(Cancelled)) } else { Ok(()) }
    }
}

/// Error returned when a synthesis was stopped through [`Cancel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("speech was cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// A text-to-speech engine.
pub trait TtsEngine: Send + Sync {
    /// Stable id: `"gtts"`, `"sapi4"`, `"espeak"`, `"piper"` or `"system"`.
    fn id(&self) -> &'static str;
    /// Name shown in the UI.
    fn name(&self) -> &'static str;
    /// `Ok` if the engine can run; otherwise what the user needs to set up.
    fn check(&self) -> Result<(), SetupHint>;
    fn voices(&self) -> anyhow::Result<Vec<VoiceInfo>>;
    /// The engine's parameters, with ranges for `voice` where they differ per voice.
    fn params(&self, voice: Option<&str>) -> Vec<ParamSpec>;
    /// Speak `req` into audio. Blocking; run it on a worker thread.
    fn synthesize(&self, req: &TtsRequest, cancel: &Cancel) -> anyhow::Result<Pcm>;
}

/// Where to find the external programs and data the engines use.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TtsConfig {
    /// The `opensapi4` program.
    pub opensapi4_path: Option<PathBuf>,
    /// OpenSAPI4's `voices` folder, if it isn't next to the program.
    pub opensapi4_voices: Option<PathBuf>,
    /// The `espeak-ng` program, if it isn't on the PATH.
    pub espeak_path: Option<PathBuf>,
    /// The `piper` program, if it isn't on the PATH.
    pub piper_path: Option<PathBuf>,
    /// Folder with Piper voices (`*.onnx` + `*.onnx.json`).
    pub piper_voices_dir: Option<PathBuf>,
}

/// All engines available on this platform, in display order.
pub fn engines(cfg: &TtsConfig) -> Vec<Arc<dyn TtsEngine>> {
    #[allow(unused_mut)]
    let mut v: Vec<Arc<dyn TtsEngine>> = vec![
        Arc::new(Gtts::new()),
        Arc::new(Sapi4::new(cfg.opensapi4_path.clone(), cfg.opensapi4_voices.clone())),
        Arc::new(Espeak::new(cfg.espeak_path.clone())),
        Arc::new(Piper::new(cfg.piper_path.clone(), cfg.piper_voices_dir.clone())),
    ];
    #[cfg(any(windows, target_os = "macos"))]
    v.push(Arc::new(SystemVoices::new()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_list() {
        let e = engines(&TtsConfig::default());
        let ids: Vec<_> = e.iter().map(|e| e.id()).collect();
        assert_eq!(&ids[..4], &["gtts", "sapi4", "espeak", "piper"]);
    }

    #[test]
    fn request_validation() {
        assert!(TtsRequest::new("  ").validate().is_err());
        assert!(TtsRequest::new("x".repeat(MAX_TEXT_CHARS + 1)).validate().is_err());
        assert!(TtsRequest::new("hello").validate().is_ok());
    }

    #[test]
    fn pcm_append_checks_format() {
        let mut a = Pcm { sample_rate: 24000, channels: 1, samples: vec![0.1] };
        a.append(Pcm { sample_rate: 24000, channels: 1, samples: vec![0.2] }).unwrap();
        assert_eq!(a.samples, vec![0.1, 0.2]);
        assert!(a.append(Pcm { sample_rate: 22050, channels: 1, samples: vec![0.0] }).is_err());
    }
}
