//! Destructive edits for the sound editor. Ranges are in frames; `None` = the whole sound.

use std::ops::Range;

use super::SoundData;

fn clamp_range(data: &SoundData, r: Option<Range<usize>>) -> Range<usize> {
    let len = data.len_frames();
    match r {
        Some(r) => r.start.min(len)..r.end.min(len).max(r.start.min(len)),
        None => 0..len,
    }
}

/// Keep only `range`.
pub fn trim(data: &mut SoundData, range: Range<usize>) {
    let r = clamp_range(data, Some(range));
    data.frames = data.frames[r.start * 2..r.end * 2].to_vec();
}

/// Remove `range`.
pub fn cut(data: &mut SoundData, range: Range<usize>) {
    let r = clamp_range(data, Some(range));
    data.frames.drain(r.start * 2..r.end * 2);
}

/// Replace `range` with silence.
pub fn silence(data: &mut SoundData, range: Option<Range<usize>>) {
    let r = clamp_range(data, range);
    data.frames[r.start * 2..r.end * 2].fill(0.0);
}

/// Linear fade from silence over `range`.
pub fn fade_in(data: &mut SoundData, range: Option<Range<usize>>) {
    let r = clamp_range(data, range);
    let n = (r.end - r.start).max(1) as f32;
    for (i, f) in (r.start..r.end).enumerate() {
        let g = i as f32 / n;
        data.frames[f * 2] *= g;
        data.frames[f * 2 + 1] *= g;
    }
}

/// Linear fade to silence over `range`.
pub fn fade_out(data: &mut SoundData, range: Option<Range<usize>>) {
    let r = clamp_range(data, range);
    let n = (r.end - r.start).max(1) as f32;
    for (i, f) in (r.start..r.end).enumerate() {
        let g = 1.0 - (i + 1) as f32 / n;
        data.frames[f * 2] *= g;
        data.frames[f * 2 + 1] *= g;
    }
}

/// Reverse `range` in time.
pub fn reverse(data: &mut SoundData, range: Option<Range<usize>>) {
    let r = clamp_range(data, range);
    let (mut a, mut b) = (r.start, r.end);
    while b > a + 1 {
        b -= 1;
        data.frames.swap(a * 2, b * 2);
        data.frames.swap(a * 2 + 1, b * 2 + 1);
        a += 1;
    }
}

/// Change the level of `range` by `db`.
pub fn gain(data: &mut SoundData, db: f32, range: Option<Range<usize>>) {
    let r = clamp_range(data, range);
    let g = crate::db_to_lin(db);
    for s in &mut data.frames[r.start * 2..r.end * 2] {
        *s = (*s * g).clamp(-1.0, 1.0);
    }
}

/// Scale so the peak sits at `peak_db` (e.g. -1 dBFS).
pub fn normalize_peak(data: &mut SoundData, peak_db: f32) {
    let peak = data.peak();
    if peak > 1e-6 {
        let g = crate::db_to_lin(peak_db) / peak;
        data.frames.iter_mut().for_each(|s| *s *= g);
    }
}

/// The gain in dB that brings the sound to `target_lufs`, limited so peaks stay below -1 dBFS.
pub fn loudness_gain_db(data: &SoundData, target_lufs: f32) -> Option<f32> {
    let lufs = data.loudness_lufs()?;
    let wanted = target_lufs - lufs;
    let peak_db = crate::lin_to_db(data.peak().max(1e-6));
    Some(wanted.min(-1.0 - peak_db))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> SoundData {
        let mono: Vec<f32> = (0..n).map(|i| i as f32 / n as f32).collect();
        SoundData::from_interleaved(&mono, 1, 48_000)
    }

    #[test]
    fn trim_cut_reverse() {
        let mut s = ramp(100);
        trim(&mut s, 10..20);
        assert_eq!(s.len_frames(), 10);
        assert!((s.frames[0] - 0.1).abs() < 1e-6);
        let mut s = ramp(100);
        cut(&mut s, 0..50);
        assert_eq!(s.len_frames(), 50);
        let mut s = ramp(4);
        reverse(&mut s, None);
        assert_eq!(s.mono(), vec![0.75, 0.5, 0.25, 0.0]);
    }

    #[test]
    fn fades_and_gain() {
        let mut s = SoundData::from_interleaved(&[1.0; 10], 1, 48_000);
        fade_in(&mut s, None);
        assert_eq!(s.frames[0], 0.0);
        assert!(s.frames[18] > 0.8);
        let mut s = SoundData::from_interleaved(&[1.0; 10], 1, 48_000);
        fade_out(&mut s, Some(5..10));
        assert_eq!(s.frames[19], 0.0);
        assert_eq!(s.frames[0], 1.0);
        let mut s = SoundData::from_interleaved(&[0.5; 10], 1, 48_000);
        gain(&mut s, -6.0206, None);
        assert!((s.frames[3] - 0.25).abs() < 1e-3);
        normalize_peak(&mut s, 0.0);
        assert!((s.peak() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn loudness_gain_respects_peak() {
        let mono: Vec<f32> = (0..48_000).map(|i| 0.05 * (i as f32 * 0.06).sin()).collect();
        let s = SoundData::from_interleaved(&mono, 1, 48_000);
        let g = loudness_gain_db(&s, -14.0).unwrap();
        let peak_after = crate::lin_to_db(s.peak()) + g;
        assert!(peak_after <= -0.99);
    }
}
