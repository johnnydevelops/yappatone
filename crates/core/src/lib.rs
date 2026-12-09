//! Yappatone core: the realtime audio engine, voice effects, and the sound library.

pub mod chain;
pub mod dsp;
pub mod engine;
pub mod params;
pub mod presets;
pub mod sounds;

/// The sample rate the engine prefers to run at.
pub const PREFERRED_SAMPLE_RATE: u32 = 48_000;

pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn lin_to_db(lin: f32) -> f32 {
    20.0 * lin.max(1e-9).log10()
}
