//! Built-in voice presets and the default pre/post-processing chains.
//!
//! Every value is set explicitly, so presets sound the same even if a module's
//! defaults change later.

use crate::chain::ChainSpec;
use crate::dsp::ModuleSpec;

// Indices into `FilterType::NAMES` (EQ band types).
const PEAK: f32 = 0.0;
const LOW_SHELF: f32 = 1.0;
const HIGH_SHELF: f32 = 2.0;
const LOW_PASS: f32 = 3.0;
const HIGH_PASS: f32 = 4.0;

// Indices into the Filter module's type choice.
const F_LOW_PASS: f32 = 0.0;
const F_HIGH_PASS: f32 = 1.0;
const F_BAND_PASS: f32 = 2.0;

// Indices into the pitch module's characters.
const NATURAL: f32 = 0.0;
const ROBOTIC: f32 = 2.0;
const WHISPER: f32 = 3.0;

// Distortion modes.
const SOFT: f32 = 0.0;
const HARD: f32 = 1.0;

fn pitch(semitones: f32, formant: f32, character: f32) -> ModuleSpec {
    ModuleSpec::new("pitch")
        .with("pitch", semitones)
        .with("fine", 0.0)
        .with("formant", formant)
        .with("character", character)
        .with("mix", 1.0)
}

/// An EQ with the given bands: `(type, freq, gain dB, q)`.
fn eq(bands: &[(f32, f32, f32, f32)]) -> ModuleSpec {
    let mut m = ModuleSpec::new("eq").with("output", 0.0);
    for (i, &(kind, freq, gain, q)) in bands.iter().enumerate() {
        let n = i + 1;
        m = m
            .with(&format!("b{n}_on"), 1.0)
            .with(&format!("b{n}_type"), kind)
            .with(&format!("b{n}_freq"), freq)
            .with(&format!("b{n}_gain"), gain)
            .with(&format!("b{n}_q"), q);
    }
    m
}

fn filter(kind: f32, freq: f32, resonance: f32, steep: bool) -> ModuleSpec {
    ModuleSpec::new("filter")
        .with("type", kind)
        .with("freq", freq)
        .with("resonance", resonance)
        .with("slope", if steep { 1.0 } else { 0.0 })
}

fn distortion(drive: f32, tone: f32, mode: f32, mix: f32) -> ModuleSpec {
    ModuleSpec::new("distortion")
        .with("drive", drive)
        .with("tone", tone)
        .with("mode", mode)
        .with("mix", mix)
        .with("output", 0.0)
}

fn reverb(size: f32, damping: f32, predelay: f32, mix: f32) -> ModuleSpec {
    ModuleSpec::new("reverb")
        .with("size", size)
        .with("damping", damping)
        .with("predelay", predelay)
        .with("mix", mix)
}

fn ringmod(freq: f32, mix: f32) -> ModuleSpec {
    ModuleSpec::new("ringmod").with("freq", freq).with("mix", mix).with("waveform", 0.0)
}

fn chorus(rate: f32, depth: f32, mix: f32) -> ModuleSpec {
    ModuleSpec::new("chorus").with("rate", rate).with("depth", depth).with("feedback", 0.0).with("mix", mix)
}

fn vibrato(rate: f32, cents: f32) -> ModuleSpec {
    ModuleSpec::new("vibrato").with("rate", rate).with("depth", cents)
}

/// The built-in voice presets, in display order.
pub fn builtin() -> Vec<ChainSpec> {
    vec![
        ChainSpec::new("Clean"),
        ChainSpec::new("Chipmunk").with(pitch(12.0, 5.0, NATURAL)),
        ChainSpec::new("Kid").with(pitch(5.0, 3.0, NATURAL)),
        ChainSpec::new("Bright").with(eq(&[(HIGH_SHELF, 3500.0, 6.0, 0.7), (PEAK, 250.0, -2.0, 1.0)])),
        ChainSpec::new("Low").with(pitch(-5.0, -1.0, NATURAL)),
        ChainSpec::new("Deep Demon")
            .with(pitch(-12.0, -4.0, NATURAL))
            .with(distortion(10.0, 4000.0, SOFT, 0.35))
            .with(reverb(0.6, 0.5, 15.0, 0.25)),
        ChainSpec::new("Giant")
            .with(pitch(-8.0, -6.0, NATURAL))
            .with(eq(&[(LOW_SHELF, 200.0, 5.0, 0.7)]))
            .with(reverb(0.75, 0.6, 30.0, 0.2)),
        ChainSpec::new("Robot").with(pitch(0.0, 0.0, ROBOTIC)).with(ringmod(80.0, 0.3)),
        ChainSpec::new("Dalek")
            .with(ringmod(30.0, 1.0))
            .with(distortion(8.0, 6000.0, SOFT, 0.5))
            .with(eq(&[(HIGH_PASS, 250.0, 0.0, 0.7), (PEAK, 1200.0, 4.0, 1.2)])),
        ChainSpec::new("Alien")
            .with(pitch(3.0, 2.0, NATURAL))
            .with(ModuleSpec::new("flanger").with("rate", 0.4).with("depth", 0.8).with("feedback", 0.6).with("mix", 0.5))
            .with(vibrato(7.0, 40.0))
            .with(ringmod(440.0, 0.2)),
        ChainSpec::new("Radio")
            .with(eq(&[(HIGH_PASS, 300.0, 0.0, 0.7), (LOW_PASS, 3000.0, 0.0, 0.7), (PEAK, 1500.0, 3.0, 1.0)]))
            .with(distortion(14.0, 3500.0, SOFT, 0.6)),
        ChainSpec::new("Megaphone")
            .with(filter(F_BAND_PASS, 1500.0, 0.9, true))
            .with(distortion(24.0, 5000.0, HARD, 0.8))
            .with(eq(&[(PEAK, 2000.0, 6.0, 1.0)])),
        ChainSpec::new("Cave")
            .with(reverb(0.92, 0.3, 40.0, 0.45))
            .with(ModuleSpec::new("delay").with("time", 420.0).with("feedback", 0.35).with("damping", 0.5).with("mix", 0.25)),
        ChainSpec::new("Spectre")
            .with(pitch(-2.0, 0.0, WHISPER))
            .with(chorus(0.3, 0.7, 0.5))
            .with(reverb(0.85, 0.4, 20.0, 0.5)),
        ChainSpec::new("Underwater")
            .with(filter(F_LOW_PASS, 500.0, 2.0, true))
            .with(vibrato(3.0, 50.0))
            .with(chorus(1.2, 0.8, 0.6)),
        ChainSpec::new("Lo-Fi")
            .with(ModuleSpec::new("bitcrush").with("bits", 6.0).with("downsample", 6.0).with("mix", 1.0))
            .with(filter(F_LOW_PASS, 4000.0, 0.707, false)),
    ]
}

/// Default pre-processing chain (runs before the voice preset).
pub fn default_pre() -> ChainSpec {
    ChainSpec::new("Pre-processing")
        .with(
            ModuleSpec::new("gate")
                .with("threshold", -55.0)
                .with("attack", 1.0)
                .with("hold", 80.0)
                .with("release", 150.0)
                .with("range", -40.0),
        )
        .with(filter(F_HIGH_PASS, 70.0, 0.707, false))
}

/// Default post-processing chain (runs after the voice preset).
pub fn default_post() -> ChainSpec {
    ChainSpec::new("Post-processing").with(ModuleSpec::new("limiter").with("ceiling", -1.0).with("release", 60.0))
}
