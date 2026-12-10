//! Conversation context with a token budget.
//!
//! Rules that keep cost flat instead of growing with every turn:
//! 1. History is append-only text. Images live only in the most recent
//!    `images_kept` turns (default 1, so a follow-up like "and how long is it?"
//!    still sees the last photo without resending it).
//! 2. A `cache_control` breakpoint sits on the last stable message, so the
//!    system prompt, tools and older turns are billed as cache reads (~10%).
//! 3. Old turns are dropped in chunks (hysteresis), not one per turn, so the
//!    cached prefix survives many turns instead of breaking on every request.

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub user_text: String,
    /// Base64 JPEG the wearer's glasses saw for this turn, if any.
    pub image_b64: Option<String>,
    pub assistant_text: String,
}

#[derive(Debug, Clone, Copy)]
pub struct ContextPolicy {
    pub images_kept: usize,
    /// When history grows past `max_turns`, it is cut back to `keep_after_trim`.
    pub max_turns: usize,
    pub keep_after_trim: usize,
}

impl Default for ContextPolicy {
    fn default() -> Self {
        Self { images_kept: 1, max_turns: 24, keep_after_trim: 12 }
    }
}

/// Drop old turns in one chunk once the history is too long.
pub fn trim(history: &mut Vec<Turn>, p: ContextPolicy) {
    if history.len() > p.max_turns {
        let drop = history.len() - p.keep_after_trim.min(p.max_turns);
        history.drain(..drop);
    }
}

fn image_block(b64: &str) -> Value {
    json!({"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": b64}})
}

fn user_message(text: &str, image: Option<&str>) -> Value {
    let mut content = Vec::new();
    if let Some(b64) = image {
        content.push(image_block(b64)); // image before text, as recommended
    }
    content.push(json!({"type": "text", "text": text}));
    json!({"role": "user", "content": content})
}

/// Messages API `messages` array for this request.
pub fn build_messages(history: &[Turn], text: &str, image: Option<&str>, p: ContextPolicy) -> Vec<Value> {
    let n = history.len();
    let first_with_image = n.saturating_sub(p.images_kept);
    let mut out = Vec::with_capacity(n * 2 + 1);
    for (i, t) in history.iter().enumerate() {
        // An empty string marks "this turn had a photo whose bytes were dropped": never send it.
        let img = if i >= first_with_image { t.image_b64.as_deref().filter(|b| !b.is_empty()) } else { None };
        let user_text = if t.image_b64.is_some() && img.is_none() {
            format!("[photo from the glasses, no longer attached] {}", t.user_text)
        } else {
            t.user_text.clone()
        };
        out.push(user_message(&user_text, img));
        let mut assistant = json!({"role": "assistant", "content": [{"type": "text", "text": t.assistant_text}]});
        // Breakpoint on the last turn whose content will not change on the next request.
        if i + 1 == first_with_image {
            assistant["content"][0]["cache_control"] = json!({"type": "ephemeral"});
        }
        out.push(assistant);
    }
    out.push(user_message(text, image));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(i: usize, img: bool) -> Turn {
        Turn { user_text: format!("q{i}"), image_b64: img.then(|| format!("IMG{i}")), assistant_text: format!("a{i}") }
    }

    #[test]
    fn only_recent_turn_keeps_its_image() {
        let h = vec![turn(0, true), turn(1, true)];
        let m = build_messages(&h, "q2", Some("IMG2"), ContextPolicy::default());
        let s = serde_json::to_string(&m).unwrap();
        assert!(!s.contains("IMG0"));
        assert!(s.contains("IMG1"));
        assert!(s.contains("IMG2"));
        assert!(s.contains("no longer attached] q0"));
    }

    #[test]
    fn cache_breakpoint_on_last_stable_assistant_turn() {
        let h = vec![turn(0, true), turn(1, false), turn(2, true)];
        let m = build_messages(&h, "q3", None, ContextPolicy::default());
        // history turns 0,1 are stable; turn 2 still carries its image
        assert!(m[3]["content"][0].get("cache_control").is_some());
        assert!(m[1]["content"][0].get("cache_control").is_none());
        assert!(m[5]["content"][0].get("cache_control").is_none());
    }

    #[test]
    fn dropped_photo_marker_is_never_sent() {
        let mut t = turn(0, true);
        t.image_b64 = Some(String::new());
        let p = ContextPolicy { images_kept: 5, ..ContextPolicy::default() };
        let m = build_messages(&[t], "q1", None, p);
        let s = serde_json::to_string(&m).unwrap();
        assert!(!s.contains("\"image\""));
        assert!(s.contains("no longer attached] q0"));
    }

    #[test]
    fn trims_in_chunks() {
        let p = ContextPolicy { images_kept: 1, max_turns: 4, keep_after_trim: 2 };
        let mut h: Vec<Turn> = (0..4).map(|i| turn(i, false)).collect();
        trim(&mut h, p);
        assert_eq!(h.len(), 4); // not over the limit yet
        h.push(turn(4, false));
        trim(&mut h, p);
        assert_eq!(h.iter().map(|t| t.user_text.as_str()).collect::<Vec<_>>(), ["q3", "q4"]);
    }
}
