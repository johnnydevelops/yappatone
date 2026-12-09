//! The realtime mixer. Pure and device-independent so it can be tested headless.
//!
//! Signal flow per block:
//! ```text
//! mic ─┬─ (rec test capture)
//!      ├─ [loop test replaces mic]
//!      └─ input gain → pre chain → voice preset → post chain → voice gain ─┐
//!                                                                         ├─ mic out (virtual mic)
//! sounds/TTS ── per-sound gain/speed ── "to mic" bus × sfx-to-mic gain ───┘
//!            └─ "to me" bus × sfx-to-me gain ─────────────────────────────┐
//! listen-to-self (processed / raw / split) × sidetone, delayed ───────────┴─ monitor (headphones)
//! ```

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use serde::{Deserialize, Serialize};

use super::stats::{MAX_ACTIVE, SCOPE_LEN, Stats};
use crate::chain::Chain;
use crate::dsp::util::{DelayLine, Smoothed};
use crate::sounds::SoundData;

/// Which chain a command targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChainSlot {
    Pre,
    Voice,
    Post,
}

/// What "Hear Myself" plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MonitorSource {
    /// The voice with effects, as others hear it.
    #[default]
    Processed,
    /// The mic without effects.
    Raw,
    /// Raw in the left ear, processed in the right.
    Split,
}

/// Global switches from the top bar and the Listen to Self popover.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Flags {
    /// Apply the voice effects. Off = clean mic.
    pub voice_fx: bool,
    /// Send the mic to the virtual mic at all.
    pub mic_live: bool,
    /// Play your own voice in the monitor.
    pub hear_myself: bool,
    /// Private / rehearse: the virtual mic gets silence, you still hear everything.
    pub private: bool,
    pub monitor_source: MonitorSource,
    /// Kill signal: hard mute of everything.
    pub killed: bool,
    /// Mute the monitor automatically when it looks like feedback (speakers into mic).
    pub feedback_guard: bool,
    /// App audio passthrough goes to the virtual mic.
    pub passthrough_to_mic: bool,
    /// …and to your headphones (moved apps are otherwise silent for you).
    pub passthrough_to_me: bool,
}

impl Default for Flags {
    fn default() -> Self {
        Self {
            voice_fx: true,
            mic_live: true,
            hear_myself: false,
            private: false,
            monitor_source: MonitorSource::Processed,
            killed: false,
            feedback_guard: true,
            passthrough_to_mic: true,
            passthrough_to_me: true,
        }
    }
}

/// Mixer levels, in dB unless noted.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Levels {
    pub input_db: f32,
    pub voice_db: f32,
    pub sfx_to_mic_db: f32,
    pub sfx_to_me_db: f32,
    /// Listen-to-self volume.
    pub sidetone_db: f32,
    /// Extra delay on listen-to-self, in milliseconds.
    pub monitor_delay_ms: f32,
    pub monitor_db: f32,
    /// App audio passthrough level.
    pub passthrough_db: f32,
}

impl Default for Levels {
    fn default() -> Self {
        Self {
            input_db: 0.0,
            voice_db: 0.0,
            sfx_to_mic_db: 0.0,
            sfx_to_me_db: -6.0,
            sidetone_db: 0.0,
            monitor_delay_ms: 0.0,
            monitor_db: 0.0,
            passthrough_db: 0.0,
        }
    }
}

/// How a sound reacts when triggered while it's already playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PlayMode {
    /// Stop the playing copy and start again.
    #[default]
    Restart,
    /// Start another copy on top.
    Overlap,
    /// Stop if playing, otherwise start.
    Toggle,
    /// Play while the hotkey is held (the UI sends `Stop` on release).
    Hold,
}

impl PlayMode {
    pub const ALL: [PlayMode; 4] = [PlayMode::Restart, PlayMode::Overlap, PlayMode::Toggle, PlayMode::Hold];
    pub const NAMES: [&'static str; 4] = ["Restart", "Overlap", "Toggle", "Hold"];
}

/// A request to play a sound.
#[derive(Debug, Clone)]
pub struct PlayRequest {
    /// Identifies the sound for stop/update/toggle; any stable number.
    pub key: u64,
    pub data: Arc<SoundData>,
    pub gain_db: f32,
    pub speed: f32,
    pub looping: bool,
    pub to_mic: bool,
    pub to_me: bool,
    /// Trim, in frames of `data`.
    pub start: usize,
    pub end: usize,
    pub mode: PlayMode,
    /// Mix into the voice before the effects (so speech gets the current voice) instead of
    /// straight onto the sound buses. "To me" still plays it unprocessed in the headphones.
    pub through_fx: bool,
}

/// Commands from the UI thread to the audio thread.
pub enum EngineCmd {
    SetChain(ChainSlot, Box<Chain>),
    SetParam { slot: ChainSlot, module: usize, param: usize, value: f32 },
    SetEnabled { slot: ChainSlot, module: usize, enabled: bool },
    SetFlags(Flags),
    SetLevels(Levels),
    Play(Box<PlayRequest>),
    Stop { key: u64 },
    /// Change volume/speed of a playing sound.
    Update { key: u64, gain_db: f32, speed: f32 },
    StopAll,
    /// Start recording the raw mic into this buffer (its capacity is the max length).
    StartRecTest(Vec<f32>),
    /// Stop recording; the buffer comes back as [`Returned::RecTest`].
    StopRecTest,
    /// Replace the mic with this recording (sent through the effects to the monitor only).
    StartLoopTest { audio: Arc<Vec<f32>>, looping: bool },
    StopLoopTest,
    /// Clear all effect state (delay tails, reverbs…).
    ResetDsp,
}

/// Things the audio thread hands back so they're freed off the audio thread.
pub enum Returned {
    Chain(Box<Chain>),
    Sound(Arc<SoundData>),
    RecTest(Vec<f32>),
    LoopTest(Arc<Vec<f32>>),
    /// A loop test that wasn't looping reached its end.
    LoopTestEnded,
    /// The feedback guard muted the monitor.
    FeedbackDetected,
}

struct Voice {
    key: u64,
    data: Arc<SoundData>,
    pos: f64,
    /// Source frames per output frame.
    rate: f64,
    speed: f32,
    start: f64,
    end: f64,
    looping: bool,
    to_mic: bool,
    to_me: bool,
    through_fx: bool,
    gain: Smoothed,
    /// Frames left in a fade-out before the voice stops, if stopping.
    fade: Option<u32>,
    started_at: u64,
}

const FADE_FRAMES: u32 = 256;

pub struct Processor {
    sample_rate: f32,
    max_block: usize,
    pre: Box<Chain>,
    voice: Box<Chain>,
    post: Box<Chain>,
    flags: Flags,
    levels: Levels,
    input_gain: Smoothed,
    voice_gain: Smoothed,
    sfx_mic_gain: Smoothed,
    sfx_me_gain: Smoothed,
    sidetone_gain: Smoothed,
    monitor_gain: Smoothed,
    pass_gain: Smoothed,
    /// Fades the virtual mic in/out for private mode, mic live and kill.
    mic_gate: Smoothed,
    /// "Mic" switch: mutes the microphone itself, so speech through the effects still plays.
    mic_in_gate: Smoothed,
    fx_voices: Vec<f32>,
    monitor_delay: DelayLine,
    monitor_delay_raw: DelayLine,
    voices: Vec<Voice>,
    // Scratch buffers, allocated once.
    raw: Vec<f32>,
    wet: Vec<f32>,
    sfx_mic: Vec<f32>,
    sfx_me: Vec<f32>,
    rec: Option<Vec<f32>>,
    loop_test: Option<(Arc<Vec<f32>>, usize, bool)>,
    frame_counter: u64,
    scope_acc: f32,
    scope_count: usize,
    hot_frames: u32,
    clip: Option<super::clip::SharedClip>,
    mic_tap: Option<rtrb::Producer<f32>>,
}

impl Processor {
    pub fn new(sample_rate: f32, max_block: usize) -> Self {
        let max_block = max_block.max(64);
        let mk = |db: f32| {
            let mut s = Smoothed::new(crate::db_to_lin(db));
            s.set_time(15.0, sample_rate);
            s
        };
        let levels = Levels::default();
        let mut p = Self {
            sample_rate,
            max_block,
            pre: Box::new(Chain::empty()),
            voice: Box::new(Chain::empty()),
            post: Box::new(Chain::empty()),
            flags: Flags::default(),
            levels,
            input_gain: mk(levels.input_db),
            voice_gain: mk(levels.voice_db),
            sfx_mic_gain: mk(levels.sfx_to_mic_db),
            sfx_me_gain: mk(levels.sfx_to_me_db),
            sidetone_gain: mk(levels.sidetone_db),
            monitor_gain: mk(levels.monitor_db),
            pass_gain: mk(levels.passthrough_db),
            mic_gate: mk(0.0),
            mic_in_gate: mk(0.0),
            fx_voices: vec![0.0; max_block * 2],
            monitor_delay: DelayLine::new(sample_rate as usize + 1),
            monitor_delay_raw: DelayLine::new(sample_rate as usize + 1),
            voices: Vec::with_capacity(MAX_ACTIVE),
            raw: vec![0.0; max_block],
            wet: vec![0.0; max_block],
            sfx_mic: vec![0.0; max_block * 2],
            sfx_me: vec![0.0; max_block * 2],
            rec: None,
            loop_test: None,
            frame_counter: 0,
            scope_acc: 0.0,
            scope_count: 0,
            hot_frames: 0,
            clip: None,
            mic_tap: None,
        };
        p.apply_flags();
        p
    }

    /// Where to keep the last 30 seconds of the virtual mic.
    pub fn set_clip(&mut self, clip: super::clip::SharedClip) {
        self.clip = Some(clip);
    }

    /// Where to copy the raw mic for speech recognition (dropped when the reader falls behind).
    pub fn set_mic_tap(&mut self, tap: rtrb::Producer<f32>) {
        self.mic_tap = Some(tap);
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn max_block(&self) -> usize {
        self.max_block
    }

    fn apply_flags(&mut self) {
        self.mic_gate.set(gate_target(&self.flags, self.loop_test.is_some()));
        self.mic_in_gate.set(if self.flags.mic_live { 1.0 } else { 0.0 });
    }

    fn apply_levels(&mut self) {
        let l = self.levels;
        self.input_gain.set(crate::db_to_lin(l.input_db));
        self.voice_gain.set(crate::db_to_lin(l.voice_db));
        self.sfx_mic_gain.set(crate::db_to_lin(l.sfx_to_mic_db));
        self.sfx_me_gain.set(crate::db_to_lin(l.sfx_to_me_db));
        self.sidetone_gain.set(crate::db_to_lin(l.sidetone_db));
        self.monitor_gain.set(crate::db_to_lin(l.monitor_db));
        self.pass_gain.set(crate::db_to_lin(l.passthrough_db));
    }

    fn chain_mut(&mut self, slot: ChainSlot) -> &mut Box<Chain> {
        match slot {
            ChainSlot::Pre => &mut self.pre,
            ChainSlot::Voice => &mut self.voice,
            ChainSlot::Post => &mut self.post,
        }
    }

    /// Apply one command. `ret` receives anything that must be freed elsewhere.
    pub fn handle(&mut self, cmd: EngineCmd, ret: &mut impl FnMut(Returned)) {
        match cmd {
            EngineCmd::SetChain(slot, chain) => {
                let old = std::mem::replace(self.chain_mut(slot), chain);
                ret(Returned::Chain(old));
            }
            EngineCmd::SetParam { slot, module, param, value } => self.chain_mut(slot).set_param(module, param, value),
            EngineCmd::SetEnabled { slot, module, enabled } => self.chain_mut(slot).set_enabled(module, enabled),
            EngineCmd::SetFlags(f) => {
                if f.killed && !self.flags.killed {
                    self.reset_dsp();
                }
                self.flags = f;
                self.apply_flags();
            }
            EngineCmd::SetLevels(l) => {
                self.levels = l;
                self.apply_levels();
            }
            EngineCmd::Play(req) => self.play(*req, ret),
            EngineCmd::Stop { key } => {
                for v in self.voices.iter_mut().filter(|v| v.key == key) {
                    v.fade.get_or_insert(FADE_FRAMES);
                }
            }
            EngineCmd::Update { key, gain_db, speed } => {
                for v in self.voices.iter_mut().filter(|v| v.key == key) {
                    v.gain.set(crate::db_to_lin(gain_db));
                    v.rate = v.rate / v.speed.max(0.01) as f64 * speed.max(0.01) as f64;
                    v.speed = speed.max(0.01);
                }
            }
            EngineCmd::StopAll => {
                for v in &mut self.voices {
                    v.fade.get_or_insert(FADE_FRAMES);
                }
            }
            EngineCmd::StartRecTest(mut buf) => {
                buf.clear();
                if let Some(old) = self.rec.replace(buf) {
                    ret(Returned::RecTest(old));
                }
            }
            EngineCmd::StopRecTest => {
                if let Some(buf) = self.rec.take() {
                    ret(Returned::RecTest(buf));
                }
            }
            EngineCmd::StartLoopTest { audio, looping } => {
                if let Some((old, _, _)) = self.loop_test.replace((audio, 0, looping)) {
                    ret(Returned::LoopTest(old));
                }
                self.apply_flags();
            }
            EngineCmd::StopLoopTest => {
                if let Some((old, _, _)) = self.loop_test.take() {
                    ret(Returned::LoopTest(old));
                }
                self.apply_flags();
            }
            EngineCmd::ResetDsp => self.reset_dsp(),
        }
    }

    fn reset_dsp(&mut self) {
        self.pre.reset();
        self.voice.reset();
        self.post.reset();
        self.monitor_delay.clear();
        self.monitor_delay_raw.clear();
    }

    fn play(&mut self, req: PlayRequest, ret: &mut impl FnMut(Returned)) {
        let playing = self.voices.iter().any(|v| v.key == req.key && v.fade.is_none());
        match req.mode {
            PlayMode::Toggle if playing => {
                for v in self.voices.iter_mut().filter(|v| v.key == req.key) {
                    v.fade.get_or_insert(FADE_FRAMES);
                }
                ret(Returned::Sound(req.data));
                return;
            }
            PlayMode::Restart | PlayMode::Hold | PlayMode::Toggle => {
                for v in self.voices.iter_mut().filter(|v| v.key == req.key) {
                    v.fade.get_or_insert(FADE_FRAMES);
                }
            }
            PlayMode::Overlap => {}
        }
        if self.voices.len() >= self.voices.capacity() {
            // Out of voices: steal the oldest.
            if let Some(i) = self.voices.iter().enumerate().min_by_key(|(_, v)| v.started_at).map(|(i, _)| i) {
                let v = self.voices.swap_remove(i);
                ret(Returned::Sound(v.data));
            }
        }
        let len = req.data.len_frames();
        let end = if req.end == 0 || req.end > len { len } else { req.end };
        let start = req.start.min(end);
        if end == start {
            ret(Returned::Sound(req.data));
            return;
        }
        let speed = req.speed.clamp(0.05, 8.0);
        let rate = req.data.sample_rate as f64 / self.sample_rate as f64 * speed as f64;
        let mut gain = Smoothed::new(crate::db_to_lin(req.gain_db));
        gain.set_time(15.0, self.sample_rate);
        self.frame_counter += 1;
        self.voices.push(Voice {
            key: req.key,
            data: req.data,
            pos: start as f64,
            rate,
            speed,
            start: start as f64,
            end: end as f64,
            looping: req.looping,
            to_mic: req.to_mic,
            to_me: req.to_me,
            through_fx: req.through_fx,
            gain,
            fade: None,
            started_at: self.frame_counter,
        });
    }

    /// Process one block.
    ///
    /// * `mic` — mono input, `n` samples (already at the engine rate).
    /// * `mic_out` — interleaved stereo output for the virtual mic, `2n` samples.
    /// * `monitor` — interleaved stereo output for the headphones, `2n` samples.
    /// * `pass` — interleaved stereo app audio (passthrough), `2n` samples, if any.
    pub fn process(&mut self, mic: &[f32], pass: Option<&[f32]>, mic_out: &mut [f32], monitor: &mut [f32], stats: &Stats, ret: &mut impl FnMut(Returned)) {
        let n = mic.len();
        debug_assert!(mic_out.len() >= n * 2 && monitor.len() >= n * 2);
        let mut done = 0;
        while done < n {
            let m = (n - done).min(self.max_block);
            self.process_block(
                &mic[done..done + m],
                pass.map(|p| &p[done * 2..(done + m) * 2]),
                &mut mic_out[done * 2..(done + m) * 2],
                &mut monitor[done * 2..(done + m) * 2],
                stats,
                ret,
            );
            done += m;
        }
        self.publish_voices(stats);
    }

    fn process_block(&mut self, mic: &[f32], pass: Option<&[f32]>, mic_out: &mut [f32], monitor: &mut [f32], stats: &Stats, ret: &mut impl FnMut(Returned)) {
        let n = mic.len();
        let raw = &mut self.raw[..n];
        let wet = &mut self.wet[..n];

        // 1. Input (or loop-test playback) with input gain.
        let mut in_peak = 0.0f32;
        for (i, &x) in mic.iter().enumerate() {
            in_peak = in_peak.max(x.abs());
            raw[i] = x * self.input_gain.next() * self.mic_in_gate.next();
        }
        if let Some(tap) = self.mic_tap.as_mut() {
            let _ = tap.push_partial_slice(mic);
        }
        if let Some(rec) = self.rec.as_mut() {
            let room = rec.capacity() - rec.len();
            rec.extend_from_slice(&raw[..n.min(room)]);
            stats.test_pos.store(rec.len() as u64, Relaxed);
        }
        let mut loop_ended = false;
        if let Some((audio, pos, looping)) = self.loop_test.as_mut() {
            for s in raw.iter_mut() {
                if *pos >= audio.len() {
                    if *looping && !audio.is_empty() {
                        *pos = 0;
                    } else {
                        *s = 0.0;
                        loop_ended = true;
                        continue;
                    }
                }
                *s = audio[*pos];
                *pos += 1;
            }
            stats.test_pos.store(*pos as u64, Relaxed);
        }
        if loop_ended {
            if let Some((old, _, _)) = self.loop_test.take() {
                ret(Returned::LoopTest(old));
            }
            ret(Returned::LoopTestEnded);
            self.mic_gate.set(gate_target(&self.flags, false));
        }

        // Sounds that go through the effects (speech) join the voice here.
        let sfx_mic = &mut self.sfx_mic[..n * 2];
        let sfx_me = &mut self.sfx_me[..n * 2];
        sfx_mic.fill(0.0);
        sfx_me.fill(0.0);
        if self.voices.iter().any(|v| v.through_fx) {
            let fx = &mut self.fx_voices[..n * 2];
            fx.fill(0.0);
            let mut i = 0;
            while i < self.voices.len() {
                if !self.voices[i].through_fx {
                    i += 1;
                    continue;
                }
                if mix_voice(&mut self.voices[i], fx, sfx_me) {
                    let v = self.voices.swap_remove(i);
                    ret(Returned::Sound(v.data));
                } else {
                    i += 1;
                }
            }
            for (f, s) in raw.iter_mut().enumerate() {
                *s += 0.5 * (fx[f * 2] + fx[f * 2 + 1]);
            }
        }

        // 2. Effects.
        wet.copy_from_slice(raw);
        if self.flags.voice_fx {
            self.pre.process(wet);
            self.voice.process(wet);
            self.post.process(wet);
        }
        let mut voice_peak = 0.0f32;
        for s in wet.iter_mut() {
            *s *= self.voice_gain.next();
            voice_peak = voice_peak.max(s.abs());
        }

        // 3. Sounds.
        let mut i = 0;
        while i < self.voices.len() {
            if self.voices[i].through_fx {
                i += 1;
                continue;
            }
            let finished = mix_voice(&mut self.voices[i], sfx_mic, sfx_me);
            if finished {
                let v = self.voices.swap_remove(i);
                ret(Returned::Sound(v.data));
            } else {
                i += 1;
            }
        }

        // App audio passthrough rides on the sound buses, with its own level and routing.
        if let Some(pass) = pass {
            let (to_mic, to_me) = (self.flags.passthrough_to_mic, self.flags.passthrough_to_me);
            let mut peak = 0.0f32;
            for (i, &x) in pass.iter().enumerate() {
                let g = if i % 2 == 0 { self.pass_gain.next() } else { self.pass_gain.current };
                let v = x * g;
                peak = peak.max(v.abs());
                if to_mic {
                    sfx_mic[i] += v;
                }
                if to_me {
                    sfx_me[i] += v;
                }
            }
            stats.meters.passthrough.max(peak);
        }

        // 4. Virtual mic.
        let killed = self.flags.killed;
        let mut out_peak = 0.0f32;
        let mut sfx_peak = 0.0f32;
        for f in 0..n {
            let gate = self.mic_gate.next();
            let sg = self.sfx_mic_gain.next();
            let (sl, sr) = (sfx_mic[f * 2] * sg, sfx_mic[f * 2 + 1] * sg);
            sfx_peak = sfx_peak.max(sl.abs()).max(sr.abs());
            let v = wet[f] * gate;
            // Sounds still reach the mic in "mic off" mode, but not in private mode or when killed.
            let sfx_gate = if self.flags.private || killed { 0.0 } else { 1.0 };
            let l = soft_clip(v + sl * sfx_gate);
            let r = soft_clip(v + sr * sfx_gate);
            mic_out[f * 2] = l;
            mic_out[f * 2 + 1] = r;
            out_peak = out_peak.max(l.abs()).max(r.abs());
        }

        // Never wait for the lock: if the UI is copying the clip, this block is just skipped.
        if let Some(mut clip) = self.clip.as_ref().and_then(|c| c.try_lock()) {
            clip.write(mic_out);
        }

        // 5. Monitor (listen to self + sounds "to me").
        let delay = (self.levels.monitor_delay_ms * 0.001 * self.sample_rate).max(0.0);
        // Mic off mutes your voice everywhere, your own headphones included.
        // (Private mode is the opposite: only you hear it.)
        // (Mic off already silences your voice at the input, so you don't hear it either.)
        let hear = self.flags.hear_myself && !killed;
        let testing = self.loop_test.is_some();
        let mut mon_peak = 0.0f32;
        for f in 0..n {
            self.monitor_delay.push(wet[f]);
            self.monitor_delay_raw.push(raw[f]);
            let st = self.sidetone_gain.next();
            let mg = self.monitor_gain.next();
            let me = self.sfx_me_gain.next();
            let (mut l, mut r) = (0.0, 0.0);
            if hear || testing {
                let p = self.monitor_delay.read(delay);
                let dry = self.monitor_delay_raw.read(delay);
                let (vl, vr) = match self.flags.monitor_source {
                    MonitorSource::Processed => (p, p),
                    MonitorSource::Raw => (dry, dry),
                    MonitorSource::Split => (dry, p),
                };
                l += vl * st;
                r += vr * st;
            }
            if !killed {
                l += sfx_me[f * 2] * me;
                r += sfx_me[f * 2 + 1] * me;
            }
            let l = soft_clip(l * mg);
            let r = soft_clip(r * mg);
            monitor[f * 2] = l;
            monitor[f * 2 + 1] = r;
            mon_peak = mon_peak.max(l.abs()).max(r.abs());
        }

        // 6. Feedback guard: a mic that stays near clipping while we play ourselves back is
        // almost always speakers howling into it. Mute listen-to-self and tell the UI.
        if self.flags.feedback_guard && hear && in_peak > 0.97 {
            self.hot_frames += n as u32;
            if self.hot_frames as f32 > 0.3 * self.sample_rate {
                self.flags.hear_myself = false;
                self.hot_frames = 0;
                ret(Returned::FeedbackDetected);
            }
        } else {
            self.hot_frames = self.hot_frames.saturating_sub(n as u32 / 4);
        }

        // 7. Meters and scope.
        let m = &stats.meters;
        m.input.max(in_peak);
        m.voice.max(voice_peak);
        m.sfx.max(sfx_peak);
        m.mic_out.max(out_peak);
        m.monitor.max(mon_peak);
        let per_point = (self.sample_rate as usize / 100).max(1); // 10 ms per scope point
        for &s in wet.iter() {
            self.scope_acc = self.scope_acc.max(s.abs());
            self.scope_count += 1;
            if self.scope_count >= per_point {
                let pos = stats.scope_pos.load(Relaxed);
                stats.scope.0[pos % SCOPE_LEN].store(self.scope_acc);
                stats.scope_pos.store((pos + 1) % SCOPE_LEN, Relaxed);
                self.scope_acc = 0.0;
                self.scope_count = 0;
            }
        }
        stats
            .chain_latency
            .store((self.pre.latency() + self.voice.latency() + self.post.latency()) as u32, Relaxed);
    }

    fn publish_voices(&self, stats: &Stats) {
        let mut count = 0;
        for v in self.voices.iter().filter(|v| v.fade.is_none()) {
            if count < MAX_ACTIVE {
                stats.active[count].store(v.key, Relaxed);
                count += 1;
            }
        }
        stats.active_count.store(count, Relaxed);
        if let Some(v) = self.voices.iter().filter(|v| v.fade.is_none()).max_by_key(|v| v.started_at) {
            stats.transport_key.store(v.key, Relaxed);
            stats.transport_pos.store(v.pos as u64, Relaxed);
            stats.transport_len.store(v.end as u64, Relaxed);
        } else {
            stats.transport_len.store(0, Relaxed);
        }
    }

    /// Whether the processor is idle enough that a missing master stream wouldn't matter.
    pub fn active_voices(&self) -> usize {
        self.voices.len()
    }
}

/// Whether the virtual mic should be open.
fn gate_target(flags: &Flags, loop_test: bool) -> f32 {
    let open = !flags.private && !flags.killed && !loop_test;
    if open { 1.0 } else { 0.0 }
}

/// Mix one voice into the buses. Returns true when it has finished.
fn mix_voice(v: &mut Voice, to_mic: &mut [f32], to_me: &mut [f32]) -> bool {
    let frames = &v.data.frames;
    let n = to_mic.len() / 2;
    for f in 0..n {
        if v.pos >= v.end {
            if v.looping && v.fade.is_none() {
                v.pos = v.start + (v.pos - v.end);
            } else {
                return true;
            }
        }
        let i = v.pos as usize;
        let frac = (v.pos - i as f64) as f32;
        let j = if i + 1 < v.end as usize { i + 1 } else { i };
        let l = frames[i * 2] + (frames[j * 2] - frames[i * 2]) * frac;
        let r = frames[i * 2 + 1] + (frames[j * 2 + 1] - frames[i * 2 + 1]) * frac;
        let mut g = v.gain.next();
        if let Some(left) = v.fade.as_mut() {
            if *left == 0 {
                return true;
            }
            g *= *left as f32 / FADE_FRAMES as f32;
            *left -= 1;
        }
        if v.to_mic {
            to_mic[f * 2] += l * g;
            to_mic[f * 2 + 1] += r * g;
        }
        if v.to_me {
            to_me[f * 2] += l * g;
            to_me[f * 2 + 1] += r * g;
        }
        v.pos += v.rate;
    }
    false
}

/// Transparent below about -3 dBFS, then a smooth knee into ±1.
#[inline]
fn soft_clip(x: f32) -> f32 {
    const T: f32 = 0.7;
    let a = x.abs();
    if a <= T {
        x
    } else {
        let over = (a - T) / (1.0 - T);
        let y = T + (1.0 - T) * over.tanh();
        y.copysign(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut Processor, stats: &Stats, mic: &[f32]) -> (Vec<f32>, Vec<f32>, Vec<Returned>) {
        let mut out = vec![0.0; mic.len() * 2];
        let mut mon = vec![0.0; mic.len() * 2];
        let mut returned = Vec::new();
        p.process(mic, None, &mut out, &mut mon, stats, &mut |r| returned.push(r));
        (out, mon, returned)
    }

    #[test]
    fn passthrough_and_private() {
        let stats = Stats::default();
        let mut p = Processor::new(48_000.0, 256);
        let mic = vec![0.25f32; 4800];
        let (out, mon, _) = run(&mut p, &stats, &mic);
        assert!((out[9000] - 0.25).abs() < 1e-3);
        assert_eq!(mon[9000], 0.0, "hear myself is off by default");

        let mut flags = Flags { private: true, hear_myself: true, ..Flags::default() };
        p.handle(EngineCmd::SetFlags(flags), &mut |_| {});
        let (out, mon, _) = run(&mut p, &stats, &mic);
        assert!(out[9000].abs() < 1e-3, "private mode silences the virtual mic");
        assert!((mon[9000] - 0.25).abs() < 1e-3, "but you still hear yourself");

        flags.monitor_source = MonitorSource::Split;
        flags.voice_fx = false;
        p.handle(EngineCmd::SetFlags(flags), &mut |_| {});
        let (_, mon, _) = run(&mut p, &stats, &mic);
        assert!((mon[9000] - mon[9001]).abs() < 1e-3);
    }

    #[test]
    fn mic_off_also_mutes_listen_to_self() {
        let stats = Stats::default();
        let mut p = Processor::new(48_000.0, 256);
        let flags = Flags { hear_myself: true, mic_live: false, ..Flags::default() };
        p.handle(EngineCmd::SetFlags(flags), &mut |_| {});
        let (out, mon, _) = run(&mut p, &stats, &vec![0.25f32; 4800]);
        assert!(out[9000].abs() < 1e-3);
        assert!(mon[9000].abs() < 1e-3);
    }

    #[test]
    fn sounds_route_and_finish() {
        let stats = Stats::default();
        let mut p = Processor::new(48_000.0, 256);
        let data = Arc::new(SoundData::new(vec![0.5; 2 * 1000], 48_000));
        let req = PlayRequest {
            key: 7,
            data,
            gain_db: 0.0,
            speed: 1.0,
            looping: false,
            to_mic: true,
            to_me: false,
            start: 0,
            end: 0,
            mode: PlayMode::Restart,
            through_fx: false,
        };
        p.handle(EngineCmd::Play(Box::new(req)), &mut |_| {});
        let mic = vec![0.0f32; 512];
        let (out, mon, _) = run(&mut p, &stats, &mic);
        assert!((out[200] - 0.5).abs() < 1e-3);
        assert_eq!(mon[200], 0.0);
        assert_eq!(stats.active_keys(), vec![7]);
        let (_, _, returned) = run(&mut p, &stats, &vec![0.0; 1024]);
        assert!(returned.iter().any(|r| matches!(r, Returned::Sound(_))));
        assert!(stats.active_keys().is_empty());
    }

    #[test]
    fn toggle_mode_stops() {
        let stats = Stats::default();
        let mut p = Processor::new(48_000.0, 256);
        let data = Arc::new(SoundData::new(vec![0.5; 2 * 48_000], 48_000));
        let req = PlayRequest {
            key: 1,
            data,
            gain_db: 0.0,
            speed: 1.0,
            looping: true,
            to_mic: true,
            to_me: true,
            start: 0,
            end: 0,
            mode: PlayMode::Toggle,
            through_fx: false,
        };
        p.handle(EngineCmd::Play(Box::new(req.clone())), &mut |_| {});
        run(&mut p, &stats, &[0.0; 256]);
        assert_eq!(p.active_voices(), 1);
        p.handle(EngineCmd::Play(Box::new(req)), &mut |_| {});
        run(&mut p, &stats, &[0.0; 512]);
        assert_eq!(p.active_voices(), 0);
    }

    #[test]
    fn rec_and_loop_test() {
        let stats = Stats::default();
        let mut p = Processor::new(48_000.0, 256);
        p.handle(EngineCmd::StartRecTest(Vec::with_capacity(1000)), &mut |_| {});
        run(&mut p, &stats, &vec![0.1; 1500]);
        let mut rec = None;
        p.handle(EngineCmd::StopRecTest, &mut |r| {
            if let Returned::RecTest(b) = r {
                rec = Some(b)
            }
        });
        let rec = rec.unwrap();
        assert_eq!(rec.len(), 1000);
        p.handle(EngineCmd::StartLoopTest { audio: Arc::new(rec), looping: false }, &mut |_| {});
        let (out, mon, returned) = run(&mut p, &stats, &vec![0.0; 2048]);
        assert!(out[1000].abs() < 0.05, "loop test never reaches the virtual mic");
        assert!((mon[400] - 0.1).abs() < 1e-3, "but plays in the monitor");
        assert!(returned.iter().any(|r| matches!(r, Returned::LoopTestEnded)));
    }

    #[test]
    fn passthrough_routes_to_mic_and_me() {
        let stats = Stats::default();
        let mut p = Processor::new(48_000.0, 256);
        let levels = Levels { sfx_to_me_db: 0.0, ..Levels::default() };
        p.handle(EngineCmd::SetLevels(levels), &mut |_| {});
        let mic = vec![0.0f32; 2048];
        let pass = vec![0.3f32; 4096];
        let mut out = vec![0.0; 4096];
        let mut mon = vec![0.0; 4096];
        // Let the level changes glide in first.
        p.process(&mic, Some(&pass), &mut out, &mut mon, &stats, &mut |_| {});
        p.process(&mic, Some(&pass), &mut out, &mut mon, &stats, &mut |_| {});
        assert!((out[3000] - 0.3).abs() < 1e-3, "out {}", out[3000]);
        assert!((mon[3000] - 0.3).abs() < 5e-3, "mon {} {}", mon[3000], mon[3001]);
        let flags = Flags { passthrough_to_me: false, ..Flags::default() };
        p.handle(EngineCmd::SetFlags(flags), &mut |_| {});
        p.process(&mic, Some(&pass), &mut out, &mut mon, &stats, &mut |_| {});
        assert!(mon[3000].abs() < 1e-3, "{}", mon[3000]);
        assert!((out[3000] - 0.3).abs() < 1e-3);
    }

    #[test]
    fn speech_goes_through_the_effects_even_with_the_mic_off() {
        use crate::chain::{Chain, ChainSpec};
        use crate::dsp::{ModuleFactory, ModuleSpec};
        let stats = Stats::default();
        let mut p = Processor::new(48_000.0, 256);
        // A voice that halves the level, so we can tell processed from unprocessed.
        let spec = ChainSpec::new("Half").with(ModuleSpec::new("gain").with("gain", -6.0206));
        let (chain, _) = Chain::build(&spec, &ModuleFactory::new(), 48_000.0, 256);
        p.handle(EngineCmd::SetChain(ChainSlot::Voice, Box::new(chain)), &mut |_| {});
        p.handle(EngineCmd::SetFlags(Flags { mic_live: false, ..Flags::default() }), &mut |_| {});
        let req = PlayRequest {
            key: 9,
            data: Arc::new(SoundData::new(vec![0.4; 2 * 48_000], 48_000)),
            gain_db: 0.0,
            speed: 1.0,
            looping: false,
            to_mic: true,
            to_me: false,
            start: 0,
            end: 0,
            mode: PlayMode::Restart,
            through_fx: true,
        };
        p.handle(EngineCmd::Play(Box::new(req)), &mut |_| {});
        // A loud mic that should stay muted.
        let (out, _, _) = run(&mut p, &stats, &vec![0.9; 4800]);
        assert!((out[9000] - 0.2).abs() < 0.01, "speech at half level, mic silent: {}", out[9000]);
    }

    #[test]
    fn soft_clip_is_bounded() {
        for x in [-10.0f32, -1.0, -0.5, 0.0, 0.5, 1.0, 10.0] {
            let y = soft_clip(x);
            assert!(y.abs() <= 1.0);
        }
        assert_eq!(soft_clip(0.5), 0.5);
    }
}
