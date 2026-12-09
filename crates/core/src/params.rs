//! Parameter descriptions shared by effect modules, scripts and TTS engines.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ParamKind {
    /// A continuous value between `min` and `max`.
    #[default]
    Float,
    /// A whole number between `min` and `max`.
    Int,
    /// An on/off switch, stored as 0.0 or 1.0.
    Bool,
    /// One of `choices`, stored as its index.
    Choice,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamSpec {
    /// Stable identifier used in saved presets.
    pub id: String,
    /// Label shown in the UI.
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// Unit suffix shown after the value ("st", "dB", "ms", "Hz", "%"…).
    pub unit: String,
    pub kind: ParamKind,
    #[serde(default)]
    pub choices: Vec<String>,
    /// Display the slider on a logarithmic scale (frequencies).
    #[serde(default)]
    pub log: bool,
}

impl ParamSpec {
    pub fn float(id: &str, name: &str, min: f32, max: f32, default: f32, unit: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            min,
            max,
            default,
            unit: unit.into(),
            kind: ParamKind::Float,
            choices: Vec::new(),
            log: false,
        }
    }

    pub fn log_float(id: &str, name: &str, min: f32, max: f32, default: f32, unit: &str) -> Self {
        Self { log: true, ..Self::float(id, name, min, max, default, unit) }
    }

    pub fn int(id: &str, name: &str, min: i32, max: i32, default: i32, unit: &str) -> Self {
        Self { kind: ParamKind::Int, ..Self::float(id, name, min as f32, max as f32, default as f32, unit) }
    }

    pub fn toggle(id: &str, name: &str, default: bool) -> Self {
        Self {
            kind: ParamKind::Bool,
            ..Self::float(id, name, 0.0, 1.0, if default { 1.0 } else { 0.0 }, "")
        }
    }

    pub fn choice(id: &str, name: &str, choices: &[&str], default: usize) -> Self {
        Self {
            kind: ParamKind::Choice,
            choices: choices.iter().map(|s| s.to_string()).collect(),
            ..Self::float(id, name, 0.0, (choices.len().max(1) - 1) as f32, default as f32, "")
        }
    }

    /// Clamp and quantise a value to what this parameter accepts.
    pub fn sanitize(&self, v: f32) -> f32 {
        let v = if v.is_finite() { v } else { self.default };
        let v = v.clamp(self.min, self.max);
        match self.kind {
            ParamKind::Float => v,
            ParamKind::Int | ParamKind::Choice => v.round(),
            ParamKind::Bool => {
                if v >= 0.5 {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    /// Position of `v` on the control, 0..=1, honouring the log scale.
    pub fn to_normalized(&self, v: f32) -> f32 {
        if self.max <= self.min {
            return 0.0;
        }
        if self.log && self.min > 0.0 {
            ((v.max(self.min) / self.min).ln() / (self.max / self.min).ln()).clamp(0.0, 1.0)
        } else {
            ((v - self.min) / (self.max - self.min)).clamp(0.0, 1.0)
        }
    }

    pub fn from_normalized(&self, n: f32) -> f32 {
        let n = n.clamp(0.0, 1.0);
        let v = if self.log && self.min > 0.0 {
            self.min * (self.max / self.min).powf(n)
        } else {
            self.min + (self.max - self.min) * n
        };
        self.sanitize(v)
    }

    /// Human-readable value, such as `+24.0 st` or `Natural`.
    pub fn format(&self, v: f32) -> String {
        match self.kind {
            ParamKind::Choice => self.choices.get(v.round() as usize).cloned().unwrap_or_default(),
            ParamKind::Bool => if v >= 0.5 { "On".into() } else { "Off".into() },
            ParamKind::Int => format!("{}{}", v.round() as i64, unit_suffix(&self.unit)),
            ParamKind::Float => {
                if self.unit == "Hz" && v.abs() >= 1000.0 {
                    return format!("{:.2} kHz", v / 1000.0);
                }
                let range = self.max - self.min;
                let s = if range > 100.0 {
                    format!("{v:.0}")
                } else if range > 4.0 {
                    format!("{v:.1}")
                } else {
                    format!("{v:.2}")
                };
                let s = if self.min < 0.0 && v >= 0.0 { format!("+{s}") } else { s };
                format!("{s}{}", unit_suffix(&self.unit))
            }
        }
    }
}

fn unit_suffix(unit: &str) -> String {
    if unit.is_empty() {
        String::new()
    } else if unit == "%" || unit == "x" {
        unit.to_string()
    } else {
        format!(" {unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_round_trip() {
        let p = ParamSpec::log_float("f", "Freq", 20.0, 20000.0, 1000.0, "Hz");
        let n = p.to_normalized(1000.0);
        assert!((p.from_normalized(n) - 1000.0).abs() < 0.5);
    }

    #[test]
    fn formats() {
        let p = ParamSpec::float("pitch", "Pitch", -24.0, 24.0, 0.0, "st");
        assert_eq!(p.format(24.0), "+24.0 st");
        let c = ParamSpec::choice("c", "Character", &["Natural", "Classic"], 0);
        assert_eq!(c.format(1.0), "Classic");
        assert_eq!(c.sanitize(0.7), 1.0);
    }
}
