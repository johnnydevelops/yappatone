//! Dev check: set up every downloadable engine in a folder and say a sentence with each.
//! `cargo run -p yappatone-tts --example install_and_speak -- <tools dir>`
use std::sync::atomic::AtomicBool;

use yappatone_tts::install as inst;
use yappatone_tts::{Cancel, Espeak, Piper, Sapi4, TtsEngine, TtsRequest};

fn main() -> anyhow::Result<()> {
    let tools = std::path::PathBuf::from(std::env::args().nth(1).expect("tools dir"));
    let cancel = AtomicBool::new(false);
    let mut show = |got: u64, total: Option<u64>| {
        if got % (8 << 20) < 65_536 {
            eprintln!("  {:.0} / {:.0} MB", got as f64 / 1e6, total.unwrap_or(0) as f64 / 1e6);
        }
    };
    let sapi = inst::installed_opensapi4(&tools).map(Ok).unwrap_or_else(|| inst::install_opensapi4(&tools, &mut show, &cancel))?;
    let piper = inst::installed_piper(&tools).map(Ok).unwrap_or_else(|| inst::install_piper(&tools, &mut show, &cancel))?;
    let espeak = inst::install_espeak(&tools, &mut show, &cancel)?;
    let voices = inst::piper_voices_dir(&tools);
    if !voices.join(format!("{}.onnx", inst::DEFAULT_PIPER_VOICE)).exists() {
        inst::install_piper_voice_by_key(inst::DEFAULT_PIPER_VOICE, &voices, &mut show, &cancel)?;
    }
    let engines: Vec<(Box<dyn TtsEngine>, Option<&str>)> = vec![
        (Box::new(Sapi4::new(Some(sapi), None)), Some("Sam")),
        (Box::new(Espeak::new(Some(espeak))), None),
        (Box::new(Piper::new(Some(piper), Some(voices))), None),
    ];
    for (e, voice) in engines {
        e.check().map_err(|h| anyhow::anyhow!("{}: {h}", e.name()))?;
        let voices = e.voices()?;
        let mut req = TtsRequest::new("Hello from Yappatone.");
        req.voice = voice.map(str::to_string).or_else(|| voices.first().map(|v| v.id.clone()));
        let pcm = e.synthesize(&req, &Cancel::new())?;
        println!("{}: {} voices, said it in {:.2} s of audio at {} Hz", e.name(), voices.len(), pcm.duration_secs(), pcm.sample_rate);
    }
    Ok(())
}
