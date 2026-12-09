//! Piper: natural-sounding offline neural voices.
//!
//! Each voice is a `<name>.onnx` model with a `<name>.onnx.json` config next to it.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::audio::i16le_to_f32;
use crate::process::{command, find_program, run};
use crate::{Cancel, Pcm, SetupHint, TtsEngine, TtsRequest, VoiceInfo};
use yappatone_core::params::ParamSpec;

const NAMES: [&str; 2] = ["piper", "piper-tts"];
const PIPER_URL: &str = "https://github.com/rhasspy/piper";
const VOICES_URL: &str = "https://huggingface.co/rhasspy/piper-voices";

pub struct Piper {
    program: Option<PathBuf>,
    voices_dir: Option<PathBuf>,
}

impl Piper {
    pub fn new(program: Option<PathBuf>, voices_dir: Option<PathBuf>) -> Self {
        Self { program, voices_dir }
    }

    fn program(&self) -> Option<PathBuf> {
        find_program(self.program.as_deref(), &NAMES)
    }
}

impl TtsEngine for Piper {
    fn id(&self) -> &'static str {
        "piper"
    }

    fn name(&self) -> &'static str {
        "Piper"
    }

    fn check(&self) -> Result<(), SetupHint> {
        if self.program().is_none() {
            return Err(SetupHint::new(
                "Piper wasn't found. Press Download and Yappatone sets it up for you with a natural English voice (about 90 MB), or point it at a piper program you already have.",
                Some(PIPER_URL),
            ));
        }
        let Some(dir) = &self.voices_dir else {
            return Err(SetupHint::new(
                "Choose a folder for Piper voices, then download a voice into it (both the .onnx and the .onnx.json file).",
                Some(VOICES_URL),
            ));
        };
        if scan_voices(dir).is_empty() {
            return Err(SetupHint::new(
                format!(
                    "There are no Piper voices in {}. Download a voice (both the .onnx and the .onnx.json file) into it.",
                    dir.display()
                ),
                Some(VOICES_URL),
            ));
        }
        Ok(())
    }

    fn voices(&self) -> anyhow::Result<Vec<VoiceInfo>> {
        let dir = self.voices_dir.as_deref().context("no Piper voices folder is set")?;
        Ok(scan_voices(dir).into_iter().map(|v| v.info).collect())
    }

    fn params(&self, _voice: Option<&str>) -> Vec<ParamSpec> {
        vec![
            ParamSpec::float("speed", "Speed", 0.5, 2.0, 1.0, "x"),
            ParamSpec::float("noise_scale", "Variation", 0.0, 1.5, 0.667, ""),
            ParamSpec::float("noise_w", "Rhythm variation", 0.0, 1.5, 0.8, ""),
            ParamSpec::float("sentence_silence", "Sentence pause", 0.0, 2.0, 0.2, "s"),
        ]
    }

    fn synthesize(&self, req: &TtsRequest, cancel: &Cancel) -> anyhow::Result<Pcm> {
        req.validate()?;
        let program = self.program().context("Piper isn't installed")?;
        let dir = self.voices_dir.as_deref().context("no Piper voices folder is set")?;
        let voices = scan_voices(dir);
        let voice = match req.voice.as_deref().filter(|v| !v.is_empty()) {
            Some(id) => voices.into_iter().find(|v| v.info.id == id).with_context(|| format!("the Piper voice {id} wasn't found"))?,
            None => voices.into_iter().next().context("there are no Piper voices")?,
        };
        let p = self.params(None);
        let speed = req.param(&p[0]).max(0.05);
        let mut cmd = command(program);
        cmd.arg("--model").arg(&voice.model).arg("--output_raw");
        cmd.arg("--length_scale").arg(format!("{:.3}", 1.0 / speed));
        cmd.arg("--noise_scale").arg(format!("{:.3}", req.param(&p[1])));
        cmd.arg("--noise_w").arg(format!("{:.3}", req.param(&p[2])));
        cmd.arg("--sentence_silence").arg(format!("{:.3}", req.param(&p[3])));
        // Piper reads one utterance per line; keep the text's own line breaks.
        let mut text = req.text.clone();
        text.push('\n');
        let raw = run(cmd, text.as_bytes(), cancel)?;
        anyhow::ensure!(!raw.is_empty(), "Piper produced no audio");
        Ok(Pcm { sample_rate: voice.sample_rate, channels: 1, samples: i16le_to_f32(&raw) })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PiperVoice {
    pub info: VoiceInfo,
    pub model: PathBuf,
    pub sample_rate: u32,
}

/// Find voices in `dir` and its subfolders (two levels deep): `x.onnx` with `x.onnx.json`.
pub(crate) fn scan_voices(dir: &Path) -> Vec<PiperVoice> {
    let mut out = Vec::new();
    scan_into(dir, 0, &mut out);
    out.sort_by_key(|v| v.info.name.to_lowercase());
    out
}

fn scan_into(dir: &Path, depth: usize, out: &mut Vec<PiperVoice>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth < 2 {
                scan_into(&path, depth + 1, out);
            }
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("onnx") {
            continue;
        }
        let mut config = path.clone().into_os_string();
        config.push(".json");
        let Ok(json) = std::fs::read_to_string(&config) else { continue };
        let Ok(cfg) = serde_json::from_str::<serde_json::Value>(&json) else { continue };
        let sample_rate = cfg.pointer("/audio/sample_rate").and_then(|v| v.as_u64()).unwrap_or(22050) as u32;
        let language = cfg
            .pointer("/language/code")
            .and_then(|v| v.as_str())
            .or_else(|| cfg.pointer("/espeak/voice").and_then(|v| v.as_str()))
            .map(str::to_string);
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("voice").to_string();
        out.push(PiperVoice {
            info: VoiceInfo { id: path.to_string_lossy().into_owned(), name: stem, language, gender: None },
            model: path,
            sample_rate,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_voice_folder() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("en");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("en_US-test-medium.onnx"), b"model").unwrap();
        std::fs::write(
            sub.join("en_US-test-medium.onnx.json"),
            r#"{"audio": {"sample_rate": 16000}, "language": {"code": "en_US"}}"#,
        )
        .unwrap();
        // A model without its config is ignored.
        std::fs::write(dir.path().join("lonely.onnx"), b"model").unwrap();
        let voices = scan_voices(dir.path());
        assert_eq!(voices.len(), 1);
        assert_eq!(voices[0].sample_rate, 16000);
        assert_eq!(voices[0].info.name, "en_US-test-medium");
        assert_eq!(voices[0].info.language.as_deref(), Some("en_US"));

        let piper = Piper::new(Some(PathBuf::from("/nowhere/piper")), Some(dir.path().to_path_buf()));
        assert!(piper.check().is_err());
        assert_eq!(piper.voices().unwrap().len(), 1);
    }

    #[test]
    #[ignore = "needs piper and a voice; set PIPER_VOICES to the folder"]
    fn piper_live() {
        let Some(dir) = std::env::var_os("PIPER_VOICES") else {
            eprintln!("PIPER_VOICES isn't set; skipping");
            return;
        };
        let p = Piper::new(None, Some(dir.into()));
        if let Err(hint) = p.check() {
            eprintln!("skipping: {hint}");
            return;
        }
        let pcm = p.synthesize(&TtsRequest::new("Hello from Yappatone"), &Cancel::new()).unwrap();
        assert!(pcm.duration_secs() > 0.3);
    }
}
