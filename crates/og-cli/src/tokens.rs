//! `og tokens` — estimate what a camera conversation costs, comparing a naive bridge
//! (full photo every turn, every photo kept in history, no caching) with Open Glasses.
//!
//! The model is deliberately simple and its assumptions are printed. Real numbers come
//! back with every `og ask` / `og serve` answer in the report.

use og_core::budget::{billed_tokens, fit, image_tokens, limits_for};
use og_engine::{price, DEFAULT_SYSTEM};

#[derive(clap::Args)]
pub struct TokensArgs {
    /// Questions in the conversation.
    #[arg(long, default_value_t = 20)]
    turns: u32,
    /// Share of questions that come with a new scene (0..1).
    #[arg(long, default_value_t = 0.6)]
    new_scene: f64,
    /// Camera frame size, WxH.
    #[arg(long, default_value = "720x1280")]
    frame: String,
    /// Model used for prices and image limits.
    #[arg(long, default_value = "claude-opus-5-5")]
    model: String,
    /// Tokens per question + spoken answer.
    #[arg(long, default_value_t = 80)]
    text_per_turn: u32,
    /// Smallest prefix the API will cache, in tokens.
    #[arg(long, default_value_t = 512)]
    cache_min: u32,
}

pub fn run(a: TokensArgs) {
    let (w, h) =
        a.frame.split_once('x').and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?))).unwrap_or_else(|| {
            eprintln!("bad --frame '{}' (example: 720x1280)", a.frame);
            std::process::exit(2)
        });
    let full = billed_tokens(w, h, limits_for(&a.model)) as f64;
    let (sw, sh) = fit(w, h, 768, 500);
    let small = image_tokens(sw, sh) as f64;
    let system = (DEFAULT_SYSTEM.len() / 4) as f64; // ~4 characters per token
    let text = a.text_per_turn as f64;
    let new_scene = a.new_scene.clamp(0.0, 1.0);
    let Some(p) = price(&a.model, 0) else {
        eprintln!("no price known for '{}'", a.model);
        std::process::exit(2)
    };
    let (read, write) = (p.cache_read / p.input, 1.25);

    // Naive bridge: every turn resends the system prompt, all text and every photo so far.
    let mut naive = 0.0;
    for t in 0..a.turns {
        naive += system + t as f64 * (full + text) + full + text;
    }

    // Open Glasses: stable prefix (system + text history) cached once it reaches the minimum;
    // only the previous and the current photo are sent, and only when the scene changed.
    let mut og = 0.0;
    let mut cached = 0.0;
    for t in 0..a.turns {
        let prefix = system + t as f64 * text;
        let prefix_cost = if prefix >= a.cache_min as f64 {
            let c = cached * read + (prefix - cached) * write;
            cached = prefix;
            c
        } else {
            prefix
        };
        let photos = new_scene * small * if t > 0 { 2.0 } else { 1.0 };
        og += prefix_cost + photos + text;
    }

    let usd = |tok: f64| tok * p.input / 1e6;
    println!("frame {w}x{h}: {full:.0} tokens as billed by {}, {small:.0} tokens at {sw}x{sh}", a.model);
    println!(
        "{} turns, {:.0}% new scenes, system ~{system:.0} tokens, cache from {} tokens (reads x{read}, writes x{write})",
        a.turns,
        new_scene * 100.0,
        a.cache_min
    );
    println!("naive bridge : {naive:>10.0} input-token equivalents  ~${:.2}", usd(naive));
    println!("open glasses : {og:>10.0} input-token equivalents  ~${:.2}", usd(og));
    println!("saving       : {:>9.1}x  (input only; output tokens are the same)", naive / og.max(1.0));
}
