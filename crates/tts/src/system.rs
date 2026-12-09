//! The voices that come with the operating system: SAPI 5 on Windows, `say` on macOS.
//!
//! Text is always handed over through a file and parameters through environment variables
//! or separate arguments, never pasted into a script.

use std::sync::Mutex;

use anyhow::Context;

use crate::process::{command, run, run_text};
use crate::{Cancel, Pcm, SetupHint, TtsEngine, TtsRequest, VoiceInfo, decode_audio};
use yappatone_core::params::ParamSpec;

pub struct SystemVoices {
    voices: Mutex<Option<Vec<VoiceInfo>>>,
}

impl Default for SystemVoices {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemVoices {
    pub fn new() -> Self {
        Self { voices: Mutex::new(None) }
    }
}

impl TtsEngine for SystemVoices {
    fn id(&self) -> &'static str {
        "system"
    }

    fn name(&self) -> &'static str {
        "System voices"
    }

    fn check(&self) -> Result<(), SetupHint> {
        if crate::process::which(imp::PROGRAM).is_some() {
            Ok(())
        } else {
            Err(SetupHint::new(format!("{} wasn't found, so the system voices can't be used.", imp::PROGRAM), None))
        }
    }

    fn voices(&self) -> anyhow::Result<Vec<VoiceInfo>> {
        let mut cache = self.voices.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = cache.as_ref() {
            return Ok(v.clone());
        }
        let voices = imp::list_voices()?;
        *cache = Some(voices.clone());
        Ok(voices)
    }

    fn params(&self, _voice: Option<&str>) -> Vec<ParamSpec> {
        imp::params()
    }

    fn synthesize(&self, req: &TtsRequest, cancel: &Cancel) -> anyhow::Result<Pcm> {
        req.validate()?;
        let dir = tempfile::tempdir().context("couldn't create a temporary folder")?;
        let text_path = dir.path().join("text.txt");
        let wav_path = dir.path().join("speech.wav");
        std::fs::write(&text_path, req.text.as_bytes())?;
        imp::synthesize(req, &self.params(None), &text_path, &wav_path, cancel)?;
        let bytes = std::fs::read(&wav_path).context("the system voice produced no audio")?;
        decode_audio(&bytes)
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use base64::Engine as _;
    use std::path::Path;

    pub const PROGRAM: &str = "powershell";

    const LIST_SCRIPT: &str = r#"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
foreach ($v in $s.GetInstalledVoices()) {
  if ($v.Enabled) { $i = $v.VoiceInfo; "{0}`t{1}`t{2}" -f $i.Name, $i.Culture.Name, $i.Gender }
}
$s.Dispose()
"#;

    const SPEAK_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
if ($env:YAPPATONE_TTS_VOICE) { $s.SelectVoice($env:YAPPATONE_TTS_VOICE) }
$s.Rate = [int]$env:YAPPATONE_TTS_RATE
$s.Volume = [int]$env:YAPPATONE_TTS_VOLUME
$text = [IO.File]::ReadAllText($env:YAPPATONE_TTS_TEXT, [Text.Encoding]::UTF8)
$s.SetOutputToWaveFile($env:YAPPATONE_TTS_OUT)
$s.Speak($text)
$s.Dispose()
"#;

    /// `powershell -EncodedCommand` takes the script as base64 of UTF-16LE.
    fn powershell(script: &str) -> std::process::Command {
        let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let mut cmd = command(PROGRAM);
        cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand"]);
        cmd.arg(base64::engine::general_purpose::STANDARD.encode(utf16));
        cmd
    }

    pub fn list_voices() -> anyhow::Result<Vec<VoiceInfo>> {
        let out = run_text(powershell(LIST_SCRIPT)).context("couldn't list the Windows voices")?;
        Ok(out
            .lines()
            .filter_map(|l| {
                let mut cols = l.trim_end_matches('\r').split('\t');
                let name = cols.next()?.trim().to_string();
                if name.is_empty() {
                    return None;
                }
                Some(VoiceInfo {
                    id: name.clone(),
                    name,
                    language: cols.next().map(str::to_string).filter(|s| !s.is_empty()),
                    gender: cols.next().map(|s| s.to_lowercase()).filter(|s| s != "notset"),
                })
            })
            .collect())
    }

    pub fn params() -> Vec<ParamSpec> {
        vec![ParamSpec::int("rate", "Speed", -10, 10, 0, ""), ParamSpec::int("volume", "Volume", 0, 100, 100, "%")]
    }

    pub fn synthesize(req: &TtsRequest, p: &[ParamSpec], text: &Path, wav: &Path, cancel: &Cancel) -> anyhow::Result<()> {
        let mut cmd = powershell(SPEAK_SCRIPT);
        cmd.env("YAPPATONE_TTS_VOICE", req.voice.as_deref().unwrap_or(""));
        cmd.env("YAPPATONE_TTS_RATE", (req.param(&p[0]) as i32).to_string());
        cmd.env("YAPPATONE_TTS_VOLUME", (req.param(&p[1]) as i32).to_string());
        cmd.env("YAPPATONE_TTS_TEXT", text);
        cmd.env("YAPPATONE_TTS_OUT", wav);
        run(cmd, &[], cancel)?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::path::Path;

    pub const PROGRAM: &str = "say";

    pub fn list_voices() -> anyhow::Result<Vec<VoiceInfo>> {
        let mut cmd = command(PROGRAM);
        cmd.args(["-v", "?"]);
        Ok(parse_say_voices(&run_text(cmd)?))
    }

    pub fn params() -> Vec<ParamSpec> {
        vec![ParamSpec::int("rate", "Speed", 80, 450, 180, "wpm")]
    }

    pub fn synthesize(req: &TtsRequest, p: &[ParamSpec], text: &Path, wav: &Path, cancel: &Cancel) -> anyhow::Result<()> {
        let mut cmd = command(PROGRAM);
        if let Some(v) = req.voice.as_deref().filter(|v| !v.is_empty()) {
            cmd.arg("-v").arg(v);
        }
        cmd.arg("-r").arg((req.param(&p[0]) as i32).to_string());
        cmd.arg("-o").arg(wav).arg("--data-format=LEI16@22050").arg("-f").arg(text);
        run(cmd, &[], cancel)?;
        Ok(())
    }

    /// Lines look like `Bad News            en_US    # The light you see…`.
    pub(crate) fn parse_say_voices(out: &str) -> Vec<VoiceInfo> {
        out.lines()
            .filter_map(|l| {
                let left = l.split('#').next()?.trim_end();
                let (name, locale) = left.rsplit_once(char::is_whitespace)?;
                let name = name.trim().to_string();
                (!name.is_empty()).then(|| VoiceInfo {
                    id: name.clone(),
                    name,
                    language: Some(locale.to_string()),
                    gender: None,
                })
            })
            .collect()
    }
}
