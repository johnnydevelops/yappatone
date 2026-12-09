//! Small helpers.

use std::path::Path;
use std::process::Command;

/// Open a URL or a folder with the system's default handler.
pub fn open(target: &str) {
    let result = if cfg!(target_os = "windows") {
        Command::new("explorer").arg(target).spawn()
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg(target).spawn()
    } else {
        Command::new("xdg-open").arg(target).spawn()
    };
    if let Err(e) = result {
        log::warn!("couldn't open {target}: {e}");
    }
}

pub fn open_path(path: &Path) {
    open(&path.to_string_lossy());
}

/// Peak (linear) to a 0..1 meter position on a -60..0 dB scale.
pub fn meter_pos(peak: f32) -> f32 {
    ((yappatone_core::lin_to_db(peak) + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// Path commands for a mirrored waveform of peaks (0..1), in a `w`×`h` pixel viewbox.
pub fn mirrored_wave_path(peaks: &[f32], w: f32, h: f32) -> String {
    use std::fmt::Write;
    if peaks.is_empty() || w <= 0.0 || h <= 0.0 {
        return String::new();
    }
    let n = (peaks.len() - 1).max(1) as f32;
    let mid = h / 2.0;
    let amp = mid * 0.95;
    let mut s = String::with_capacity(peaks.len() * 24);
    for (i, p) in peaks.iter().enumerate() {
        let x = i as f32 / n * w;
        let y = mid - p.clamp(0.0, 1.0) * amp;
        let _ = write!(s, "{} {x:.1} {y:.1} ", if i == 0 { "M" } else { "L" });
    }
    for (i, p) in peaks.iter().enumerate().rev() {
        let x = i as f32 / n * w;
        let y = mid + p.clamp(0.0, 1.0) * amp;
        let _ = write!(s, "L {x:.1} {y:.1} ");
    }
    s.push('Z');
    s
}

/// Update `model` in place from `rows` when the row count matches, so Slint keeps the
/// elements it already made (and any drag in progress). Returns false if the caller must
/// replace the model instead.
pub fn update_rows<T: Clone + PartialEq + 'static>(model: &slint::ModelRc<T>, rows: &[T]) -> bool {
    use slint::Model;
    if model.row_count() != rows.len() {
        return false;
    }
    for (i, r) in rows.iter().enumerate() {
        if model.row_data(i).as_ref() != Some(r) {
            model.set_row_data(i, r.clone());
        }
    }
    true
}

/// Keep `old`'s model if it can be updated in place, else use `new`'s.
pub fn merge_model<T: Clone + PartialEq + 'static>(old: &slint::ModelRc<T>, new: slint::ModelRc<T>) -> slint::ModelRc<T> {
    use slint::Model;
    let rows: Vec<T> = new.iter().collect();
    if update_rows(old, &rows) { old.clone() } else { new }
}

/// "1 sound", "3 sounds".
pub fn count(n: usize, noun: &str) -> String {
    if n == 1 { format!("1 {noun}") } else { format!("{n} {noun}s") }
}
