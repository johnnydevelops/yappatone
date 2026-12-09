//! The realtime audio engine: device streams around a [`Processor`].
//!
//! The virtual-mic output stream is the master clock: its callback pulls mic audio from a ring
//! filled by the input stream, runs the [`Processor`] and pushes the monitor mix into a second
//! ring for the headphone stream. Without a virtual-mic device the monitor stream is the master.

pub mod clip;
pub mod devices;
pub mod passthrough;
#[cfg(windows)]
pub mod passthrough_win;
pub mod processor;
pub mod stats;
pub mod vmic;

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

use anyhow::{Context, anyhow};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{BufferSize, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize};
use parking_lot::Mutex;
use rtrb::{Consumer, Producer, RingBuffer};

pub use processor::{ChainSlot, EngineCmd, Flags, Levels, MonitorSource, PlayMode, PlayRequest, Processor, Returned};
pub use stats::Stats;

/// Which devices to open and how.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct EngineConfig {
    /// Audio system name; `None` = the platform default (PipeWire on modern Linux).
    pub host: Option<String>,
    /// Microphone; `None` = system default.
    pub input: Option<String>,
    /// Where the mic mix goes (Yappatone's sink on Linux, "CABLE Input" on Windows); `None` = disabled.
    pub mic_output: Option<String>,
    /// Your headphones; `None` = system default.
    pub monitor: Option<String>,
    /// Requested frames per callback (smaller = lower latency, more CPU risk).
    pub buffer_frames: u32,
    /// Where app audio passthrough is recorded from (set by the app when passthrough is on).
    #[serde(skip)]
    pub passthrough: Option<String>,
}

/// What the engine ended up opening.
#[derive(Debug, Clone, Default)]
pub struct EngineInfo {
    pub host: String,
    pub sample_rate: u32,
    pub input: Option<String>,
    pub mic_output: Option<String>,
    pub monitor: Option<String>,
    pub monitor_is_speaker: bool,
    /// Problems that didn't stop the engine (e.g. no microphone).
    pub warnings: Vec<String>,
}

/// A running engine. Dropping it stops all streams.
pub struct Engine {
    _streams: Vec<cpal::Stream>,
    commands: Mutex<Producer<EngineCmd>>,
    returned: Mutex<Consumer<Returned>>,
    stats: Arc<Stats>,
    info: EngineInfo,
    clip: clip::SharedClip,
    mic_tap: Mutex<Option<Consumer<f32>>>,
    /// Stops the Windows app audio capture thread.
    pass_stop: Arc<std::sync::atomic::AtomicBool>,
}

const MAX_CALLBACK_FRAMES: usize = 16_384;
/// Length of the "save last 30 s" buffer.
pub const CLIP_SECONDS: usize = 30;

impl Engine {
    pub fn start(cfg: &EngineConfig) -> anyhow::Result<Engine> {
        let host = devices::host_by_name(cfg.host.as_deref());
        let mut info = EngineInfo { host: host.id().name().to_string(), ..Default::default() };
        let stats = Arc::new(Stats::default());

        let input = devices::resolve_input(&host, cfg.input.as_deref());
        let mic_out = cfg.mic_output.as_deref().filter(|s| !s.is_empty()).and_then(|id| {
            let d = devices::find(&host, id, false);
            if d.is_none() {
                info.warnings.push(format!("Virtual mic output \"{id}\" wasn't found."));
            }
            d
        });
        let monitor = devices::resolve_output(&host, cfg.monitor.as_deref());
        if input.is_none() {
            info.warnings.push("No microphone found.".into());
        }

        // The master clock and the engine sample rate.
        let master = mic_out.clone().or_else(|| monitor.clone()).ok_or_else(|| anyhow!("no audio output device found"))?;
        let master_is_mic = mic_out.is_some();
        let (master_cfg, master_fmt) = pick_config(&master, false, crate::PREFERRED_SAMPLE_RATE, cfg.buffer_frames)?;
        let rate = master_cfg.sample_rate;
        info.sample_rate = rate;
        stats.sample_rate.store(rate, Relaxed);

        let (cmd_tx, cmd_rx) = RingBuffer::<EngineCmd>::new(1024);
        let (ret_tx, ret_rx) = RingBuffer::<Returned>::new(1024);
        let (in_tx, in_rx) = RingBuffer::<f32>::new(rate as usize); // 1 s of mono mic
        let mut streams = Vec::new();

        // Input stream → mono ring at the engine rate.
        let (pass_tx, pass_rx) = RingBuffer::<f32>::new(rate as usize * 2);
        let mut pass_rx = Some(pass_rx);
        let pass_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        #[cfg(windows)]
        let pass_dev = if cfg.passthrough.is_some() {
            // Windows records apps with process loopback on its own thread.
            passthrough_win::spawn_capture(pass_tx, rate, pass_stop.clone());
            None
        } else {
            pass_rx = None;
            None
        };
        #[cfg(not(windows))]
        let pass_dev = cfg.passthrough.as_deref().and_then(|id| devices::find(&host, id, true)).map(|d| (d, pass_tx));
        match pass_dev {
            Some((dev, pass_tx)) => {
                if let Err(e) = build_input(&dev, rate, cfg.buffer_frames, pass_tx, stats.clone(), true).map(|s| streams.push(s)) {
                    info.warnings.push(format!("App audio couldn't be opened: {e:#}"));
                    pass_rx = None;
                }
            }
            None if cfg!(windows) => {}
            None => pass_rx = None,
        }
        if let Some(dev) = &input {
            match build_input(dev, rate, cfg.buffer_frames, in_tx, stats.clone(), false) {
                Ok(s) => {
                    info.input = Some(devices::device_name(dev));
                    streams.push(s);
                }
                Err(e) => info.warnings.push(format!("Microphone couldn't be opened: {e:#}")),
            }
        }

        // Monitor ring when the monitor isn't the master.
        let (mon_tx, mon_rx) = RingBuffer::<f32>::new(rate as usize * 2);
        let mut mon_tx = Some(mon_tx);
        if master_is_mic {
            info.mic_output = Some(devices::device_name(&master));
            if let Some(dev) = &monitor
                && dev != &master {
                    match build_monitor(dev, rate, cfg.buffer_frames, mon_rx, stats.clone()) {
                        Ok(s) => {
                            info.monitor = Some(devices::device_name(dev));
                            info.monitor_is_speaker = dev.description().map(|d| matches!(d.device_type(), cpal::DeviceType::Speaker)).unwrap_or(false);
                            streams.push(s);
                        }
                        Err(e) => info.warnings.push(format!("Headphones couldn't be opened: {e:#}")),
                    }
                }
        } else {
            info.monitor = Some(devices::device_name(&master));
            info.warnings.push("No virtual mic output: you'll hear the effects, but other apps won't.".into());
            mon_tx = None;
        }

        let max_block = 512;
        let mut processor = Processor::new(rate as f32, max_block);
        let clip: clip::SharedClip = Arc::new(Mutex::new(clip::ClipRing::new(rate as usize * CLIP_SECONDS)));
        processor.set_clip(clip.clone());
        let (tap_tx, tap_rx) = RingBuffer::<f32>::new(rate as usize * 2);
        processor.set_mic_tap(tap_tx);
        let master_stream = build_master(
            &master,
            master_cfg,
            master_fmt,
            MasterState {
                processor,
                commands: cmd_rx,
                returned: ret_tx,
                input: in_rx,
                pass: pass_rx,
                pass_buf: vec![0.0; MAX_CALLBACK_FRAMES * 2],
                pass_drift: DriftControl::default(),
                monitor_tx: mon_tx,
                master_is_mic,
                stats: stats.clone(),
                mic: vec![0.0; MAX_CALLBACK_FRAMES],
                out_mic: vec![0.0; MAX_CALLBACK_FRAMES * 2],
                out_mon: vec![0.0; MAX_CALLBACK_FRAMES * 2],
                drift: DriftControl::default(),
                load: 0.0,
            },
        )?;
        streams.push(master_stream);
        for s in &streams {
            s.play().context("starting audio stream")?;
        }
        stats.running.store(true, Relaxed);
        Ok(Engine { _streams: streams, commands: Mutex::new(cmd_tx), returned: Mutex::new(ret_rx), stats, info, clip, mic_tap: Mutex::new(Some(tap_rx)), pass_stop })
    }

    /// Send a command to the audio thread. Returns false if the queue is full.
    pub fn send(&self, cmd: EngineCmd) -> bool {
        self.commands.lock().push(cmd).is_ok()
    }

    /// Collect what the audio thread returned. Garbage is dropped here; events are returned.
    pub fn poll(&self) -> Vec<Returned> {
        let mut out = Vec::new();
        let mut rx = self.returned.lock();
        while let Ok(r) = rx.pop() {
            match r {
                Returned::Chain(_) | Returned::Sound(_) | Returned::LoopTest(_) => {}
                other => out.push(other),
            }
        }
        out
    }

    pub fn stats(&self) -> &Arc<Stats> {
        &self.stats
    }

    pub fn info(&self) -> &EngineInfo {
        &self.info
    }

    pub fn sample_rate(&self) -> u32 {
        self.info.sample_rate
    }

    /// The raw mic, for speech recognition. Can be taken once per engine.
    pub fn take_mic_tap(&self) -> Option<Consumer<f32>> {
        self.mic_tap.lock().take()
    }

    /// The last [`CLIP_SECONDS`] of what the virtual mic sent.
    pub fn clip(&self) -> crate::sounds::SoundData {
        self.clip.lock().snapshot(self.info.sample_rate)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stats.running.store(false, Relaxed);
        self.pass_stop.store(true, Relaxed);
    }
}

/// Choose a stream config: the preferred rate if possible, f32 if possible, and the requested buffer size.
fn pick_config(dev: &cpal::Device, input: bool, rate: u32, buffer: u32) -> anyhow::Result<(StreamConfig, SampleFormat)> {
    let default = if input { dev.default_input_config() } else { dev.default_output_config() }.context("reading device format")?;
    let ranges: Vec<_> = if input {
        dev.supported_input_configs().map(|i| i.collect()).unwrap_or_default()
    } else {
        dev.supported_output_configs().map(|i| i.collect()).unwrap_or_default()
    };
    let rank = |f: SampleFormat| match f {
        SampleFormat::F32 => 0,
        SampleFormat::I16 => 1,
        SampleFormat::I32 => 2,
        SampleFormat::U16 => 3,
        _ => 9,
    };
    let best = ranges
        .iter()
        .filter(|r| r.contains_rate(rate) && rank(r.sample_format()) < 9)
        .min_by_key(|r| (rank(r.sample_format()), r.channels().abs_diff(2)));
    let (sample_rate, channels, format, buf_range) = match best {
        Some(r) => (rate, r.channels(), r.sample_format(), *r.buffer_size()),
        None => (default.sample_rate(), default.channels(), default.sample_format(), *default.buffer_size()),
    };
    let buffer_size = match (buffer, buf_range) {
        (0, _) => BufferSize::Default,
        (b, SupportedBufferSize::Range { min, max }) => BufferSize::Fixed(b.clamp(min, max)),
        (b, SupportedBufferSize::Unknown) => BufferSize::Fixed(b),
    };
    Ok((StreamConfig { channels, sample_rate, buffer_size }, format))
}

fn err_fn(what: &'static str) -> impl FnMut(cpal::Error) + Send + 'static {
    move |e| log::error!("{what} stream error: {e}")
}

// ---------- input ----------

/// Streaming linear-interpolation resampler for device rates that differ from the engine.
struct LinearResampler {
    step: f64,
    pos: f64,
    prev: f32,
}

impl LinearResampler {
    fn new(from: u32, to: u32) -> Self {
        Self { step: from as f64 / to as f64, pos: 0.0, prev: 0.0 }
    }
    fn process(&mut self, input: &[f32], mut out: impl FnMut(f32)) {
        // pos is the read position relative to input[0]; -1 is `prev`.
        for (i, &x) in input.iter().enumerate() {
            while self.pos <= i as f64 {
                let frac = (self.pos - (i as f64 - 1.0)) as f32;
                let a = if i == 0 { self.prev } else { input[i - 1] };
                out(a + (x - a) * frac);
                self.pos += self.step;
            }
        }
        self.pos -= input.len() as f64;
        if let Some(&l) = input.last() {
            self.prev = l;
        }
    }
}

/// Open an input. `stereo` pushes interleaved L/R (for app audio), otherwise a mono mix.
fn build_input(dev: &cpal::Device, rate: u32, buffer: u32, tx: Producer<f32>, stats: Arc<Stats>, stereo: bool) -> anyhow::Result<cpal::Stream> {
    let (cfg, fmt) = pick_config(dev, true, rate, buffer)?;
    if stereo && cfg.sample_rate != rate {
        anyhow::bail!("it runs at {} Hz instead of {rate} Hz", cfg.sample_rate);
    }
    macro_rules! build {
        ($t:ty) => {
            build_input_typed::<$t>(dev, cfg, rate, tx, stats, stereo)
        };
    }
    match fmt {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        SampleFormat::U16 => build!(u16),
        other => Err(anyhow!("unsupported input sample format {other}")),
    }
}

fn build_input_typed<T>(dev: &cpal::Device, cfg: StreamConfig, rate: u32, mut tx: Producer<f32>, stats: Arc<Stats>, stereo: bool) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = cfg.channels as usize;
    let mut resampler = (cfg.sample_rate != rate).then(|| LinearResampler::new(cfg.sample_rate, rate));
    let mut mono = vec![0.0f32; MAX_CALLBACK_FRAMES * 2];
    let stream = dev.build_input_stream::<T, _, _>(
        cfg,
        move |data: &[T], _| {
            for chunk in data.chunks(MAX_CALLBACK_FRAMES * ch) {
                let frames = chunk.len() / ch;
                if stereo {
                    for f in 0..frames {
                        let l = chunk[f * ch].to_sample::<f32>();
                        let r = if ch > 1 { chunk[f * ch + 1].to_sample::<f32>() } else { l };
                        mono[f * 2] = l;
                        mono[f * 2 + 1] = r;
                    }
                    let (_, rest) = tx.push_partial_slice(&mono[..frames * 2]);
                    if !rest.is_empty() {
                        stats.overruns.fetch_add(1, Relaxed);
                    }
                    continue;
                }
                stats.input_frames.fetch_add(frames as u64, Relaxed);
                for (f, out) in mono[..frames].iter_mut().enumerate() {
                    let mut acc = 0.0;
                    for c in 0..ch {
                        acc += chunk[f * ch + c].to_sample::<f32>();
                    }
                    *out = acc / ch as f32;
                }
                let mut dropped = 0usize;
                match resampler.as_mut() {
                    Some(r) => r.process(&mono[..frames], |s| {
                        if tx.push(s).is_err() {
                            dropped += 1;
                        }
                    }),
                    None => {
                        let (_, rest) = tx.push_partial_slice(&mono[..frames]);
                        dropped = rest.len();
                    }
                }
                if dropped > 0 {
                    stats.overruns.fetch_add(1, Relaxed);
                }
            }
        },
        err_fn("input"),
        None,
    )?;
    Ok(stream)
}

// ---------- monitor (slave) ----------

fn build_monitor(dev: &cpal::Device, rate: u32, buffer: u32, rx: Consumer<f32>, stats: Arc<Stats>) -> anyhow::Result<cpal::Stream> {
    let (cfg, fmt) = pick_config(dev, false, rate, buffer)?;
    if cfg.sample_rate != rate {
        // Rare on PipeWire/WASAPI shared mode with matching defaults; keep it simple for now.
        anyhow::bail!("headphones run at {} Hz but the virtual mic at {rate} Hz; pick devices with the same rate", cfg.sample_rate);
    }
    macro_rules! build {
        ($t:ty) => {
            build_monitor_typed::<$t>(dev, cfg, rx, stats)
        };
    }
    match fmt {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        SampleFormat::U16 => build!(u16),
        other => Err(anyhow!("unsupported output sample format {other}")),
    }
}

fn build_monitor_typed<T>(dev: &cpal::Device, cfg: StreamConfig, mut rx: Consumer<f32>, stats: Arc<Stats>) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = cfg.channels as usize;
    let mut stereo = vec![0.0f32; MAX_CALLBACK_FRAMES * 2];
    let mut drift = DriftControl::default();
    let stream = dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], _| {
            for chunk in data.chunks_mut(MAX_CALLBACK_FRAMES * ch) {
                let frames = chunk.len() / ch;
                let buf = &mut stereo[..frames * 2];
                let avail = rx.slots() / 2;
                let skip = drift.update(avail, frames);
                for _ in 0..skip * 2 {
                    let _ = rx.pop();
                }
                let (got, missing) = rx.pop_partial_slice(buf);
                let got = got.len();
                if !missing.is_empty() {
                    missing.fill(0.0);
                    if got > 0 {
                        stats.underruns.fetch_add(1, Relaxed);
                    }
                }
                write_interleaved(chunk, buf, ch);
            }
        },
        err_fn("monitor"),
        None,
    )?;
    Ok(stream)
}

// ---------- master ----------

/// Keeps a ring's fill level low: if the reader has been consistently ahead by more than a
/// block for a while (clock drift, startup burst), skip the excess.
#[derive(Default)]
struct DriftControl {
    min_seen: usize,
    count: u32,
}

impl DriftControl {
    /// Returns how many frames to skip now.
    fn update(&mut self, available: usize, block: usize) -> usize {
        if self.count == 0 {
            self.min_seen = available;
        }
        self.min_seen = self.min_seen.min(available);
        self.count += 1;
        if self.count >= 100 {
            self.count = 0;
            // Keep about one block of slack for jitter.
            let slack = block.max(64);
            if self.min_seen > block + slack {
                return self.min_seen - block - slack / 2;
            }
        }
        0
    }
}

struct MasterState {
    processor: Processor,
    commands: Consumer<EngineCmd>,
    returned: Producer<Returned>,
    input: Consumer<f32>,
    pass: Option<Consumer<f32>>,
    pass_buf: Vec<f32>,
    pass_drift: DriftControl,
    monitor_tx: Option<Producer<f32>>,
    master_is_mic: bool,
    stats: Arc<Stats>,
    mic: Vec<f32>,
    out_mic: Vec<f32>,
    out_mon: Vec<f32>,
    drift: DriftControl,
    load: f32,
}

impl MasterState {
    /// Run the processor for `frames` frames; returns the stereo buffer to send to the master device.
    fn run(&mut self, frames: usize) -> &[f32] {
        let started = Instant::now();
        {
            let returned = &mut self.returned;
            let mut ret = |r: Returned| {
                // If the UI isn't draining (it always should), leak rather than free on this thread.
                if let Err(rtrb::PushError::Full(r)) = returned.push(r) {
                    std::mem::forget(r);
                }
            };
            while let Ok(cmd) = self.commands.pop() {
                self.processor.handle(cmd, &mut ret);
            }
        }

        // Mic samples for this block.
        let avail = self.input.slots();
        let skip = self.drift.update(avail, frames);
        for _ in 0..skip {
            let _ = self.input.pop();
        }
        let mic = &mut self.mic[..frames];
        let (got, missing) = self.input.pop_partial_slice(mic);
        let got = got.len();
        if !missing.is_empty() {
            missing.fill(0.0);
            if got > 0 {
                self.stats.underruns.fetch_add(1, Relaxed);
            }
        }
        self.stats.input_fill.store(self.input.slots() as u32, Relaxed);

        // App audio passthrough (interleaved stereo).
        let pass = match self.pass.as_mut() {
            Some(rx) => {
                let skip = self.pass_drift.update(rx.slots() / 2, frames);
                for _ in 0..skip * 2 {
                    let _ = rx.pop();
                }
                let buf = &mut self.pass_buf[..frames * 2];
                let (_, missing) = rx.pop_partial_slice(buf);
                missing.fill(0.0);
                Some(&self.pass_buf[..frames * 2])
            }
            None => None,
        };
        let out_mic = &mut self.out_mic[..frames * 2];
        let out_mon = &mut self.out_mon[..frames * 2];
        self.processor.process(mic, pass, out_mic, out_mon, &self.stats, &mut |r: Returned| {
            if let Err(rtrb::PushError::Full(r)) = self.returned.push(r) {
                std::mem::forget(r);
            }
        });

        if let Some(tx) = self.monitor_tx.as_mut() {
            let (_, rest) = tx.push_partial_slice(out_mon);
            if !rest.is_empty() {
                self.stats.overruns.fetch_add(1, Relaxed);
            }
        }

        let budget = frames as f32 / self.processor.sample_rate();
        let used = started.elapsed().as_secs_f32();
        self.load = self.load * 0.95 + (used / budget.max(1e-6)) * 0.05;
        self.stats.dsp_load.store(self.load);
        self.stats.buffer_frames.store(frames as u32, Relaxed);
        if self.master_is_mic { &self.out_mic[..frames * 2] } else { &self.out_mon[..frames * 2] }
    }
}

fn build_master(dev: &cpal::Device, cfg: StreamConfig, fmt: SampleFormat, state: MasterState) -> anyhow::Result<cpal::Stream> {
    macro_rules! build {
        ($t:ty) => {
            build_master_typed::<$t>(dev, cfg, state)
        };
    }
    match fmt {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        SampleFormat::U16 => build!(u16),
        other => Err(anyhow!("unsupported output sample format {other}")),
    }
}

fn build_master_typed<T>(dev: &cpal::Device, cfg: StreamConfig, mut state: MasterState) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = cfg.channels as usize;
    let stream = dev.build_output_stream::<T, _, _>(
        cfg,
        move |data: &mut [T], _| {
            for chunk in data.chunks_mut(MAX_CALLBACK_FRAMES * ch) {
                let frames = chunk.len() / ch;
                let out = state.run(frames);
                write_interleaved(chunk, out, ch);
            }
        },
        err_fn("output"),
        None,
    )?;
    Ok(stream)
}

/// Write interleaved stereo into a device buffer with `ch` channels.
fn write_interleaved<T: SizedSample + FromSample<f32>>(dst: &mut [T], stereo: &[f32], ch: usize) {
    let frames = dst.len() / ch;
    for f in 0..frames {
        let (l, r) = (stereo[f * 2], stereo[f * 2 + 1]);
        match ch {
            1 => dst[f] = T::from_sample(0.5 * (l + r)),
            _ => {
                dst[f * ch] = T::from_sample(l);
                dst[f * ch + 1] = T::from_sample(r);
                for c in 2..ch {
                    dst[f * ch + c] = T::from_sample(0.0);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_resampler_ratio() {
        let mut r = LinearResampler::new(44_100, 48_000);
        let input: Vec<f32> = (0..44_100).map(|i| (i as f32 * 0.01).sin()).collect();
        let mut n = 0;
        for chunk in input.chunks(441) {
            r.process(chunk, |_| n += 1);
        }
        assert!((n as i64 - 48_000).abs() <= 2, "{n}");
    }

    #[test]
    fn drift_control_trims_excess() {
        let mut d = DriftControl::default();
        let mut skipped = 0;
        for _ in 0..100 {
            skipped += d.update(5000, 256);
        }
        assert!(skipped > 4000);
        let mut d = DriftControl::default();
        let total: usize = (0..300).map(|_| d.update(300, 256)).sum();
        assert_eq!(total, 0);
    }
}
