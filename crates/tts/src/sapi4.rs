//! The SAPI 4 voices (Microsoft Sam, Mike, Mary, L&H TruVoice…) through OpenSAPI4.
//!
//! OpenSAPI4 (<https://github.com/phyce/OpenSAPI4>, MIT) is an external program the user
//! downloads, together with its `voices` data folder; Yappatone never ships either. We keep
//! one `opensapi4 stream` process running and talk to it in JSON lines: a request per line
//! on its stdin, `format`/`audio`/`event`/`done`/`error` messages per line on its stdout.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, bail};
use base64::Engine as _;
use serde_json::Value;

use crate::audio::{i16le_to_f32, u8_to_f32};
use crate::process::{command, find_program, run_text};
use crate::{Cancel, Cancelled, Pcm, SetupHint, TtsEngine, TtsRequest, VoiceInfo};
use yappatone_core::params::ParamSpec;

const RELEASES_URL: &str = "https://github.com/phyce/OpenSAPI4/releases";

/// A pitch or speed range of a voice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Range {
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

/// A voice as `opensapi4 voices -json` lists it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sapi4Voice {
    pub name: String,
    pub speaker: Option<String>,
    pub engine: Option<String>,
    pub gender: Option<String>,
    pub language: Option<String>,
    pub pitch: Option<Range>,
    pub speed: Option<Range>,
}

struct Stream {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct Sapi4 {
    program: Option<PathBuf>,
    voices_dir: Option<PathBuf>,
    stream: Mutex<Option<Stream>>,
    voices: Mutex<Option<Vec<Sapi4Voice>>>,
    next_id: AtomicU64,
}

impl Sapi4 {
    pub fn new(program: Option<PathBuf>, voices_dir: Option<PathBuf>) -> Self {
        Self { program, voices_dir, stream: Mutex::new(None), voices: Mutex::new(None), next_id: AtomicU64::new(1) }
    }

    fn program(&self) -> Option<PathBuf> {
        find_program(self.program.as_deref(), &["opensapi4"])
    }

    fn base_command(&self, program: &Path) -> std::process::Command {
        let mut cmd = command(program);
        if let Some(dir) = &self.voices_dir {
            cmd.env("OPENSAPI4_VOICES", dir);
        }
        cmd
    }

    fn voice_list(&self) -> anyhow::Result<Vec<Sapi4Voice>> {
        let mut cache = self.voices.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = cache.as_ref() {
            return Ok(v.clone());
        }
        let program = self.program().context("OpenSAPI4 isn't set up")?;
        let mut cmd = self.base_command(&program);
        cmd.args(["voices", "-json"]);
        if let Some(dir) = &self.voices_dir {
            cmd.arg("-voices").arg(dir);
        }
        let out = run_text(cmd).context("couldn't list the OpenSAPI4 voices")?;
        let voices = parse_voices(&out)?;
        *cache = Some(voices.clone());
        Ok(voices)
    }

    fn spawn(&self) -> anyhow::Result<Stream> {
        let program = self.program().context("OpenSAPI4 isn't set up")?;
        let mut cmd = self.base_command(&program);
        cmd.arg("stream");
        if let Some(dir) = &self.voices_dir {
            cmd.arg("-voices").arg(dir);
        }
        // stderr isn't read while streaming; don't let it fill up and block the program.
        cmd.stderr(std::process::Stdio::null());
        let mut child = cmd.spawn().with_context(|| format!("couldn't start {}", program.display()))?;
        let stdin = child.stdin.take().context("no stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("no stdout")?);
        Ok(Stream { child, stdin, stdout })
    }

    fn speak_on(&self, stream: &mut Stream, request: &Value, id: u64, cancel: &Cancel) -> anyhow::Result<Pcm> {
        let mut line = request.to_string();
        line.push('\n');
        stream.stdin.write_all(line.as_bytes()).context("OpenSAPI4 stopped accepting requests")?;
        stream.stdin.flush()?;

        let mut collector = Collector::default();
        let mut buf = String::new();
        loop {
            if cancel.is_cancelled() {
                bail!(Cancelled);
            }
            buf.clear();
            let n = stream.stdout.read_line(&mut buf).context("couldn't read from OpenSAPI4")?;
            if n == 0 {
                bail!("OpenSAPI4 stopped unexpectedly");
            }
            if buf.trim().is_empty() {
                continue;
            }
            let msg = parse_message(buf.trim())?;
            // Leftovers of an earlier, abandoned request.
            if msg.id().is_some_and(|m| m != id) {
                continue;
            }
            if let Some(result) = collector.feed(msg)? {
                return Ok(result);
            }
        }
    }
}

impl TtsEngine for Sapi4 {
    fn id(&self) -> &'static str {
        "sapi4"
    }

    fn name(&self) -> &'static str {
        "SAPI4 (OpenSAPI4)"
    }

    fn check(&self) -> Result<(), SetupHint> {
        if self.program().is_none() {
            let msg = match &self.program {
                Some(p) => format!("The OpenSAPI4 program wasn't found at {}.", p.display()),
                None => "The SAPI4 voices (Microsoft Sam, Mike, Mary and the TruVoice voices) need OpenSAPI4.".into(),
            };
            return Err(SetupHint::new(
                format!(
                    "{msg} Press Download and Yappatone sets it up for you (about 15 MB, from the OpenSAPI4 project), \
                     or point it at an opensapi4 program you already have."
                ),
                Some(RELEASES_URL),
            ));
        }
        if let Some(dir) = &self.voices_dir
            && !dir.is_dir()
        {
            return Err(SetupHint::new(
                format!("The OpenSAPI4 voices folder {} doesn't exist.", dir.display()),
                Some(RELEASES_URL),
            ));
        }
        Ok(())
    }

    fn voices(&self) -> anyhow::Result<Vec<VoiceInfo>> {
        Ok(self
            .voice_list()?
            .into_iter()
            .map(|v| VoiceInfo {
                name: match (&v.speaker, &v.engine) {
                    (Some(s), Some(e)) if e.eq_ignore_ascii_case("truvoice") && !v.name.contains(s.as_str()) => {
                        format!("{s} — {}", v.name)
                    }
                    _ => v.name.clone(),
                },
                id: v.name,
                language: v.language,
                gender: v.gender,
            })
            .collect())
    }

    fn params(&self, voice: Option<&str>) -> Vec<ParamSpec> {
        let known = voice.and_then(|name| {
            let list = self.voices.lock().ok()?.clone()?;
            list.into_iter().find(|v| v.name.eq_ignore_ascii_case(name))
        });
        let pitch = known.as_ref().and_then(|v| v.pitch).unwrap_or(Range { default: 130.0, min: 50.0, max: 400.0 });
        let speed = known.as_ref().and_then(|v| v.speed).unwrap_or(Range { default: 150.0, min: 30.0, max: 400.0 });
        vec![
            ParamSpec::int("pitch", "Pitch", pitch.min as i32, pitch.max as i32, pitch.default as i32, "Hz"),
            ParamSpec::int("speed", "Speed", speed.min as i32, speed.max as i32, speed.default as i32, "wpm"),
            ParamSpec::int("volume", "Volume", 0, 100, 100, "%"),
        ]
    }

    fn synthesize(&self, req: &TtsRequest, cancel: &Cancel) -> anyhow::Result<Pcm> {
        req.validate()?;
        // Load the voice list first so params() knows this voice's ranges.
        let _ = self.voice_list();
        let voice = req.voice.clone().filter(|v| !v.is_empty()).unwrap_or_else(|| "Sam".into());
        let params = self.params(Some(&voice));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut request = serde_json::json!({ "id": id, "voice": voice, "text": req.text });
        for spec in &params[..2] {
            if req.params.contains_key(&spec.id) {
                request[&spec.id] = Value::from(req.param(spec) as i64);
            }
        }
        if req.params.contains_key("volume") {
            let pct = req.param(&params[2]);
            request["volume"] = Value::from((pct / 100.0 * 65535.0).round() as i64);
        }

        let mut guard = self.stream.lock().unwrap_or_else(|e| e.into_inner());
        // One retry: the process may have died since the last request.
        for attempt in 0..2 {
            if guard.is_none() {
                *guard = Some(self.spawn()?);
            }
            let stream = guard.as_mut().expect("just spawned");
            match self.speak_on(stream, &request, id, cancel) {
                Ok(pcm) => return Ok(pcm),
                Err(e) if e.downcast_ref::<Cancelled>().is_some() => {
                    // Its output is now out of step with our requests: start afresh next time.
                    *guard = None;
                    return Err(e);
                }
                Err(e) if e.downcast_ref::<EngineError>().is_some() => return Err(e),
                Err(e) => {
                    *guard = None;
                    if attempt == 1 {
                        return Err(e);
                    }
                    log::warn!("OpenSAPI4 failed, restarting it: {e:#}");
                }
            }
        }
        unreachable!()
    }
}

/// An `error` message from OpenSAPI4: the request was bad, but the stream is fine.
#[derive(Debug)]
pub(crate) struct EngineError(pub String);

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OpenSAPI4: {}", self.0)
    }
}

impl std::error::Error for EngineError {}

#[derive(Debug, PartialEq)]
pub(crate) enum Message {
    Format { id: Option<u64>, sample_rate: u32, bits: u16, channels: u16 },
    Audio { id: Option<u64>, data: Vec<u8> },
    Event { id: Option<u64> },
    Done { id: Option<u64> },
    Error { id: Option<u64>, error: String },
    Other { id: Option<u64> },
}

impl Message {
    fn id(&self) -> Option<u64> {
        match self {
            Message::Format { id, .. }
            | Message::Audio { id, .. }
            | Message::Event { id }
            | Message::Done { id }
            | Message::Error { id, .. }
            | Message::Other { id } => *id,
        }
    }
}

/// Parse one line of `opensapi4 stream` output.
pub(crate) fn parse_message(line: &str) -> anyhow::Result<Message> {
    let v: Value = serde_json::from_str(line).with_context(|| format!("OpenSAPI4 sent something unexpected: {line}"))?;
    let id = v.get("id").and_then(Value::as_u64);
    let num = |key: &str| v.get(key).and_then(Value::as_u64);
    Ok(match v.get("type").and_then(Value::as_str).unwrap_or("") {
        "format" => Message::Format {
            id,
            sample_rate: num("sampleRate").context("format without a sample rate")? as u32,
            bits: num("bits").unwrap_or(16) as u16,
            channels: num("channels").unwrap_or(1).max(1) as u16,
        },
        "audio" => {
            let data = v.get("data").and_then(Value::as_str).context("audio without data (is -raw on?)")?;
            Message::Audio {
                id,
                data: base64::engine::general_purpose::STANDARD.decode(data).context("bad base64 audio from OpenSAPI4")?,
            }
        }
        "event" => Message::Event { id },
        "done" => Message::Done { id },
        "error" => Message::Error {
            id,
            error: v.get("error").and_then(Value::as_str).unwrap_or("unknown error").to_string(),
        },
        _ => Message::Other { id },
    })
}

/// Assembles one request's messages into audio.
#[derive(Default)]
pub(crate) struct Collector {
    format: Option<(u32, u16, u16)>,
    pcm: Vec<u8>,
}

impl Collector {
    /// Feed a message; returns the audio once the request is done.
    pub fn feed(&mut self, msg: Message) -> anyhow::Result<Option<Pcm>> {
        match msg {
            Message::Format { sample_rate, bits, channels, .. } => {
                anyhow::ensure!(bits == 8 || bits == 16, "OpenSAPI4 sent {bits}-bit audio");
                self.format = Some((sample_rate, bits, channels));
            }
            Message::Audio { data, .. } => self.pcm.extend_from_slice(&data),
            Message::Error { error, .. } => return Err(EngineError(error).into()),
            Message::Done { .. } => {
                let (sample_rate, bits, channels) = self.format.context("OpenSAPI4 sent audio without its format")?;
                let samples = if bits == 8 {
                    self.pcm.iter().map(|&s| u8_to_f32(s)).collect()
                } else {
                    i16le_to_f32(&self.pcm)
                };
                return Ok(Some(Pcm { sample_rate, channels, samples }));
            }
            Message::Event { .. } | Message::Other { .. } => {}
        }
        Ok(None)
    }
}

fn range(v: Option<&Value>) -> Option<Range> {
    let v = v?;
    let get = |keys: &[&str]| keys.iter().find_map(|k| v.get(*k).and_then(Value::as_f64)).map(|x| x as f32);
    let default = get(&["default", "Default"])?;
    let min = get(&["minimum", "min", "Minimum"]).unwrap_or(default);
    let max = get(&["maximum", "max", "Maximum"]).unwrap_or(default);
    (max >= min).then_some(Range { default: default.clamp(min, max), min, max })
}

fn non_empty(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Parse `opensapi4 voices -json`. Unknown shapes still yield whatever names they contain.
pub(crate) fn parse_voices(json: &str) -> anyhow::Result<Vec<Sapi4Voice>> {
    let v: Value = serde_json::from_str(json.trim()).context("OpenSAPI4 listed its voices in an unexpected form")?;
    let list = match &v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o
            .get("voices")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| o.values().cloned().collect()),
        _ => Vec::new(),
    };
    let voices: Vec<Sapi4Voice> = list
        .iter()
        .filter_map(|item| {
            let name = match item {
                Value::String(s) => Some(s.clone()),
                _ => non_empty(item.get("name")).or_else(|| non_empty(item.get("Name"))),
            }?;
            Some(Sapi4Voice {
                name,
                speaker: non_empty(item.get("speaker")),
                engine: non_empty(item.get("engine")),
                gender: non_empty(item.get("gender")),
                language: non_empty(item.get("language")),
                pitch: range(item.get("pitch")),
                speed: range(item.get("speed")),
            })
        })
        .collect();
    anyhow::ensure!(!voices.is_empty(), "OpenSAPI4 found no voices (is its voices folder in place?)");
    Ok(voices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_voice_list() {
        let json = r#"[
          {"name": "Sam", "engine": "microsoft", "gender": "male", "age": 30, "speaker": "Sam", "style": "",
           "language": "English", "sampleRate": 22050,
           "pitch": {"default": 100, "minimum": 50, "maximum": 300},
           "speed": {"default": 150, "minimum": 50, "maximum": 300}},
          {"name": "Adult Male #1, American English (TruVoice)", "engine": "truvoice", "speaker": "Peter",
           "pitch": {"default": 120}}
        ]"#;
        let v = parse_voices(json).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].pitch, Some(Range { default: 100.0, min: 50.0, max: 300.0 }));
        assert_eq!(v[1].speaker.as_deref(), Some("Peter"));
        assert_eq!(v[1].pitch.unwrap().max, 120.0);
        assert!(parse_voices("[]").is_err());
        assert_eq!(parse_voices(r#"{"voices": ["Mary"]}"#).unwrap()[0].name, "Mary");
    }

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    #[test]
    fn collects_16_bit_stream() {
        let lines = [
            r#"{"id":1,"type":"format","sampleRate":22050,"bits":16,"channels":1}"#.to_string(),
            r#"{"id":1,"type":"event","event":"textStarted","sample":0,"text":0}"#.to_string(),
            format!(r#"{{"id":1,"type":"audio","data":"{}"}}"#, b64(&[0x00, 0x40, 0x00, 0xC0])),
            format!(r#"{{"id":1,"type":"audio","data":"{}"}}"#, b64(&[0xFF, 0x7F])),
            r#"{"id":1,"type":"done","samples":3}"#.to_string(),
        ];
        let mut c = Collector::default();
        let mut out = None;
        for l in &lines {
            out = c.feed(parse_message(l).unwrap()).unwrap();
        }
        let pcm = out.expect("done gives audio");
        assert_eq!(pcm.sample_rate, 22050);
        assert_eq!(pcm.samples.len(), 3);
        assert_eq!(pcm.samples[0], 0.5);
        assert_eq!(pcm.samples[1], -0.5);
    }

    #[test]
    fn collects_8_bit_stream() {
        let mut c = Collector::default();
        c.feed(parse_message(r#"{"id":7,"type":"format","sampleRate":8000,"bits":8,"channels":1}"#).unwrap()).unwrap();
        c.feed(parse_message(&format!(r#"{{"id":7,"type":"audio","data":"{}"}}"#, b64(&[128, 0, 255]))).unwrap())
            .unwrap();
        let pcm = c.feed(parse_message(r#"{"id":7,"type":"done","samples":3}"#).unwrap()).unwrap().unwrap();
        assert_eq!(pcm.sample_rate, 8000);
        assert_eq!(pcm.samples[0], 0.0);
        assert_eq!(pcm.samples[1], -1.0);
    }

    #[test]
    fn error_message() {
        let msg = parse_message(r#"{"id":2,"type":"error","error":"unknown voice \"Bob\""}"#).unwrap();
        assert_eq!(msg.id(), Some(2));
        let err = Collector::default().feed(msg).unwrap_err();
        assert!(err.downcast_ref::<EngineError>().is_some());
        assert!(err.to_string().contains("unknown voice"));
        assert!(parse_message("not json").is_err());
    }

    #[test]
    fn unavailable_without_program() {
        let e = Sapi4::new(Some(PathBuf::from("/nowhere/opensapi4")), None);
        let hint = e.check().unwrap_err();
        assert_eq!(hint.url.as_deref(), Some(RELEASES_URL));
        // Default ranges are still offered.
        assert_eq!(e.params(Some("Sam")).len(), 3);
    }
}
