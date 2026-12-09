//! The voice document (presets + pre/post chains), its undo history, and turning it into UI models.

use std::path::Path;

use rand::Rng;
use serde::{Deserialize, Serialize};
use slint::{ModelRc, SharedString, VecModel};
use yappatone_core::chain::ChainSpec;
use yappatone_core::dsp::{self, ModuleFactory, ModuleSpec, eq};
use yappatone_core::params::{ParamKind as CoreKind, ParamSpec};

use crate::{EqBandItem, ModuleItem, ParamItem, ParamKind};

/// Which chain the voice page is editing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Editing {
    #[default]
    Voice,
    Pre,
    Post,
}

impl Editing {
    pub fn index(self) -> i32 {
        match self {
            Editing::Voice => 0,
            Editing::Pre => 1,
            Editing::Post => 2,
        }
    }
}

/// Everything about voices that's saved and undoable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceDoc {
    pub presets: Vec<ChainSpec>,
    pub current: usize,
    pub pre: ChainSpec,
    pub post: ChainSpec,
}

impl Default for VoiceDoc {
    fn default() -> Self {
        Self {
            presets: yappatone_core::presets::builtin(),
            current: 0,
            pre: yappatone_core::presets::default_pre(),
            post: yappatone_core::presets::default_post(),
        }
    }
}

impl VoiceDoc {
    pub fn load(path: &Path) -> Self {
        let mut doc: VoiceDoc = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).map_err(|e| log::warn!("{}: {e}", path.display())).ok())
            .unwrap_or_default();
        if doc.presets.is_empty() {
            doc.presets = yappatone_core::presets::builtin();
        }
        doc.current = doc.current.min(doc.presets.len() - 1);
        doc
    }

    pub fn chain(&self, editing: Editing) -> &ChainSpec {
        match editing {
            Editing::Voice => &self.presets[self.current],
            Editing::Pre => &self.pre,
            Editing::Post => &self.post,
        }
    }

    pub fn chain_mut(&mut self, editing: Editing) -> &mut ChainSpec {
        match editing {
            Editing::Voice => &mut self.presets[self.current],
            Editing::Pre => &mut self.pre,
            Editing::Post => &mut self.post,
        }
    }

    /// A name not used by any preset, based on `base`.
    pub fn unique_name(&self, base: &str) -> String {
        if !self.presets.iter().any(|p| p.name == base) {
            return base.to_string();
        }
        (2..).map(|n| format!("{base} {n}")).find(|n| !self.presets.iter().any(|p| &p.name == n)).unwrap()
    }
}

/// Linear undo history of whole-document snapshots (they're small).
pub struct History {
    entries: Vec<(String, VoiceDoc)>,
    pos: usize,
}

const MAX_HISTORY: usize = 100;

impl History {
    pub fn new(doc: &VoiceDoc) -> Self {
        Self { entries: vec![("Start".into(), doc.clone())], pos: 0 }
    }

    /// Record the document after an action. No-op if nothing changed.
    pub fn commit(&mut self, label: &str, doc: &VoiceDoc) {
        if self.entries[self.pos].1 == *doc {
            return;
        }
        self.entries.truncate(self.pos + 1);
        self.entries.push((label.to_string(), doc.clone()));
        if self.entries.len() > MAX_HISTORY {
            self.entries.remove(0);
        }
        self.pos = self.entries.len() - 1;
    }

    pub fn can_undo(&self) -> bool {
        self.pos > 0
    }
    pub fn can_redo(&self) -> bool {
        self.pos + 1 < self.entries.len()
    }
    pub fn undo(&mut self) -> Option<VoiceDoc> {
        self.jump(self.pos.checked_sub(1)?)
    }
    pub fn redo(&mut self) -> Option<VoiceDoc> {
        self.jump(self.pos + 1)
    }
    pub fn jump(&mut self, pos: usize) -> Option<VoiceDoc> {
        let entry = self.entries.get(pos)?;
        self.pos = pos;
        Some(entry.1.clone())
    }
    pub fn labels(&self) -> Vec<String> {
        self.entries.iter().map(|(l, _)| l.clone()).collect()
    }
    pub fn pos(&self) -> usize {
        self.pos
    }
}

// ---------- randomizing ----------

/// Randomize a module's parameters within musically sensible ranges.
pub fn randomize_module(spec: &mut ModuleSpec, factory: &ModuleFactory, rng: &mut impl Rng) {
    let params = factory.params(spec);
    let skip: &[&str] = dsp::info(&spec.kind).map(|i| i.no_randomize).unwrap_or(&[]);
    if spec.kind == "eq" {
        // Only reshape bands that are on, so the EQ keeps its character.
        for b in 0..eq::BANDS {
            let n = b + 1;
            if spec.params.get(&format!("b{n}_on")).copied().unwrap_or(0.0) >= 0.5 {
                spec.params.insert(format!("b{n}_gain"), rng.random_range(-9.0..9.0));
                let f = 20.0 * 1000f32.powf(rng.random_range(0.15..0.9));
                spec.params.insert(format!("b{n}_freq"), f);
            }
        }
        return;
    }
    for p in &params {
        if skip.contains(&p.id.as_str()) {
            continue;
        }
        let v = match p.kind {
            CoreKind::Bool => continue,
            CoreKind::Choice => rng.random_range(0..p.choices.len().max(1)) as f32,
            _ if p.id == "pitch" => rng.random_range(-12.0f32..12.0).round(),
            _ if p.id == "formant" => rng.random_range(-5.0f32..5.0),
            _ if p.id == "mix" => rng.random_range(0.5f32..1.0),
            _ if p.id == "feedback" => rng.random_range(0.0f32..0.6),
            _ => p.from_normalized(rng.random_range(0.2f32..0.8)),
        };
        spec.params.insert(p.id.clone(), p.sanitize(v));
    }
}

/// A new random voice built from a few fun modules.
pub fn random_voice(name: String, factory: &ModuleFactory, rng: &mut impl Rng) -> ChainSpec {
    let pool = ["eq", "distortion", "chorus", "flanger", "ringmod", "reverb", "delay", "bitcrush", "filter", "vibrato", "tremolo"];
    let mut chain = ChainSpec::new(&name);
    let mut pitch = ModuleSpec::new("pitch");
    randomize_module(&mut pitch, factory, rng);
    chain.modules.push(pitch);
    let extra = rng.random_range(1..=3);
    for _ in 0..extra {
        let kind = pool[rng.random_range(0..pool.len())];
        if chain.modules.iter().any(|m| m.kind == kind) {
            continue;
        }
        let mut m = ModuleSpec::new(kind);
        if kind == "eq" {
            for (n, f) in [(1, 300.0), (2, 2500.0)] {
                m.params.insert(format!("b{n}_on"), 1.0);
                m.params.insert(format!("b{n}_freq"), f);
            }
        }
        randomize_module(&mut m, factory, rng);
        if let Some(mix) = m.params.get_mut("mix") {
            *mix = mix.min(0.6);
        }
        chain.modules.push(m);
    }
    chain
}

// ---------- UI models ----------

/// The value as a plain number to type over (no unit, sensible decimals).
fn edit_text(spec: &ParamSpec, v: f32) -> String {
    let range = spec.max - spec.min;
    match spec.kind {
        CoreKind::Int => format!("{}", v.round() as i64),
        _ if range > 100.0 => format!("{v:.0}"),
        _ if range > 4.0 => format!("{v:.1}"),
        _ => format!("{v:.2}"),
    }
}

pub fn param_item(spec: &ParamSpec, value: f32) -> ParamItem {
    let kind = match spec.kind {
        CoreKind::Float => ParamKind::Float,
        CoreKind::Int => ParamKind::Int,
        CoreKind::Bool => ParamKind::Toggle,
        CoreKind::Choice => ParamKind::Choice,
    };
    ParamItem {
        name: spec.name.clone().into(),
        text: spec.format(value).into(),
        norm: spec.to_normalized(value),
        default_norm: spec.to_normalized(spec.default),
        kind,
        choices: ModelRc::new(VecModel::from(spec.choices.iter().map(SharedString::from).collect::<Vec<_>>())),
        index: value.round() as i32,
        edit_text: edit_text(spec, value).into(),
        min: spec.min,
        max: spec.max,
        log: spec.log,
    }
}

/// Frequency ↔ x position in the EQ graph (log scale, 20 Hz–20 kHz).
pub fn eq_x(freq: f32) -> f32 {
    ((freq / 20.0).ln() / 1000f32.ln()).clamp(0.0, 1.0)
}
pub fn eq_freq(x: f32) -> f32 {
    20.0 * 1000f32.powf(x.clamp(0.0, 1.0))
}
pub fn eq_range(values: &[f32]) -> f32 {
    if values.get(eq::RANGE_PARAM).copied().unwrap_or(0.0) >= 0.5 { 24.0 } else { 12.0 }
}
pub fn eq_y(db: f32, range: f32) -> f32 {
    (0.5 - db / (2.0 * range)).clamp(0.0, 1.0)
}
pub fn eq_db(y: f32, range: f32) -> f32 {
    (0.5 - y) * 2.0 * range
}

const EQ_POINTS: usize = 160;
const GRAPH_RATE: f32 = 48_000.0;

fn eq_freqs() -> Vec<f32> {
    (0..=EQ_POINTS).map(|i| eq_freq(i as f32 / EQ_POINTS as f32)).collect()
}

/// Path commands for an EQ response, in a `size.0`×`size.1` pixel viewbox.
fn path_from(db: &[f32], range: f32, closed: bool, size: (f32, f32)) -> String {
    use std::fmt::Write;
    let (w, h) = size;
    let mut s = String::with_capacity(db.len() * 14);
    let n = db.len().saturating_sub(1).max(1);
    if closed {
        let _ = write!(s, "M 0 {:.1} ", eq_y(0.0, range) * h);
    }
    for (i, d) in db.iter().enumerate() {
        let x = i as f32 / n as f32 * w;
        let y = eq_y(*d, range) * h;
        let cmd = if i == 0 && !closed { "M" } else { "L" };
        let _ = write!(s, "{cmd} {x:.1} {y:.1} ");
    }
    if closed {
        let _ = write!(s, "L {w:.1} {:.1} Z", eq_y(0.0, range) * h);
    }
    s
}

/// Spine colour index (see `Theme.category`).
fn category_index(c: dsp::Category) -> i32 {
    use dsp::Category::*;
    match c {
        Pitch => 0,
        Filter => 1,
        Dynamics => 2,
        Distortion => 3,
        Modulation => 4,
        Space => 5,
        Utility => 6,
        Script => 7,
    }
}

pub fn module_item(spec: &ModuleSpec, factory: &ModuleFactory, latency_ms: f32, eq_selected: i32, eq_size: (f32, f32)) -> ModuleItem {
    let specs = factory.params(spec);
    let values = spec.values(&specs);
    let info = dsp::info(&spec.kind);
    let latency = if latency_ms > 0.05 { format!("+{latency_ms:.1} ms") } else { String::new() };
    let mut item = ModuleItem {
        title: factory.name(spec).into(),
        description: info.map(|i| i.description).unwrap_or("").into(),
        latency: latency.into(),
        enabled: spec.enabled,
        is_eq: spec.kind == "eq",
        eq_selected: -1,
        category: info.map(|i| category_index(i.category)).unwrap_or(7),
        ..Default::default()
    };
    if spec.kind != "eq" {
        let params: Vec<ParamItem> = specs.iter().zip(&values).map(|(p, v)| param_item(p, *v)).collect();
        item.params = ModelRc::new(VecModel::from(params));
        return item;
    }

    let range = eq_range(&values);
    let freqs = eq_freqs();
    let total = eq::response_db(&values, GRAPH_RATE, &freqs);
    item.eq_curve = path_from(&total, range, false, eq_size).into();
    item.eq_grid_db = format!("+{}", range as i32 / 2).into();
    let bands = eq::bands_from_values(&values);
    item.eq_empty = !bands.iter().any(|b| b.on);
    let mut band_items = Vec::with_capacity(eq::BANDS);
    for (i, b) in bands.iter().enumerate() {
        let fill = if b.on {
            let c = b.coeffs(GRAPH_RATE);
            let db: Vec<f32> = freqs.iter().map(|f| c.magnitude_db(*f, GRAPH_RATE)).collect();
            path_from(&db, range, true, eq_size)
        } else {
            String::new()
        };
        let y = if b.kind.uses_gain() { eq_y(b.gain, range) } else { 0.5 };
        band_items.push(EqBandItem { on: b.on, x: eq_x(b.freq), y, color_index: i as i32, fill: fill.into() });
    }
    item.eq_bands = ModelRc::new(VecModel::from(band_items));
    if eq_selected >= 0 && bands.get(eq_selected as usize).is_some_and(|b| b.on) {
        item.eq_selected = eq_selected;
        let base = eq::band_param(eq_selected as usize, 0);
        let band_params: Vec<ParamItem> = (1..eq::PER_BAND).map(|f| param_item(&specs[base + f], values[base + f])).collect();
        item.eq_band_params = ModelRc::new(VecModel::from(band_params));
    }
    let footer: Vec<ParamItem> = [eq::OUTPUT_PARAM, eq::RANGE_PARAM].iter().map(|&i| param_item(&specs[i], values[i])).collect();
    item.eq_footer = ModelRc::new(VecModel::from(footer));
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_undo_redo() {
        let mut doc = VoiceDoc::default();
        let mut h = History::new(&doc);
        doc.current = 1;
        h.commit("select", &doc);
        doc.current = 2;
        h.commit("select", &doc);
        assert_eq!(h.undo().unwrap().current, 1);
        assert_eq!(h.undo().unwrap().current, 0);
        assert!(h.undo().is_none());
        assert_eq!(h.redo().unwrap().current, 1);
        // A new action drops the redo tail.
        doc.current = 3;
        h.commit("select", &doc);
        assert!(!h.can_redo());
        assert_eq!(h.labels().len(), 3);
    }

    #[test]
    fn eq_mapping_round_trips() {
        for f in [20.0, 100.0, 1000.0, 20_000.0] {
            assert!((eq_freq(eq_x(f)) - f).abs() / f < 1e-3);
        }
        assert!((eq_db(eq_y(6.0, 12.0), 12.0) - 6.0).abs() < 1e-4);
    }

    #[test]
    fn random_voice_is_valid() {
        let factory = ModuleFactory::new();
        let mut rng = rand::rng();
        for _ in 0..20 {
            let v = random_voice("R".into(), &factory, &mut rng);
            let (_, errors) = yappatone_core::chain::Chain::build(&v, &factory, 48_000.0, 256);
            assert!(errors.is_empty());
        }
    }
}
