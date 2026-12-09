//! Passes the app whose binary is given (default "paplay") through to the virtual mic for a few
//! seconds. `cargo run -p yappatone-core --example passthrough_smoke -- paplay 6`
use std::time::Duration;

use yappatone_core::engine::passthrough::{self, Passthrough};
use yappatone_core::engine::{Engine, EngineConfig, vmic};

fn main() -> anyhow::Result<()> {
    let binary = std::env::args().nth(1).unwrap_or_else(|| "paplay".into());
    let secs: u64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(6);
    let mut mic = vmic::VirtualMic::default();
    mic.create()?;
    let mut pass = Passthrough::default();
    pass.ensure()?;
    let apps = pass.apps()?;
    let app = apps.iter().find(|a| a.key == binary).ok_or_else(|| anyhow::anyhow!("{binary} isn't playing; apps: {:?}", apps.iter().map(|a| &a.key).collect::<Vec<_>>()))?.clone();
    pass.capture(&app)?;
    println!("passing through {} ({} stream(s))", app.name, app.streams.len());
    let cfg = EngineConfig { mic_output: Some(vmic::SINK_NAME.into()), passthrough: Some(passthrough::SOURCE_NAME.into()), buffer_frames: 256, ..Default::default() };
    let engine = Engine::start(&cfg)?;
    println!("warnings: {:?}", engine.info().warnings);
    for _ in 0..secs * 2 {
        std::thread::sleep(Duration::from_millis(500));
        let m = &engine.stats().meters;
        println!("app audio {:.1} dB, mic out {:.1} dB", yappatone_core::lin_to_db(m.passthrough.take()), yappatone_core::lin_to_db(m.mic_out.take()));
    }
    drop(engine);
    pass.shutdown();
    mic.remove();
    Ok(())
}
