//! Image token budgeting.
//!
//! Claude bills an image at roughly `width * height / 750` tokens, computed on the size
//! it actually processes: the API first shrinks images larger than the model's limit.
//! The glasses' 720x1280 frame costs ~1,228 tokens; a 432x768 frame keeps labels and
//! small parts readable for ~442 tokens.

/// Image size limits of a model family.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisionLimits {
    pub max_long_side: u32,
    pub max_pixels: u64,
}

/// High-resolution tier (Opus 4.7+, Sonnet 5+, Fable): 2576 px long side, ~3.75 MP (~4,784 tokens).
pub const HIGH_RES: VisionLimits = VisionLimits { max_long_side: 2576, max_pixels: 3_750_000 };
/// Earlier tier: 1568 px long side, ~1.15 MP (~1,600 tokens).
pub const STANDARD: VisionLimits = VisionLimits { max_long_side: 1568, max_pixels: 1_150_000 };

/// Limits for a model id. Unknown models get the smaller tier, so savings are never overstated.
pub fn limits_for(model: &str) -> VisionLimits {
    let high =
        ["claude-opus-5", "claude-opus-4-7", "claude-opus-4-8", "claude-sonnet-5", "claude-fable-", "claude-mythos-"];
    if high.iter().any(|p| model.starts_with(p)) {
        HIGH_RES
    } else {
        STANDARD
    }
}

/// Raw formula: tokens for an image of exactly `w` x `h` pixels.
pub fn image_tokens(w: u32, h: u32) -> u32 {
    ((w as u64 * h as u64) / 750) as u32
}

/// Tokens the API bills for an uploaded image of `w` x `h`, after its own downscaling.
pub fn billed_tokens(w: u32, h: u32, l: VisionLimits) -> u32 {
    if w == 0 || h == 0 {
        return 0;
    }
    let long = w.max(h) as f64;
    let px = w as f64 * h as f64;
    let s = (l.max_long_side as f64 / long).min((l.max_pixels as f64 / px).sqrt()).min(1.0);
    ((w as f64 * s) * (h as f64 * s) / 750.0) as u32
}

/// Size to send for a frame of `w` x `h` so that the long side is at most
/// `max_long_side` and the image costs at most `max_tokens`. Keeps aspect ratio,
/// never upscales, prefers even dimensions (friendly to hardware encoders).
/// Returns (0, 0) when the input or a limit is zero.
pub fn fit(w: u32, h: u32, max_long_side: u32, max_tokens: u32) -> (u32, u32) {
    if w == 0 || h == 0 || max_long_side == 0 || max_tokens == 0 {
        return (0, 0);
    }
    let long = w.max(h) as f64;
    let mut scale = (max_long_side as f64 / long).min(1.0);
    let tokens_at = |s: f64| (w as f64 * s) * (h as f64 * s) / 750.0;
    if tokens_at(scale) > max_tokens as f64 {
        scale = (max_tokens as f64 * 750.0 / (w as f64 * h as f64)).sqrt().min(scale);
    }
    let side = |orig: u32, v: f64| -> u32 {
        let even = (v.floor() as u32) & !1;
        even.max(2).min(orig).max(1)
    };
    let (mut fw, mut fh) = (side(w, w as f64 * scale), side(h, h as f64 * scale));
    // Rounding a very thin image up to 1-2 px can break the token cap: shrink the long side to fit.
    if image_tokens(fw, fh) > max_tokens {
        let cap = (max_tokens as u64 * 750) as f64;
        if fw >= fh {
            fw = ((cap / fh as f64).floor() as u32).max(1);
        } else {
            fh = ((cap / fw as f64).floor() as u32).max(1);
        }
        if image_tokens(fw, fh) > max_tokens {
            return (0, 0);
        }
    }
    (fw, fh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_glasses_frame_costs_about_1228_tokens() {
        assert_eq!(image_tokens(720, 1280), 1228);
        assert_eq!(billed_tokens(720, 1280, STANDARD), 1228); // under both limits
    }

    #[test]
    fn billed_tokens_apply_api_downscaling() {
        let phone = (4032, 3024);
        assert!(billed_tokens(phone.0, phone.1, STANDARD) <= 1_600);
        assert!(billed_tokens(phone.0, phone.1, HIGH_RES) <= 5_000);
        assert!(billed_tokens(phone.0, phone.1, HIGH_RES) > 4_000);
    }

    #[test]
    fn model_tiers() {
        assert_eq!(limits_for("claude-opus-5-5"), HIGH_RES);
        assert_eq!(limits_for("claude-sonnet-5-5"), HIGH_RES);
        assert_eq!(limits_for("claude-haiku-5-5"), STANDARD);
        assert_eq!(limits_for("something-else"), STANDARD);
    }

    #[test]
    fn fit_respects_long_side() {
        assert_eq!(fit(720, 1280, 768, 10_000), (432, 768));
    }

    #[test]
    fn fit_respects_token_cap() {
        let (w, h) = fit(720, 1280, 1280, 300);
        assert!(image_tokens(w, h) <= 300, "{w}x{h}");
        assert!(h > w);
    }

    #[test]
    fn fit_never_upscales_even_degenerate_sizes() {
        assert_eq!(fit(360, 640, 768, 10_000), (360, 640));
        let (w, h) = fit(1, 5000, 768, 500);
        assert_eq!(w, 1);
        assert!((766..=768).contains(&h), "{h}");
        assert_eq!(fit(10, 10, 0, 500), (0, 0));
        let (w, h) = fit(3, 100_000, 100_000, 1);
        assert!(image_tokens(w, h) <= 1, "{w}x{h}");
    }
}
