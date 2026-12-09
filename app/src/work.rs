//! Results from background threads, delivered to the UI thread.

use std::path::PathBuf;
use std::sync::Arc;

use yappatone_core::sounds::SoundData;
use yappatone_core::sounds::decode::Decoded;

use crate::online::OnlineSound;

pub enum Work {
    SoundLoaded { id: String, rate: u32, data: Arc<SoundData> },
    SoundFailed { id: String, error: String },
    Decoded { path: PathBuf, result: Result<Decoded, String> },
    /// A synced-folder sound's duration/waveform was read.
    Analysed { id: String, result: Result<yappatone_core::sounds::library::Analysis, String> },
    /// A sound that wasn't in memory was decoded so it can play.
    PlayReady { id: String, preview: bool, result: Result<Arc<SoundData>, String> },
    OnlineResults { seq: u64, results: Result<Vec<OnlineSound>, String> },
    OnlineFetched { name: String, add: bool, result: Result<(Vec<u8>, Decoded), String> },
    TtsVoices { engine: String, result: Result<Vec<yappatone_tts::VoiceInfo>, String> },
    TtsDone { seq: u64, text: String, result: Result<SoundData, String> },
    Listener(Result<Arc<yappatone_commands::recognizer::Listener>, String>),
    VoskProgress(f32),
    VoskDone(Result<(), String>),
    InstallProgress(f32, String),
    /// An engine (or Piper voice) finished installing: (engine id, program path).
    Installed { engine: String, result: Result<Option<PathBuf>, String> },
    PiperCatalog(Result<Vec<yappatone_tts::install::PiperVoice>, String>),
}
