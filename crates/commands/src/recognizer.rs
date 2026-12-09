//! Offline speech recognition with [Vosk](https://alphacephei.com/vosk/), loaded at runtime.
//!
//! The Vosk library isn't linked: it's opened with `libloading` when voice commands are
//! switched on, so Yappatone builds and runs without it. A small model (~40 MB) is enough for
//! commands, because recognition is limited to the phrases you set up (a "grammar").

use std::ffi::{CStr, CString, c_char, c_float, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use anyhow::{Context, anyhow, bail};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use serde::Deserialize;

use crate::model::CommandSet;
use crate::phrases::{self, MatchOptions, Matcher};

/// The sample rate Vosk models expect.
pub const RECOGNIZER_RATE: u32 = 16_000;

/// The Vosk library's file name on this platform.
pub const LIB_NAME: &str = if cfg!(windows) {
    "libvosk.dll"
} else if cfg!(target_os = "macos") {
    "libvosk.dylib"
} else {
    "libvosk.so"
};

type ModelNew = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type ModelFree = unsafe extern "C" fn(*mut c_void);
type RecNew = unsafe extern "C" fn(*mut c_void, c_float) -> *mut c_void;
type RecNewGrm = unsafe extern "C" fn(*mut c_void, c_float, *const c_char) -> *mut c_void;
type RecSetInt = unsafe extern "C" fn(*mut c_void, c_int);
type RecAcceptF = unsafe extern "C" fn(*mut c_void, *const c_float, c_int) -> c_int;
type RecString = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type RecVoid = unsafe extern "C" fn(*mut c_void);
type SetLogLevel = unsafe extern "C" fn(c_int);

/// The Vosk C functions we use.
struct Api {
    model_new: ModelNew,
    model_free: ModelFree,
    rec_new: RecNew,
    rec_new_grm: RecNewGrm,
    rec_set_words: RecSetInt,
    rec_accept: RecAcceptF,
    rec_result: RecString,
    rec_partial: RecString,
    rec_final: RecString,
    rec_reset: RecVoid,
    rec_free: RecVoid,
    // Keeps the function pointers above valid.
    _lib: libloading::Library,
}

impl Api {
    fn load(path: &Path) -> anyhow::Result<Self> {
        // SAFETY: loading a library runs its initialisers; libvosk's are benign. The symbols are
        // looked up with the signatures documented in vosk_api.h.
        unsafe {
            let lib = libloading::Library::new(path).with_context(|| format!("loading {}", path.display()))?;
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get($name).map_err(|e| anyhow!("{} is missing {}: {e}", path.display(), String::from_utf8_lossy($name)))?
                };
            }
            let set_log: SetLogLevel = sym!(b"vosk_set_log_level");
            set_log(-1);
            Ok(Api {
                model_new: sym!(b"vosk_model_new"),
                model_free: sym!(b"vosk_model_free"),
                rec_new: sym!(b"vosk_recognizer_new"),
                rec_new_grm: sym!(b"vosk_recognizer_new_grm"),
                rec_set_words: sym!(b"vosk_recognizer_set_words"),
                rec_accept: sym!(b"vosk_recognizer_accept_waveform_f"),
                rec_result: sym!(b"vosk_recognizer_result"),
                rec_partial: sym!(b"vosk_recognizer_partial_result"),
                rec_final: sym!(b"vosk_recognizer_final_result"),
                rec_reset: sym!(b"vosk_recognizer_reset"),
                rec_free: sym!(b"vosk_recognizer_free"),
                _lib: lib,
            })
        }
    }
}

/// Where to look for the Vosk library: `explicit`, next to the executable, then in each of
/// `search_dirs` and their `vosk` subfolder. `None` means "let the system find it".
pub fn find_library(explicit: Option<&Path>, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(dir);
    }
    for d in search_dirs {
        dirs.push(d.clone());
        dirs.push(d.join("vosk"));
    }
    dirs.into_iter().map(|d| d.join(LIB_NAME)).find(|p| p.is_file())
}

struct ModelInner {
    api: Arc<Api>,
    ptr: *mut c_void,
}

// SAFETY: a Vosk model is immutable after loading and documented as shareable between
// recognizers on different threads.
unsafe impl Send for ModelInner {}
unsafe impl Sync for ModelInner {}

impl Drop for ModelInner {
    fn drop(&mut self) {
        // SAFETY: ptr came from vosk_model_new and every recognizer holds an Arc to us, so none outlives it.
        unsafe { (self.api.model_free)(self.ptr) }
    }
}

/// The loaded Vosk library and a model.
#[derive(Clone)]
pub struct Vosk {
    model: Arc<ModelInner>,
    /// The library file that was loaded.
    pub library: PathBuf,
}

impl Vosk {
    /// Load the library (see [`find_library`]) and the model folder.
    pub fn load(lib: Option<&Path>, search_dirs: &[PathBuf], model_dir: &Path) -> anyhow::Result<Self> {
        let path = find_library(lib, search_dirs).unwrap_or_else(|| PathBuf::from(LIB_NAME));
        let api = Arc::new(Api::load(&path).with_context(|| {
            format!("the speech recognizer ({LIB_NAME}) couldn't be loaded; download it from Setup or put it next to Yappatone")
        })?);
        if !model_dir.join("am").exists() && !model_dir.join("conf").exists() {
            bail!("{} doesn't look like a Vosk model folder", model_dir.display());
        }
        let c = CString::new(model_dir.to_string_lossy().as_bytes()).context("model path contains a NUL byte")?;
        // SAFETY: valid C string; returns NULL on failure.
        let ptr = unsafe { (api.model_new)(c.as_ptr()) };
        if ptr.is_null() {
            bail!("Vosk couldn't load the model in {}", model_dir.display());
        }
        Ok(Self { model: Arc::new(ModelInner { api, ptr }), library: path })
    }

    /// A recognizer limited to `grammar` phrases (plus "[unk]"), or free dictation with `None`.
    pub fn recognizer(&self, grammar: Option<&[String]>) -> anyhow::Result<Recognizer> {
        let api = &self.model.api;
        let ptr = match grammar {
            Some(phrases) => {
                let json = CString::new(phrases::vosk_grammar(phrases))?;
                // SAFETY: model pointer valid for our lifetime; grammar is a valid C string.
                unsafe { (api.rec_new_grm)(self.model.ptr, RECOGNIZER_RATE as c_float, json.as_ptr()) }
            }
            // SAFETY: as above.
            None => unsafe { (api.rec_new)(self.model.ptr, RECOGNIZER_RATE as c_float) },
        };
        if ptr.is_null() {
            bail!("Vosk couldn't create a recognizer");
        }
        // SAFETY: valid recognizer.
        unsafe { (api.rec_set_words)(ptr, 1) };
        Ok(Recognizer { model: self.model.clone(), ptr, scratch: Vec::new() })
    }
}

/// What was recognised in one utterance.
#[derive(Debug, Clone, PartialEq)]
pub struct Recognition {
    pub text: String,
    /// Average word confidence (0..1), when the model reports it.
    pub confidence: Option<f32>,
}

/// One recognizer. Not shareable between threads at the same time, but may move between them.
pub struct Recognizer {
    model: Arc<ModelInner>,
    ptr: *mut c_void,
    scratch: Vec<f32>,
}

// SAFETY: a Vosk recognizer may be used from any thread as long as calls aren't concurrent,
// which `&mut self` on every call guarantees.
unsafe impl Send for Recognizer {}

impl Recognizer {
    fn api(&self) -> &Api {
        &self.model.api
    }

    fn read(&self, f: RecString) -> String {
        // SAFETY: Vosk returns a NUL-terminated string owned by the recognizer, valid until the next call.
        unsafe {
            let p = f(self.ptr);
            if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
        }
    }

    /// Feed 16 kHz mono audio (-1..1). Returns a result when an utterance ends.
    pub fn accept(&mut self, samples: &[f32]) -> Option<Recognition> {
        // Vosk's float API expects 16-bit sample values.
        self.scratch.clear();
        self.scratch.extend(samples.iter().map(|s| s.clamp(-1.0, 1.0) * 32767.0));
        let mut ended = false;
        for chunk in self.scratch.chunks(8000) {
            // SAFETY: pointer/length describe a valid slice.
            let r = unsafe { (self.api().rec_accept)(self.ptr, chunk.as_ptr(), chunk.len() as c_int) };
            if r == 1 {
                ended = true;
            }
        }
        if ended { parse_result(&self.read(self.api().rec_result)) } else { None }
    }

    /// What's been heard so far in the current utterance.
    pub fn partial(&self) -> String {
        parse_partial(&self.read(self.api().rec_partial))
    }

    /// End the utterance now (e.g. push-to-talk released) and return what was heard.
    pub fn finish(&mut self) -> Option<Recognition> {
        parse_result(&self.read(self.api().rec_final))
    }

    pub fn reset(&mut self) {
        // SAFETY: valid recognizer.
        unsafe { (self.api().rec_reset)(self.ptr) }
    }
}

impl Drop for Recognizer {
    fn drop(&mut self) {
        // SAFETY: ptr came from vosk_recognizer_new*; the model outlives it through the Arc.
        unsafe { (self.api().rec_free)(self.ptr) }
    }
}

#[derive(Deserialize)]
struct WordJson {
    #[serde(default)]
    conf: Option<f32>,
    #[serde(default)]
    word: String,
}

#[derive(Deserialize)]
struct ResultJson {
    #[serde(default)]
    text: String,
    #[serde(default)]
    result: Vec<WordJson>,
}

/// Parse a Vosk result: `{"text": "...", "result": [{"word":..,"conf":..}]}`.
/// Empty results and pure "[unk]" are `None`.
pub fn parse_result(json: &str) -> Option<Recognition> {
    let r: ResultJson = serde_json::from_str(json).ok()?;
    let text = r.text.split_whitespace().filter(|w| *w != "[unk]").collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    let confs: Vec<f32> = r.result.iter().filter(|w| w.word != "[unk]").filter_map(|w| w.conf).collect();
    let confidence = (!confs.is_empty()).then(|| confs.iter().sum::<f32>() / confs.len() as f32);
    Some(Recognition { text, confidence })
}

/// Parse a partial result: `{"partial": "..."}`.
pub fn parse_partial(json: &str) -> String {
    #[derive(Deserialize)]
    struct P {
        #[serde(default)]
        partial: String,
    }
    serde_json::from_str::<P>(json).map(|p| p.partial).unwrap_or_default()
}

// ---------- resampling ----------

/// Streaming downsampler to 16 kHz: a 2nd-order low-pass at ~7 kHz, then linear interpolation.
pub struct Downsampler {
    step: f64,
    pos: f64,
    prev: f32,
    b: [f32; 3],
    a: [f32; 2],
    z: [f32; 2],
    passthrough: bool,
}

impl Downsampler {
    pub fn new(input_rate: u32) -> Self {
        let sr = input_rate.max(1) as f32;
        let fc = (7000.0f32).min(sr * 0.45);
        let w0 = 2.0 * std::f32::consts::PI * fc / sr;
        let (s, c) = w0.sin_cos();
        let alpha = s / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        Self {
            step: input_rate as f64 / RECOGNIZER_RATE as f64,
            pos: 0.0,
            prev: 0.0,
            b: [(1.0 - c) / 2.0 / a0, (1.0 - c) / a0, (1.0 - c) / 2.0 / a0],
            a: [-2.0 * c / a0, (1.0 - alpha) / a0],
            z: [0.0; 2],
            passthrough: input_rate == RECOGNIZER_RATE,
        }
    }

    /// Convert a block, appending 16 kHz samples to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.passthrough {
            out.extend_from_slice(input);
            return;
        }
        for &x in input {
            // Low-pass (transposed direct form II).
            let y = self.b[0] * x + self.z[0];
            self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
            self.z[1] = self.b[2] * x - self.a[1] * y;
            // pos is the next output's position relative to this input sample (prev at -1).
            while self.pos <= 0.0 {
                let frac = (self.pos + 1.0) as f32;
                out.push(self.prev + (y - self.prev) * frac);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = y;
        }
    }
}

// ---------- background listener ----------

/// When the listener acts on what it hears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenMode {
    /// Always listening.
    Always,
    /// Only while [`Listener::set_active`] is true (a held key).
    PushToTalk,
    /// Only utterances that start with this word or phrase, e.g. "computer".
    WakeWord(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListenerConfig {
    pub mode: ListenMode,
    /// Ignore recognitions below this average word confidence (0..1).
    pub min_confidence: f32,
    pub matching: MatchOptions,
}

impl Default for ListenerConfig {
    fn default() -> Self {
        Self { mode: ListenMode::Always, min_confidence: 0.5, matching: MatchOptions::default() }
    }
}

/// What the listener reports.
#[derive(Debug, Clone, PartialEq)]
pub enum ListenerEvent {
    /// An utterance ended. `command` is the matched command id, if any.
    Heard { text: String, confidence: Option<f32>, command: Option<String> },
    /// Words recognised so far in the current utterance.
    Partial(String),
    Error(String),
}

enum Control {
    Commands(Box<CommandSet>),
    Config(ListenerConfig),
    Stop,
}

/// Listens on a background thread. Feed it mic audio with [`Listener::push`].
pub struct Listener {
    audio: Sender<(Vec<f32>, u32)>,
    control: Sender<Control>,
    events: Receiver<ListenerEvent>,
    active: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    pub fn start(vosk: Vosk, commands: &CommandSet, config: ListenerConfig) -> Self {
        let (audio_tx, audio_rx) = bounded::<(Vec<f32>, u32)>(128);
        let (ctl_tx, ctl_rx) = unbounded();
        let (ev_tx, ev_rx) = unbounded();
        let active = Arc::new(AtomicBool::new(false));
        let enabled = Arc::new(AtomicBool::new(true));
        let worker = Worker {
            vosk,
            commands: commands.clone(),
            config,
            events: ev_tx,
            active: active.clone(),
            enabled: enabled.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("yappatone-listener".into())
            .spawn(move || worker.run(audio_rx, ctl_rx))
            .ok();
        Self { audio: audio_tx, control: ctl_tx, events: ev_rx, active, enabled, thread }
    }

    /// Feed mic audio (mono, any sample rate). Drops audio rather than block if the thread is behind.
    pub fn push(&self, samples: &[f32], sample_rate: u32) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        if let Err(TrySendError::Full(_)) = self.audio.try_send((samples.to_vec(), sample_rate)) {
            log::debug!("listener is behind; dropping audio");
        }
    }

    pub fn events(&self) -> &Receiver<ListenerEvent> {
        &self.events
    }

    /// Push-to-talk gate.
    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Relaxed);
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    /// Replace the commands (and the recognizer's grammar).
    pub fn update_commands(&self, commands: &CommandSet) {
        let _ = self.control.send(Control::Commands(Box::new(commands.clone())));
    }

    pub fn set_config(&self, config: ListenerConfig) {
        let _ = self.control.send(Control::Config(config));
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.control.send(Control::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Worker {
    vosk: Vosk,
    commands: CommandSet,
    config: ListenerConfig,
    events: Sender<ListenerEvent>,
    active: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
}

impl Worker {
    fn grammar(&self, matcher: &Matcher) -> Vec<String> {
        let variants = matcher.variants();
        match &self.config.mode {
            ListenMode::WakeWord(w) => {
                let w = phrases::normalize(w);
                variants.iter().map(|v| format!("{w} {v}")).chain(std::iter::once(w.clone())).collect()
            }
            _ => variants,
        }
    }

    fn build(&self) -> (Matcher, Option<Recognizer>) {
        let matcher = Matcher::from_commands(&self.commands, self.config.matching);
        for w in &matcher.warnings {
            let _ = self.events.send(ListenerEvent::Error(w.clone()));
        }
        if matcher.is_empty() {
            return (matcher, None);
        }
        match self.vosk.recognizer(Some(&self.grammar(&matcher))) {
            Ok(r) => (matcher, Some(r)),
            Err(e) => {
                let _ = self.events.send(ListenerEvent::Error(format!("{e:#}")));
                (matcher, None)
            }
        }
    }

    fn handle(&self, matcher: &Matcher, r: Recognition) {
        if r.confidence.is_some_and(|c| c < self.config.min_confidence) {
            let _ = self.events.send(ListenerEvent::Heard { text: r.text, confidence: r.confidence, command: None });
            return;
        }
        let spoken = match &self.config.mode {
            ListenMode::WakeWord(w) => phrases::strip_wake_word(&r.text, w),
            _ => Some(r.text.clone()),
        };
        let command = spoken.and_then(|s| matcher.find(&s)).map(|m| m.command_id);
        let _ = self.events.send(ListenerEvent::Heard { text: r.text, confidence: r.confidence, command });
    }

    fn run(mut self, audio: Receiver<(Vec<f32>, u32)>, control: Receiver<Control>) {
        let (mut matcher, mut rec) = self.build();
        let mut down: Option<(u32, Downsampler)> = None;
        let mut buf = Vec::with_capacity(4096);
        let mut was_active = false;
        let mut last_partial = String::new();
        loop {
            crossbeam_channel::select! {
                recv(control) -> msg => match msg {
                    Ok(Control::Commands(c)) => {
                        self.commands = *c;
                        (matcher, rec) = self.build();
                    }
                    Ok(Control::Config(c)) => {
                        self.config = c;
                        (matcher, rec) = self.build();
                    }
                    Ok(Control::Stop) | Err(_) => return,
                },
                recv(audio) -> msg => {
                    let Ok((samples, rate)) = msg else { return };
                    let Some(r) = rec.as_mut() else { continue };
                    if !self.enabled.load(Ordering::Relaxed) {
                        continue;
                    }
                    let gated = self.config.mode == ListenMode::PushToTalk;
                    let active = !gated || self.active.load(Ordering::Relaxed);
                    if !active {
                        if was_active {
                            // Key released: whatever was said is the utterance.
                            was_active = false;
                            if let Some(res) = r.finish() {
                                self.handle(&matcher, res);
                            }
                            r.reset();
                        }
                        continue;
                    }
                    was_active = true;
                    if down.as_ref().is_none_or(|(r, _)| *r != rate) {
                        down = Some((rate, Downsampler::new(rate)));
                    }
                    buf.clear();
                    down.as_mut().unwrap().1.process(&samples, &mut buf);
                    match r.accept(&buf) {
                        Some(res) => {
                            last_partial.clear();
                            self.handle(&matcher, res);
                        }
                        None => {
                            let p = r.partial();
                            if p != last_partial {
                                last_partial = p.clone();
                                if !p.is_empty() {
                                    let _ = self.events.send(ListenerEvent::Partial(p));
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_results() {
        let r = parse_result(r#"{"result":[{"conf":0.9,"end":1.0,"start":0.5,"word":"open"},{"conf":0.7,"end":1.2,"start":1.0,"word":"map"}],"text":"open map"}"#).unwrap();
        assert_eq!(r.text, "open map");
        assert!((r.confidence.unwrap() - 0.8).abs() < 1e-6);
        assert_eq!(parse_result(r#"{"text": "open map"}"#).unwrap().confidence, None);
        assert!(parse_result(r#"{"text": ""}"#).is_none());
        assert!(parse_result(r#"{"text": "[unk]"}"#).is_none());
        assert_eq!(parse_result(r#"{"text": "[unk] open map"}"#).unwrap().text, "open map");
        assert!(parse_result("not json").is_none());
        assert_eq!(parse_partial(r#"{"partial": "open the"}"#), "open the");
        assert_eq!(parse_partial("{}"), "");
    }

    #[test]
    fn downsampler_ratio() {
        for rate in [48_000u32, 44_100, 22_050, 16_000] {
            let mut d = Downsampler::new(rate);
            let input: Vec<f32> = (0..rate as usize).map(|i| (i as f32 * 0.01).sin()).collect();
            let mut out = Vec::new();
            for chunk in input.chunks(480) {
                d.process(chunk, &mut out);
            }
            assert!((out.len() as i64 - 16_000).abs() <= 2, "{rate}: {}", out.len());
        }
    }

    #[test]
    fn downsampler_keeps_low_tones() {
        let mut d = Downsampler::new(48_000);
        let input: Vec<f32> = (0..48_000).map(|i| (2.0 * std::f32::consts::PI * 300.0 * i as f32 / 48_000.0).sin()).collect();
        let mut out = Vec::new();
        d.process(&input, &mut out);
        let peak = out[8000..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((0.9..1.1).contains(&peak), "{peak}");
    }

    #[test]
    fn missing_library_is_a_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = Vosk::load(Some(&dir.path().join("nope.so")), &[], dir.path()).err().unwrap();
        assert!(format!("{err:#}").contains("couldn't be loaded"));
    }

    /// Needs libvosk and a model: set YAPPATONE_VOSK_DIR to a folder holding both
    /// (`libvosk.so` and a `model` folder).
    #[test]
    #[ignore]
    fn vosk_loads_and_hears_silence() {
        let dir = PathBuf::from(std::env::var("YAPPATONE_VOSK_DIR").expect("set YAPPATONE_VOSK_DIR"));
        let vosk = Vosk::load(None, std::slice::from_ref(&dir), &dir.join("model")).unwrap();
        let mut rec = vosk.recognizer(Some(&["open [the] map".to_string()])).unwrap();
        let silence = vec![0.0f32; 16_000 * 2];
        let mut got = rec.accept(&silence);
        if got.is_none() {
            got = rec.finish();
        }
        assert!(got.is_none(), "silence recognised as {got:?}");
        let mut set = CommandSet::default();
        set.profiles.push(crate::model::Profile::example());
        let listener = Listener::start(vosk, &set, ListenerConfig::default());
        listener.push(&vec![0.0; 48_000], 48_000);
        std::thread::sleep(std::time::Duration::from_millis(300));
        while let Ok(ev) = listener.events().try_recv() {
            assert!(!matches!(ev, ListenerEvent::Error(_)), "{ev:?}");
        }
    }

    /// Recognises real speech: YAPPATONE_VOSK_RAW is 16 kHz mono s16le audio of
    /// "please open the map".
    #[test]
    #[ignore]
    fn vosk_recognises_a_command() {
        let dir = PathBuf::from(std::env::var("YAPPATONE_VOSK_DIR").expect("set YAPPATONE_VOSK_DIR"));
        let raw = std::fs::read(std::env::var("YAPPATONE_VOSK_RAW").expect("set YAPPATONE_VOSK_RAW")).unwrap();
        let mut audio: Vec<f32> = raw.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b) as f32 / 32768.0).collect();
        audio.extend(std::iter::repeat_n(0.0, 16_000));
        let vosk = Vosk::load(None, std::slice::from_ref(&dir), &dir.join("model")).unwrap();
        let mut set = CommandSet::default();
        let mut p = crate::model::Profile::example();
        p.commands.push(crate::model::Command { id: "map".into(), phrases: vec!["open [the] map".into()], ..Default::default() });
        set.profiles.push(p);
        let matcher = Matcher::from_commands(&set, MatchOptions::default());
        let mut rec = vosk.recognizer(Some(&matcher.variants())).unwrap();
        let mut heard = None;
        for chunk in audio.chunks(1600) {
            if let Some(r) = rec.accept(chunk) {
                heard = Some(r);
            }
        }
        let heard = heard.or_else(|| rec.finish()).expect("nothing recognised");
        eprintln!("heard {heard:?}");
        assert_eq!(matcher.find(&heard.text).map(|m| m.command_id).as_deref(), Some("map"));
    }
}
