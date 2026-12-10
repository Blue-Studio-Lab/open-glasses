//! Frame selection: send Claude the *right* frame, not every frame.
//!
//! The phone keeps cheap metadata for the last ~2 s of frames (sharpness, motion,
//! a 64-bit perceptual hash). When the wearer asks something, we pick the best
//! frame instead of the most recent one, and we skip frames Claude has already seen.

/// Cheap per-frame metadata computed on the phone (no model involved).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameMeta {
    /// Capture time in microseconds (phone clock).
    pub t_us: u64,
    /// Variance of the Laplacian (higher = sharper). Any monotonic sharpness metric works.
    pub sharpness: f32,
    /// 0.0 = static camera, 1.0 = strong motion (e.g. from compressed frame sizes).
    pub motion: f32,
    /// 64-bit difference hash of a 9x8 grayscale thumbnail.
    pub dhash: u64,
}

/// Hamming distance between two perceptual hashes (0 = identical, 64 = opposite).
pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

#[derive(Debug, Clone, Copy)]
pub struct SelectPolicy {
    /// Only frames newer than `now - window_us` are candidates.
    pub window_us: u64,
    /// Weight of motion as a penalty (motion blur hurts reading text).
    pub motion_penalty: f32,
    /// Frames this close (in hash bits) to what Claude last saw count as "nothing new".
    pub same_scene_bits: u32,
}

impl Default for SelectPolicy {
    fn default() -> Self {
        Self { window_us: 1_500_000, motion_penalty: 0.6, same_scene_bits: 6 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pick {
    /// Send this frame.
    Send(FrameMeta),
    /// The best frame shows the same scene Claude already saw: send text only and
    /// let the model reuse the earlier image (saves an image's worth of tokens).
    SameAsBefore(FrameMeta),
    /// No usable frame in the window.
    None,
}

/// Choose the frame to send at time `now_us`.
pub fn select(frames: &[FrameMeta], now_us: u64, last_sent: Option<u64>, p: SelectPolicy) -> Pick {
    let from = now_us.saturating_sub(p.window_us);
    let best = frames
        .iter()
        .filter(|f| f.t_us >= from && f.t_us <= now_us)
        .max_by(|a, b| score(a, p).total_cmp(&score(b, p)).then(a.t_us.cmp(&b.t_us)));
    match best {
        None => Pick::None,
        Some(f) => match last_sent {
            Some(h) if hamming(h, f.dhash) <= p.same_scene_bits => Pick::SameAsBefore(*f),
            _ => Pick::Send(*f),
        },
    }
}

/// Sharpness dominates; motion is a multiplicative penalty. Non-finite metrics never win.
fn score(f: &FrameMeta, p: SelectPolicy) -> f32 {
    let sharp = if f.sharpness.is_finite() { f.sharpness.max(0.0) } else { 0.0 };
    let motion = if f.motion.is_finite() { f.motion.clamp(0.0, 1.0) } else { 1.0 };
    sharp * (1.0 - p.motion_penalty.clamp(0.0, 1.0) * motion)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(t_ms: u64, sharp: f32, motion: f32, hash: u64) -> FrameMeta {
        FrameMeta { t_us: t_ms * 1000, sharpness: sharp, motion, dhash: hash }
    }

    #[test]
    fn picks_sharp_still_frame_over_newest_blurry_one() {
        let frames = [f(1000, 80.0, 0.0, 1), f(1400, 20.0, 0.9, 2)];
        assert_eq!(select(&frames, 1_500_000, None, SelectPolicy::default()), Pick::Send(frames[0]));
    }

    #[test]
    fn ignores_frames_outside_window() {
        let frames = [f(0, 100.0, 0.0, 1)];
        assert_eq!(select(&frames, 5_000_000, None, SelectPolicy::default()), Pick::None);
    }

    #[test]
    fn detects_same_scene() {
        let frames = [f(1000, 50.0, 0.0, 0b1011)];
        let pick = select(&frames, 1_200_000, Some(0b1001), SelectPolicy::default());
        assert!(matches!(pick, Pick::SameAsBefore(_)));
    }

    #[test]
    fn nan_metrics_never_win_and_ties_go_to_newest() {
        let frames = [f(1000, 50.0, 0.0, 1), f(1100, f32::NAN, f32::NAN, 2), f(1200, 50.0, 0.0, 3)];
        assert_eq!(select(&frames, 1_300_000, None, SelectPolicy::default()), Pick::Send(frames[2]));
    }

    #[test]
    fn hamming_counts_bits() {
        assert_eq!(hamming(0, u64::MAX), 64);
        assert_eq!(hamming(0b1010, 0b0011), 2);
    }
}
