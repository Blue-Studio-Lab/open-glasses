//! Minimal parser for the Claude Messages API server-sent events.

use serde_json::Value;

/// Token usage as reported by the API (input side from `message_start`, output from `message_delta`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub output_tokens: u64,
}

impl Usage {
    pub fn from_json(u: &Value) -> Self {
        let g = |k: &str| u[k].as_u64().unwrap_or(0);
        Self {
            input_tokens: g("input_tokens"),
            cache_read_input_tokens: g("cache_read_input_tokens"),
            cache_creation_input_tokens: g("cache_creation_input_tokens"),
            output_tokens: g("output_tokens"),
        }
    }

    /// Fold a later report into this one (non-zero fields win).
    pub fn merge(&mut self, o: Usage) {
        let pick = |a: &mut u64, b: u64| {
            if b > 0 {
                *a = b
            }
        };
        pick(&mut self.input_tokens, o.input_tokens);
        pick(&mut self.cache_read_input_tokens, o.cache_read_input_tokens);
        pick(&mut self.cache_creation_input_tokens, o.cache_creation_input_tokens);
        pick(&mut self.output_tokens, o.output_tokens);
    }
}

/// One attempt in `usage.iterations` (present when server-side fallbacks ran).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Iteration {
    /// "message" or "fallback_message" (the attempt that served the answer after a fallback).
    pub kind: String,
    pub model: Option<String>,
    pub usage: Usage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    pub reason: String,
    pub usage: Usage,
    /// `stop_details.category` on a refusal ("cyber", "bio", ...), if given.
    pub refusal_category: Option<String>,
    pub iterations: Vec<Iteration>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `message_start`: the model named by the message and the input-side usage.
    Start {
        model: Option<String>,
        usage: Usage,
    },
    Text(String),
    /// A `fallback` content block: the request switched to another model at this point.
    Fallback {
        to_model: Option<String>,
    },
    Stop(Stop),
    /// `message_stop`: the stream is complete. A stream that ends without it was cut off.
    End,
    /// An `error` event (`kind` is the API error type, e.g. "overloaded_error").
    Error {
        kind: String,
        message: String,
    },
}

/// Parse one SSE line. Only `data:` lines carry information; others return `None`.
pub fn parse_line(line: &str) -> Option<Event> {
    let data = line.strip_prefix("data:")?.trim();
    let v: Value = serde_json::from_str(data).ok()?;
    match v["type"].as_str()? {
        "content_block_delta" if v["delta"]["type"] == "text_delta" => {
            Some(Event::Text(v["delta"]["text"].as_str()?.to_string()))
        }
        "content_block_start" if v["content_block"]["type"] == "fallback" => {
            Some(Event::Fallback { to_model: v["content_block"]["to"]["model"].as_str().map(str::to_string) })
        }
        "message_start" => Some(Event::Start {
            model: v["message"]["model"].as_str().map(str::to_string),
            usage: Usage::from_json(&v["message"]["usage"]),
        }),
        "message_delta" => {
            let reason = v["delta"]["stop_reason"].as_str()?.to_string();
            let iterations = v["usage"]["iterations"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|it| Iteration {
                            kind: it["type"].as_str().unwrap_or("message").to_string(),
                            model: it["model"].as_str().map(str::to_string),
                            usage: Usage::from_json(it),
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(Event::Stop(Stop {
                reason,
                usage: Usage::from_json(&v["usage"]),
                refusal_category: v["delta"]["stop_details"]["category"].as_str().map(str::to_string),
                iterations,
            }))
        }
        "message_stop" => Some(Event::End),
        "error" => Some(Event::Error {
            kind: v["error"]["type"].as_str().unwrap_or("error").to_string(),
            message: v["error"]["message"].as_str().unwrap_or("error").to_string(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_stop_and_end() {
        let t = r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hola"}}"#;
        assert_eq!(parse_line(t), Some(Event::Text("Hola".into())));
        let s = r#"data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}"#;
        let Some(Event::Stop(stop)) = parse_line(s) else { panic!() };
        assert_eq!((stop.reason.as_str(), stop.usage.output_tokens), ("end_turn", 3));
        assert_eq!(parse_line(r#"data: {"type":"message_stop"}"#), Some(Event::End));
    }

    #[test]
    fn parses_start_with_model_and_usage() {
        let m = r#"data: {"type":"message_start","message":{"id":"m","model":"claude-opus-5-5","usage":{"input_tokens":120,"cache_read_input_tokens":900,"cache_creation_input_tokens":0,"output_tokens":1}}}"#;
        let Some(Event::Start { model, usage }) = parse_line(m) else { panic!() };
        assert_eq!(model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!((usage.input_tokens, usage.cache_read_input_tokens), (120, 900));
    }

    #[test]
    fn parses_refusal_fallback_and_errors() {
        let r = r#"data: {"type":"message_delta","delta":{"stop_reason":"refusal","stop_details":{"type":"refusal","category":"cyber"}},"usage":{"output_tokens":0,"iterations":[{"type":"message","model":"claude-opus-5-5","input_tokens":10,"output_tokens":0},{"type":"fallback_message","model":"claude-opus-5","input_tokens":10,"output_tokens":5}]}}"#;
        let Some(Event::Stop(stop)) = parse_line(r) else { panic!() };
        assert_eq!(stop.refusal_category.as_deref(), Some("cyber"));
        assert_eq!(stop.iterations.len(), 2);
        assert_eq!(stop.iterations[1].kind, "fallback_message");
        let f = r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"fallback","from":{"model":"a"},"to":{"model":"claude-opus-5"}}}"#;
        assert_eq!(parse_line(f), Some(Event::Fallback { to_model: Some("claude-opus-5".into()) }));
        let e = r#"data: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
        assert_eq!(parse_line(e), Some(Event::Error { kind: "overloaded_error".into(), message: "Overloaded".into() }));
    }

    #[test]
    fn ignores_other_lines() {
        assert_eq!(parse_line("event: ping"), None);
        assert_eq!(parse_line(r#"data: {"type":"ping"}"#), None);
        let thinking =
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"x"}}"#;
        assert_eq!(parse_line(thinking), None);
    }
}
