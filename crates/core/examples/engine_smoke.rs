//! Opens the default devices plus the virtual mic, plays a test tone into it for a few
//! seconds and prints the engine's stats. Run: `cargo run -p yappatone-core --example engine_smoke`
use std::sync::Arc;
use std::time::Duration;

use yappatone_core::engine::{Engine, EngineCmd, EngineConfig, PlayMode, PlayRequest, vmic};
use yappatone_core::sounds::SoundData;

fn main() -> anyhow::Result<()> {
    env_logger_init();
    let mut mic = vmic::VirtualMic::default();
    if let Err(e) = mic.create() {
        eprintln!("virtual mic: {e:#}");
    }
    println!("virtual mic: {:?}", mic.state());
    let list = yappatone_core::engine::devices::list(None);
    println!("host {}: {} inputs, {} outputs", list.host, list.inputs.len(), list.outputs.len());
    let cfg = EngineConfig { mic_output: Some(vmic::SINK_NAME.into()), buffer_frames: 256, ..Default::default() };
    let engine = Engine::start(&cfg)?;
    println!("{:#?}", engine.info());
    let rate = engine.sample_rate();
    let tone: Vec<f32> = (0..rate as usize * 2).map(|i| 0.2 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin()).collect();
    engine.send(EngineCmd::Play(Box::new(PlayRequest {
        key: 1,
        data: Arc::new(SoundData::from_interleaved(&tone, 1, rate)),
        gain_db: 0.0,
        speed: 1.0,
        looping: true,
        to_mic: true,
        to_me: false,
        start: 0,
        end: 0,
        mode: PlayMode::Restart,
        through_fx: false,
    })));
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(3);
    for _ in 0..secs * 2 {
        std::thread::sleep(Duration::from_millis(500));
        let s = engine.stats();
        use std::sync::atomic::Ordering::Relaxed;
        println!(
            "inframes {} | buf {} | load {:.1}% | in {:.1} dB | mic_out {:.1} dB | fill {} | under {} over {} | active {:?}",
            s.input_frames.load(Relaxed),
            s.buffer_frames.load(Relaxed),
            s.dsp_load.load() * 100.0,
            yappatone_core::lin_to_db(s.meters.input.take()),
            yappatone_core::lin_to_db(s.meters.mic_out.take()),
            s.input_fill.load(Relaxed),
            s.underruns.load(Relaxed),
            s.overruns.load(Relaxed),
            s.active_keys()
        );
        engine.poll();
    }
    drop(engine);
    mic.remove();
    Ok(())
}

fn env_logger_init() {}
