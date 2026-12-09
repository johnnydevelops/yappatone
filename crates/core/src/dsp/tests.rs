//! Cross-module tests: every registered module, the presets, and the pitch shifter.

use std::f32::consts::TAU;

use realfft::RealFftPlanner;

use super::{info, Module, REGISTRY};
use crate::chain::{Chain, ChainSpec};
use crate::dsp::util::XorShift;
use crate::dsp::{ModuleFactory, ModuleSpec};
use crate::presets;

const SR: f32 = 48_000.0;

fn build(kind: &str, overrides: &[(&str, f32)]) -> Box<dyn Module> {
    let info = info(kind).unwrap();
    let mut m = (info.create)();
    m.prepare(SR, 512);
    for (i, p) in (info.params)().iter().enumerate() {
        let v = overrides.iter().find(|(id, _)| *id == p.id).map(|(_, v)| *v).unwrap_or(p.default);
        m.set_param(i, p.sanitize(v));
    }
    m.reset();
    m
}

fn run(m: &mut dyn Module, input: &[f32], block: usize) -> Vec<f32> {
    let mut out = input.to_vec();
    for chunk in out.chunks_mut(block) {
        m.process(chunk);
    }
    out
}

fn noise(len: usize) -> Vec<f32> {
    let mut rng = XorShift::new(1234);
    (0..len).map(|_| rng.next_f32() * 2.0 - 1.0).collect()
}

fn sine(freq: f32, len: usize) -> Vec<f32> {
    (0..len).map(|i| 0.5 * (TAU * freq * i as f32 / SR).sin()).collect()
}

/// Frequency of the strongest spectral peak of `x`.
fn dominant_freq(x: &[f32]) -> f32 {
    let n = x.len().next_power_of_two() / 2;
    let x = &x[x.len() - n..];
    let mut buf: Vec<f32> =
        x.iter().enumerate().map(|(i, s)| s * (0.5 - 0.5 * (TAU * i as f32 / n as f32).cos())).collect();
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(n);
    let mut spec = fft.make_output_vec();
    fft.process(&mut buf, &mut spec).unwrap();
    let (k, _) = spec.iter().enumerate().skip(2).max_by(|a, b| a.1.norm().total_cmp(&b.1.norm())).unwrap();
    k as f32 * SR / n as f32
}

#[test]
fn every_module_is_stable() {
    let two_seconds = (2.0 * SR) as usize;
    let input = noise(two_seconds);
    for info in REGISTRY {
        for block in [512, 37] {
            let mut m = build(info.id, &[]);
            let out = run(m.as_mut(), &input, block);
            assert!(out.iter().all(|s| s.is_finite()), "{}: non-finite output", info.id);
            let peak = out.iter().fold(0.0f32, |a, s| a.max(s.abs()));
            assert!(peak < 20.0, "{}: blew up (peak {peak})", info.id);

            m.reset();
            let silent = run(m.as_mut(), &vec![0.0; two_seconds], block);
            let peak = silent.iter().fold(0.0f32, |a, s| a.max(s.abs()));
            assert!(peak < 1e-4, "{}: silence in gave {peak} out", info.id);
        }
    }
}

#[test]
fn params_have_unique_ids_and_sane_defaults() {
    for info in REGISTRY {
        let params = (info.params)();
        let mut ids: Vec<_> = params.iter().map(|p| p.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), params.len(), "{}: duplicate param ids", info.id);
        for p in &params {
            assert!(p.min <= p.default && p.default <= p.max, "{}.{}: default out of range", info.id, p.id);
        }
        for id in info.no_randomize {
            assert!(params.iter().any(|p| p.id == *id), "{}: no_randomize names unknown param {id}", info.id);
        }
    }
}

fn check_chain(spec: &ChainSpec) {
    for m in &spec.modules {
        let info = info(&m.kind).unwrap_or_else(|| panic!("{}: unknown module {}", spec.name, m.kind));
        let params = (info.params)();
        for id in m.params.keys() {
            assert!(params.iter().any(|p| &p.id == id), "{}: {} has no param {id}", spec.name, m.kind);
        }
    }
    let (mut chain, errors) = Chain::build(spec, &ModuleFactory::new(), SR, 512);
    assert!(errors.is_empty(), "{}: {errors:?}", spec.name);
    let mut buf = noise(48_000);
    chain.process(&mut buf);
    assert!(buf.iter().all(|s| s.is_finite() && s.abs() < 20.0), "{}: bad output", spec.name);
}

#[test]
fn presets_are_valid() {
    let presets = presets::builtin();
    assert_eq!(presets.len(), 16);
    for p in &presets {
        check_chain(p);
    }
    check_chain(&presets::default_pre());
    check_chain(&presets::default_post());
}

#[test]
fn pitch_shifts_to_the_right_frequency() {
    let input = sine(220.0, 48_000);
    // (character, semitones, expected Hz)
    for (character, st, expected) in [(0.0, 12.0, 440.0), (1.0, 12.0, 440.0), (0.0, -12.0, 110.0), (1.0, -12.0, 110.0)] {
        let mut m = build("pitch", &[("pitch", st), ("character", character)]);
        let out = run(m.as_mut(), &input, 256);
        let f = dominant_freq(&out[m.latency() + 4096..]);
        assert!((f - expected).abs() / expected < 0.05, "character {character}, {st} st: got {f} Hz, want {expected}");
    }
}

#[test]
fn natural_pitch_is_transparent_at_zero() {
    let input = noise(16_384);
    let mut m = build("pitch", &[]);
    let lat = m.latency();
    let out = run(m.as_mut(), &input, 128);
    for i in lat + 2048..input.len() {
        assert!((out[i] - input[i - lat]).abs() < 1e-3, "sample {i} differs");
    }
}

#[test]
fn pitch_latency_matches_character() {
    let m = build("pitch", &[]);
    assert_eq!(m.latency(), 1024);
    let m = build("pitch", &[("character", 1.0)]);
    assert_eq!(m.latency(), 512);
}

#[test]
fn formant_shift_changes_spectrum_not_pitch() {
    let input = sine(220.0, 48_000);
    let mut m = build("pitch", &[("formant", 6.0)]);
    let out = run(m.as_mut(), &input, 256);
    let f = dominant_freq(&out[m.latency() + 4096..]);
    assert!((f - 220.0).abs() / 220.0 < 0.05, "formant shift moved pitch to {f}");
}

fn tail_energy(kind: &str, overrides: &[(&str, f32)], from_s: f32, to_s: f32) -> f32 {
    let mut m = build(kind, overrides);
    let mut input = vec![0.0; (6.0 * SR) as usize];
    input[..4800].copy_from_slice(&noise(4800));
    let out = run(m.as_mut(), &input, 512);
    out[(from_s * SR) as usize..(to_s * SR) as usize].iter().map(|s| s * s).sum()
}

#[test]
fn tails_decay() {
    for (kind, overrides) in [("reverb", vec![("size", 0.9), ("mix", 1.0)]), ("delay", vec![("feedback", 0.8), ("mix", 1.0)])] {
        let early = tail_energy(kind, &overrides, 0.1, 1.0);
        let late = tail_energy(kind, &overrides, 5.0, 5.9);
        assert!(early > 0.0, "{kind}: no tail");
        assert!(late < early * 0.05, "{kind}: tail doesn't decay ({early} -> {late})");
    }
}

#[test]
fn limiter_holds_ceiling() {
    let mut m = build("limiter", &[("ceiling", -6.0)]);
    let input: Vec<f32> = noise(48_000).iter().map(|s| s * 4.0).collect();
    let out = run(m.as_mut(), &input, 512);
    let ceiling = crate::db_to_lin(-6.0);
    assert!(out.iter().all(|s| s.abs() <= ceiling + 1e-6));
}

#[test]
fn chain_spec_of_every_module_round_trips() {
    let mut spec = ChainSpec::new("All");
    for info in REGISTRY {
        spec = spec.with(ModuleSpec::new(info.id));
    }
    let back: ChainSpec = serde_json::from_str(&serde_json::to_string(&spec).unwrap()).unwrap();
    assert_eq!(spec, back);
}

