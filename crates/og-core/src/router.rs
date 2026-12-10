//! Model routing: the model is a setting, not a constant.
//!
//! Opus is the best at reading photos; a cheaper model is plenty for a text-only
//! follow-up. Presets make that a one-word choice, and the wearer can always
//! force one model.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnKind {
    /// A new photo is attached.
    Vision,
    /// Text only (follow-up, chit-chat, a tool result to summarize).
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRouter {
    pub vision_model: String,
    pub text_model: String,
    /// When set, every turn uses this model.
    pub force: Option<String>,
    /// `output_config.effort` for spoken answers ("low" keeps latency down).
    pub effort: String,
}

impl ModelRouter {
    /// Best quality everywhere (default).
    pub fn quality() -> Self {
        Self {
            vision_model: "claude-opus-5-5".into(),
            text_model: "claude-opus-5-5".into(),
            force: None,
            effort: "low".into(),
        }
    }

    /// Opus for photos, Haiku for text-only turns.
    pub fn balanced() -> Self {
        Self { text_model: "claude-haiku-5-5".into(), ..Self::quality() }
    }

    /// Haiku everywhere: fastest and cheapest.
    pub fn eco() -> Self {
        Self { vision_model: "claude-haiku-5-5".into(), ..Self::balanced() }
    }

    pub fn preset(name: &str) -> Option<Self> {
        match name {
            "quality" => Some(Self::quality()),
            "balanced" => Some(Self::balanced()),
            "eco" => Some(Self::eco()),
            _ => None,
        }
    }

    pub fn pick(&self, kind: TurnKind) -> &str {
        if let Some(m) = &self.force {
            return m;
        }
        match kind {
            TurnKind::Vision => &self.vision_model,
            TurnKind::Text => &self.text_model,
        }
    }

    /// Models that accept server-side refusal fallbacks (`fallbacks: "default"`).
    pub fn supports_fallbacks(model: &str) -> bool {
        model.starts_with("claude-opus-5") || model.starts_with("claude-fable-5") || model == "claude-sonnet-5-5"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balanced_routes_by_turn_kind() {
        let r = ModelRouter::balanced();
        assert_eq!(r.pick(TurnKind::Vision), "claude-opus-5-5");
        assert_eq!(r.pick(TurnKind::Text), "claude-haiku-5-5");
    }

    #[test]
    fn force_wins() {
        let r = ModelRouter { force: Some("claude-sonnet-5-5".into()), ..ModelRouter::eco() };
        assert_eq!(r.pick(TurnKind::Vision), "claude-sonnet-5-5");
    }

    #[test]
    fn fallbacks_only_where_supported() {
        assert!(ModelRouter::supports_fallbacks("claude-opus-5-5"));
        assert!(!ModelRouter::supports_fallbacks("claude-haiku-5-5"));
    }
}
