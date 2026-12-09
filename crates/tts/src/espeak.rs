//! eSpeak NG: a small, robotic-sounding offline synthesizer with many languages.

use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::Context;

use crate::process::{command, find_program, run, run_text};
use crate::{Cancel, Pcm, SetupHint, TtsEngine, TtsRequest, VoiceInfo, decode_audio};
use yappatone_core::params::ParamSpec;

const NAMES: [&str; 2] = ["espeak-ng", "espeak"];

pub struct Espeak {
    program: Option<PathBuf>,
    voices: Mutex<Option<Vec<VoiceInfo>>>,
}

impl Espeak {
    pub fn new(program: Option<PathBuf>) -> Self {
        Self { program, voices: Mutex::new(None) }
    }

    fn program(&self) -> Option<PathBuf> {
        find_program(self.program.as_deref(), &NAMES)
    }
}

impl TtsEngine for Espeak {
    fn id(&self) -> &'static str {
        "espeak"
    }

    fn name(&self) -> &'static str {
        "eSpeak NG"
    }

    fn check(&self) -> Result<(), SetupHint> {
        if self.program().is_some() {
            return Ok(());
        }
        let how = if cfg!(target_os = "linux") {
            "Install the espeak-ng package from your distribution (for example `sudo apt install espeak-ng`)"
        } else if cfg!(windows) {
            "Install eSpeak NG from its releases page"
        } else {
            "Install eSpeak NG (for example `brew install espeak-ng`)"
        };
        Err(SetupHint::new(
            format!("eSpeak NG wasn't found. Press Download and Yappatone sets it up for you, or {}, or point Yappatone at an espeak-ng program.", how.to_lowercase()),
            Some("https://github.com/espeak-ng/espeak-ng/releases"),
        ))
    }

    fn voices(&self) -> anyhow::Result<Vec<VoiceInfo>> {
        let mut cache = self.voices.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = cache.as_ref() {
            return Ok(v.clone());
        }
        let program = self.program().context("eSpeak NG isn't installed")?;
        let mut cmd = espeak_command(program);
        cmd.arg("--voices");
        let voices = parse_voices(&run_text(cmd)?);
        anyhow::ensure!(!voices.is_empty(), "eSpeak NG listed no voices");
        *cache = Some(voices.clone());
        Ok(voices)
    }

    fn params(&self, _voice: Option<&str>) -> Vec<ParamSpec> {
        vec![
            ParamSpec::int("rate", "Speed", 80, 450, 175, "wpm"),
            ParamSpec::int("pitch", "Pitch", 0, 99, 50, ""),
            ParamSpec::int("volume", "Volume", 0, 200, 100, ""),
            ParamSpec::int("gap", "Word gap", 0, 50, 0, "x10 ms"),
        ]
    }

    fn synthesize(&self, req: &TtsRequest, cancel: &Cancel) -> anyhow::Result<Pcm> {
        req.validate()?;
        let program = self.program().context("eSpeak NG isn't installed")?;
        let p = self.params(None);
        let mut cmd = espeak_command(program);
        cmd.arg("--stdout").arg("--stdin");
        if let Some(v) = req.voice.as_deref().filter(|v| !v.is_empty()) {
            cmd.arg("-v").arg(v);
        }
        cmd.arg("-s").arg((req.param(&p[0]) as i32).to_string());
        cmd.arg("-p").arg((req.param(&p[1]) as i32).to_string());
        cmd.arg("-a").arg((req.param(&p[2]) as i32).to_string());
        cmd.arg("-g").arg((req.param(&p[3]) as i32).to_string());
        let wav = run(cmd, req.text.as_bytes(), cancel)?;
        decode_audio(&wav).context("couldn't read eSpeak's audio")
    }
}

/// Parse the table `espeak-ng --voices` prints:
/// `Pty Language Age/Gender VoiceName File Other Languages`.
pub(crate) fn parse_voices(table: &str) -> Vec<VoiceInfo> {
    table
        .lines()
        .skip_while(|l| !l.trim_start().starts_with("Pty"))
        .skip(1)
        .filter_map(|line| {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 4 {
                return None;
            }
            let language = cols[1].to_string();
            let gender = cols[2].split('/').nth(1).and_then(|g| match g {
                "M" => Some("male".to_string()),
                "F" => Some("female".to_string()),
                _ => None,
            });
            let name = cols[3].replace('_', " ");
            Some(VoiceInfo { id: language.clone(), name: format!("{name} ({language})"), language: Some(language), gender })
        })
        .collect()
}

/// A command for `program`. Copies Yappatone set up itself keep their `espeak-ng-data` next to
/// the program, so point eSpeak at it.
fn espeak_command(program: std::path::PathBuf) -> std::process::Command {
    let data_parent = program.parent().filter(|d| d.join("espeak-ng-data").is_dir()).map(|d| d.to_path_buf());
    let mut cmd = command(program);
    if let Some(dir) = data_parent {
        cmd.arg(format!("--path={}", dir.display()));
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Pty Language       Age/Gender VoiceName          File                 Other Languages
 5  af              --/M      Afrikaans          gmw/af
 5  en-us           --/M      English_(America)  gmw/en-US            (en 3)
 5  fr-fr           --/F      French_(France)    roa/fr               (fr 5)
";

    #[test]
    fn parses_voice_table() {
        let v = parse_voices(SAMPLE);
        assert_eq!(v.len(), 3);
        assert_eq!(v[1].id, "en-us");
        assert_eq!(v[1].name, "English (America) (en-us)");
        assert_eq!(v[1].gender.as_deref(), Some("male"));
        assert_eq!(v[2].gender.as_deref(), Some("female"));
    }

    #[test]
    #[ignore = "needs espeak-ng installed"]
    fn espeak_live() {
        let e = Espeak::new(None);
        if e.check().is_err() {
            eprintln!("espeak-ng isn't installed; skipping");
            return;
        }
        assert!(!e.voices().unwrap().is_empty());
        let pcm = e.synthesize(&TtsRequest::new("Hello from Yappatone"), &Cancel::new()).unwrap();
        assert!(pcm.duration_secs() > 0.3);
    }
}
