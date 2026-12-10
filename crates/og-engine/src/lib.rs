//! og-engine: low-cost vision for any app.
//!
//! Give it one or more photos and a question; it picks the sharpest photo, skips it when
//! Claude already saw the same scene, fits it to a token budget, keeps a cache-friendly
//! conversation per session, streams the answer and reports exactly what it cost.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures_util::StreamExt;
use og_core::budget::{billed_tokens, fit, image_tokens, limits_for};
use og_core::context::{build_messages, trim, ContextPolicy, Turn};
use og_core::frame::hamming;
use og_core::router::{ModelRouter, TurnKind};
use og_core::speech::SentenceSplitter;
use og_core::sse::{parse_line, Event, Iteration, Usage};
use og_core::vision::{dhash, sharpness};
use serde::Serialize;
use serde_json::json;
use tokio::sync::Semaphore;

pub const API_URL: &str = "https://api.anthropic.com/v1/messages";
pub const API_VERSION: &str = "2026-10-21";
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

pub const DEFAULT_SYSTEM: &str = "You are the eyes and voice of a person wearing camera glasses or holding a camera. \
The attached photo is what they are looking at right now; it may be blurry or partial. \
Answer so it can be spoken aloud: one to three short sentences, no lists, no markdown, no emojis. \
Answer in the language of the question. If the photo is not enough, say what you need (closer, more light, another angle). \
Never identify people by their face, body or voice; you may describe what they are doing.";

#[derive(Debug, Clone)]
pub struct Settings {
    pub router: ModelRouter,
    pub system: String,
    pub max_tokens: u32,
    /// Longest side of the photo sent to Claude.
    pub max_long_side: u32,
    /// Hard cap on tokens per photo.
    pub max_image_tokens: u32,
    /// Hash bits under which a photo counts as "the same scene" as the last one sent.
    pub same_scene_bits: u32,
    pub context: ContextPolicy,
    /// Sessions idle longer than this are forgotten.
    pub session_ttl: Duration,
    /// At most this many live sessions; the least recently used is evicted.
    pub max_sessions: usize,
    pub jpeg_quality: u8,
    /// Candidate photos accepted per request.
    pub max_candidates: usize,
    pub max_question_chars: usize,
    /// Decoder limits against decompression bombs.
    pub max_image_dimension: u32,
    pub max_image_alloc_bytes: u64,
    /// Models a request may use. `None` = any.
    pub allowed_models: Option<Vec<String>>,
    /// Longest wait for the API to start answering, and for each next piece of the stream.
    pub idle_timeout: Duration,
    /// Longest time one answer may take in total, however the stream trickles.
    pub request_timeout: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            router: ModelRouter::quality(),
            system: DEFAULT_SYSTEM.to_string(),
            max_tokens: 2048,
            max_long_side: 768,
            max_image_tokens: 500,
            same_scene_bits: 6,
            context: ContextPolicy::default(),
            session_ttl: Duration::from_secs(30 * 60),
            max_sessions: 1000,
            jpeg_quality: 80,
            max_candidates: 8,
            max_question_chars: 4000,
            max_image_dimension: 8192,
            max_image_alloc_bytes: 256 << 20,
            allowed_models: None,
            idle_timeout: Duration::from_secs(60),
            request_timeout: Duration::from_secs(180),
        }
    }
}

/// A photo ready to send, with the metrics used to choose it.
#[derive(Debug, Clone)]
pub struct PreparedImage {
    pub jpeg_b64: String,
    pub width: u32,
    pub height: u32,
    pub sent_width: u32,
    pub sent_height: u32,
    pub tokens: u32,
    pub dhash: u64,
    pub sharpness: f32,
}

/// Decode (with limits), measure, resize and re-encode one photo. CPU only: run it off the async runtime.
pub fn prepare_image(bytes: &[u8], s: &Settings) -> Result<PreparedImage, String> {
    let mut reader =
        image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| format!("bad image: {e}"))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(s.max_image_dimension);
    limits.max_image_height = Some(s.max_image_dimension);
    limits.max_alloc = Some(s.max_image_alloc_bytes);
    reader.limits(limits);
    let img = reader.decode().map_err(|e| format!("bad image: {e}"))?;
    let (w, h) = (img.width(), img.height());
    let luma = img.to_luma8();
    let hash = dhash(luma.as_raw(), w as usize, h as usize);
    let sharp = sharpness(luma.as_raw(), w as usize, h as usize, 2);
    drop(luma);
    let (sw, sh) = fit(w, h, s.max_long_side, s.max_image_tokens);
    if sw == 0 || sh == 0 {
        return Err("image too small or limits set to zero".into());
    }
    let small = if (sw, sh) == (w, h) { img } else { img.resize_exact(sw, sh, image::imageops::FilterType::Triangle) };
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(Cursor::new(&mut jpeg), s.jpeg_quality.clamp(30, 95))
        .encode_image(&small.to_rgb8())
        .map_err(|e| format!("encode: {e}"))?;
    Ok(PreparedImage {
        jpeg_b64: base64::engine::general_purpose::STANDARD.encode(&jpeg),
        width: w,
        height: h,
        sent_width: sw,
        sent_height: sh,
        tokens: image_tokens(sw, sh),
        dhash: hash,
        sharpness: sharp,
    })
}

#[derive(Debug, Default, Clone)]
pub struct AskRequest {
    pub session: Option<String>,
    pub question: String,
    /// Encoded photos (JPEG, PNG or WebP). With several, the sharpest is used.
    pub images: Vec<Vec<u8>>,
    /// "quality" | "balanced" | "eco"
    pub preset: Option<String>,
    /// Force a model id for this request.
    pub model: Option<String>,
}

/// Streamed pieces of the answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Chunk {
    /// Raw text delta, as it arrives.
    Text(String),
    /// A complete sentence, ready for text-to-speech.
    Sentence(String),
    /// The model declined. Discard any text already received or spoken for this answer.
    Refused { category: Option<String> },
}

#[derive(Debug, Clone, Serialize)]
pub struct ImageReport {
    pub candidates: usize,
    pub original: [u32; 2],
    pub sent: Option<[u32; 2]>,
    pub tokens_sent: u32,
    /// What sending the original photo would have been billed (after the API's own downscaling).
    pub tokens_full_size: u32,
    pub skipped_same_scene: bool,
    pub sharpness: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct AskReport {
    pub session: String,
    /// Model that produced the answer (differs from `requested_model` after a server-side fallback).
    pub model: String,
    pub requested_model: String,
    pub fallback_used: bool,
    /// Empty when the model declined (`refused`).
    pub answer: String,
    pub stop_reason: String,
    pub refused: bool,
    pub refusal_category: Option<String>,
    pub input_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub output_tokens: u64,
    pub image: Option<ImageReport>,
    pub first_token_ms: Option<u64>,
    pub total_ms: u64,
    /// List-price estimate in USD (None for models without a known price).
    pub estimated_cost_usd: Option<f64>,
}

/// List prices in USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
}

/// List prices (cache writes are billed at 1.25× input for the 5-minute cache).
pub fn price(model: &str, total_input_tokens: u64) -> Option<Price> {
    let p = |input, output, cache_read| Some(Price { input, output, cache_read });
    match model {
        "claude-opus-5-5" => p(4.0, 20.0, 0.20),
        "claude-sonnet-5-5" => p(2.0, 10.0, 0.10),
        "claude-haiku-5-5" if total_input_tokens > 100_000 => p(0.50, 2.50, 0.05),
        "claude-haiku-5-5" => p(0.10, 0.50, 0.01),
        "claude-fable-5-2" => p(8.0, 40.0, 0.20),
        "claude-opus-5" | "claude-opus-4-8" => p(5.0, 25.0, 0.50),
        _ => None,
    }
}

fn cost_of(model: &str, u: &Usage) -> Option<f64> {
    let total_in = u.input_tokens + u.cache_read_input_tokens + u.cache_creation_input_tokens;
    let p = price(model, total_in)?;
    Some(
        (u.input_tokens as f64 * p.input
            + u.cache_read_input_tokens as f64 * p.cache_read
            + u.cache_creation_input_tokens as f64 * p.input * 1.25
            + u.output_tokens as f64 * p.output)
            / 1e6,
    )
}

/// Cost of a request: per attempt when the API reported `usage.iterations` (fallbacks), else one model.
fn cost(served: &str, usage: &Usage, iterations: &[Iteration]) -> Option<f64> {
    if iterations.is_empty() {
        return cost_of(served, usage);
    }
    iterations.iter().map(|it| cost_of(it.model.as_deref().unwrap_or(served), &it.usage)).sum()
}

struct Session {
    history: Vec<Turn>,
    last_hash: Option<u64>,
    touched: Instant,
}

#[derive(Debug)]
pub enum AskError {
    BadRequest(String),
    /// Too many requests are being processed.
    Busy,
    /// The API answered with an error (`status` is HTTP-like: 429 rate limit, 529 overloaded, ...).
    Api {
        status: u16,
        kind: String,
        message: String,
    },
    Network(String),
}

impl std::fmt::Display for AskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AskError::BadRequest(m) => write!(f, "bad request: {m}"),
            AskError::Busy => write!(f, "busy, try again"),
            AskError::Api { status, kind, message } => write!(f, "Claude API error {status} {kind}: {message}"),
            AskError::Network(m) => write!(f, "network: {m}"),
        }
    }
}

impl std::error::Error for AskError {}

fn status_for_kind(kind: &str) -> u16 {
    match kind {
        "rate_limit_error" => 429,
        "overloaded_error" => 529,
        "invalid_request_error" => 400,
        "authentication_error" => 401,
        "permission_error" => 403,
        "not_found_error" => 404,
        "request_too_large" => 413,
        _ => 500,
    }
}

/// Session ids from the client must be short and plain (they are bearer secrets for that conversation).
pub fn valid_session_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn random_session_id() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("OS random generator");
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("og_{hex}")
}

pub struct Engine {
    http: reqwest::Client,
    api_key: String,
    api_url: String,
    pub settings: Settings,
    sessions: Mutex<HashMap<String, Session>>,
    /// One async lock per session: asks on the same conversation run one at a time.
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    decode: Arc<Semaphore>,
}

impl Engine {
    pub fn new(api_key: impl Into<String>, settings: Settings) -> Self {
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        Self {
            http: reqwest::Client::builder().connect_timeout(Duration::from_secs(10)).build().expect("http client"),
            api_key: api_key.into(),
            api_url: API_URL.to_string(),
            settings,
            sessions: Mutex::new(HashMap::new()),
            locks: Mutex::new(HashMap::new()),
            decode: Arc::new(Semaphore::new(cpus.clamp(1, 8))),
        }
    }

    /// Point the engine at another Messages-API-compatible URL (tests, proxies).
    pub fn with_api_url(mut self, url: impl Into<String>) -> Self {
        self.api_url = url.into();
        self
    }

    fn session_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.locks.lock().unwrap();
        // Drop locks nobody holds and whose session is gone.
        if locks.len() > self.settings.max_sessions * 2 {
            let sessions = self.sessions.lock().unwrap();
            locks.retain(|k, l| Arc::strong_count(l) > 1 || sessions.contains_key(k));
        }
        locks.entry(id.to_string()).or_default().clone()
    }

    /// Forget a conversation. Waits for an answer in progress on it to finish first.
    pub async fn reset(&self, session: &str) -> bool {
        let lock = self.session_lock(session);
        let _g = lock.lock().await;
        self.sessions.lock().unwrap().remove(session).is_some()
    }

    /// Ask a question about what the camera sees. `on_chunk` receives the answer as it streams.
    pub async fn ask(&self, req: AskRequest, mut on_chunk: impl FnMut(Chunk) + Send) -> Result<AskReport, AskError> {
        let started = Instant::now();
        let s = &self.settings;
        let question = req.question.trim().to_string();
        if question.is_empty() {
            return Err(AskError::BadRequest("question is empty".into()));
        }
        if question.chars().count() > s.max_question_chars {
            return Err(AskError::BadRequest(format!("question longer than {} characters", s.max_question_chars)));
        }
        if req.images.len() > s.max_candidates {
            return Err(AskError::BadRequest(format!("too many images (max {})", s.max_candidates)));
        }
        let id = match req.session.as_deref().filter(|x| !x.is_empty()) {
            Some(x) if valid_session_id(x) => x.to_string(),
            Some(_) => return Err(AskError::BadRequest("session must be 8-64 characters of A-Z a-z 0-9 - _".into())),
            None => random_session_id(),
        };

        // Model.
        let mut router = match req.preset.as_deref() {
            Some(p) => ModelRouter::preset(p).ok_or_else(|| AskError::BadRequest(format!("unknown preset '{p}'")))?,
            None => s.router.clone(),
        };
        if let Some(m) = req.model.clone().filter(|m| !m.is_empty()) {
            router.force = Some(m);
        }

        // 1. Measure every candidate photo and keep the sharpest (bounded CPU, bounded memory).
        let candidates = req.images.len();
        let best = if candidates == 0 {
            None
        } else {
            let permit = self.decode.clone().acquire_owned().await.map_err(|_| AskError::Busy)?;
            let (images, s2) = (req.images, s.clone());
            let prepared: Vec<PreparedImage> = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                images.iter().filter_map(|b| prepare_image(b, &s2).ok()).collect()
            })
            .await
            .map_err(|e| AskError::BadRequest(e.to_string()))?;
            if prepared.is_empty() {
                return Err(AskError::BadRequest("no readable image (JPEG, PNG or WebP within size limits)".into()));
            }
            prepared.into_iter().max_by(|a, b| a.sharpness.total_cmp(&b.sharpness))
        };

        // 2. One ask at a time per conversation; read its state.
        let lock = self.session_lock(&id);
        let _guard = lock.lock().await;
        let (history, last_hash) = {
            let mut map = self.sessions.lock().unwrap();
            map.retain(|_, v| v.touched.elapsed() < s.session_ttl);
            match map.get(&id) {
                Some(v) => (v.history.clone(), v.last_hash),
                None => (Vec::new(), None),
            }
        };

        // 3. Same scene as the photo still in context? Then don't pay for it again.
        let prev_has_image = history.last().and_then(|t| t.image_b64.as_deref()).is_some_and(|b| !b.is_empty());
        let skipped = match (&best, last_hash) {
            (Some(b), Some(h)) => {
                prev_has_image && s.context.images_kept > 0 && hamming(b.dhash, h) <= s.same_scene_bits
            }
            _ => false,
        };
        let send = if skipped { None } else { best.clone() };
        let kind = if send.is_some() { TurnKind::Vision } else { TurnKind::Text };
        let requested_model = router.pick(kind).to_string();
        if let Some(allowed) = &s.allowed_models {
            if !allowed.iter().any(|m| m == &requested_model) {
                return Err(AskError::BadRequest(format!("model '{requested_model}' is not allowed on this server")));
            }
        }

        // 4. Request.
        let messages = build_messages(&history, &question, send.as_ref().map(|p| p.jpeg_b64.as_str()), s.context);
        let mut body = json!({
            "model": requested_model,
            "max_tokens": s.max_tokens,
            "system": [{"type": "text", "text": s.system, "cache_control": {"type": "ephemeral"}}],
            "messages": messages,
            "stream": true,
            "output_config": {"effort": router.effort},
        });
        let fallbacks = ModelRouter::supports_fallbacks(&requested_model);
        if fallbacks {
            body["fallbacks"] = json!("default");
        }
        let mut http = self
            .http
            .post(&self.api_url)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", API_VERSION)
            .header("content-type", "application/json");
        if fallbacks {
            http = http.header("anthropic-beta", FALLBACK_BETA);
        }
        let resp = tokio::time::timeout(s.idle_timeout, http.json(&body).send())
            .await
            .map_err(|_| AskError::Network("Claude API did not answer in time".into()))?
            .map_err(|e| AskError::Network(e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            let (kind, message) = read_error(resp, s.idle_timeout).await;
            return Err(AskError::Api { status: status.as_u16(), kind, message });
        }

        // 5. Stream.
        let mut answer = String::new();
        let mut usage = Usage::default();
        let mut served_model = requested_model.clone();
        let mut fallback_used = false;
        let mut stop = None;
        let mut ended = false;
        let mut first_token_ms = None;
        let mut splitter = SentenceSplitter::new(12);
        let mut buf: Vec<u8> = Vec::new();
        let mut stream = resp.bytes_stream();
        let deadline = started + s.request_timeout;
        let mut stream_done = false;
        while !stream_done || !buf.is_empty() {
            if !stream_done {
                let wait = s.idle_timeout.min(deadline.saturating_duration_since(Instant::now()));
                let next = tokio::time::timeout(wait, stream.next()).await.map_err(|_| {
                    AskError::Network(if Instant::now() >= deadline {
                        "the answer took too long".into()
                    } else {
                        "Claude stream stalled".into()
                    })
                })?;
                match next {
                    Some(part) => buf.extend_from_slice(&part.map_err(|e| AskError::Network(e.to_string()))?),
                    None => stream_done = true,
                }
            }
            // Complete lines; once the stream has ended, also a last line without a trailing newline.
            while let Some(pos) =
                buf.iter().position(|&b| b == b'\n').or_else(|| (stream_done && !buf.is_empty()).then(|| buf.len() - 1))
            {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line);
                match parse_line(line.trim_end()) {
                    Some(Event::Text(t)) => {
                        first_token_ms.get_or_insert(started.elapsed().as_millis() as u64);
                        answer.push_str(&t);
                        on_chunk(Chunk::Text(t.clone()));
                        for sentence in splitter.push(&t) {
                            on_chunk(Chunk::Sentence(sentence));
                        }
                    }
                    Some(Event::Start { model, usage: u }) => {
                        if let Some(m) = model {
                            served_model = m;
                        }
                        usage.merge(u);
                    }
                    Some(Event::Fallback { to_model }) => {
                        fallback_used = true;
                        if let Some(m) = to_model {
                            served_model = m;
                        }
                    }
                    Some(Event::Stop(st)) => {
                        usage.merge(st.usage);
                        if let Some(fb) = st.iterations.iter().rev().find(|i| i.kind == "fallback_message") {
                            fallback_used = true;
                            if let Some(m) = &fb.model {
                                served_model = m.clone();
                            }
                        }
                        stop = Some(st);
                    }
                    Some(Event::End) => ended = true,
                    Some(Event::Error { kind, message }) => {
                        return Err(AskError::Api { status: status_for_kind(&kind), kind, message })
                    }
                    None => {}
                }
            }
        }
        let Some(stop) = stop.filter(|_| ended) else {
            return Err(AskError::Network("the answer was cut off before it finished".into()));
        };
        let refused = stop.reason == "refusal";
        if refused {
            on_chunk(Chunk::Refused { category: stop.refusal_category.clone() });
            answer.clear();
        } else if let Some(rest) = splitter.finish() {
            on_chunk(Chunk::Sentence(rest));
        }

        // 6. Remember the turn (complete answers only).
        if !refused && !answer.is_empty() {
            let mut map = self.sessions.lock().unwrap();
            if !map.contains_key(&id) && map.len() >= s.max_sessions {
                if let Some(oldest) = map.iter().min_by_key(|(_, v)| v.touched).map(|(k, _)| k.clone()) {
                    map.remove(&oldest);
                }
            }
            let entry = map.entry(id.clone()).or_insert(Session {
                history: Vec::new(),
                last_hash: None,
                touched: Instant::now(),
            });
            entry.history.push(Turn {
                user_text: question.clone(),
                image_b64: send.as_ref().map(|p| p.jpeg_b64.clone()),
                assistant_text: answer.clone(),
            });
            // Free the bytes of photos that will never be sent again ("" keeps the "had a photo" marker).
            let keep_from = entry.history.len().saturating_sub(s.context.images_kept);
            for t in entry.history.iter_mut().take(keep_from) {
                if t.image_b64.is_some() {
                    t.image_b64 = Some(String::new());
                }
            }
            trim(&mut entry.history, s.context);
            if let Some(p) = &send {
                entry.last_hash = Some(p.dhash);
            }
            entry.touched = Instant::now();
        }

        let tier = limits_for(&served_model);
        Ok(AskReport {
            session: id,
            estimated_cost_usd: cost(&served_model, &usage, &stop.iterations),
            requested_model,
            model: served_model,
            fallback_used,
            answer,
            stop_reason: stop.reason,
            refused,
            refusal_category: stop.refusal_category,
            input_tokens: usage.input_tokens,
            cache_read_input_tokens: usage.cache_read_input_tokens,
            cache_creation_input_tokens: usage.cache_creation_input_tokens,
            output_tokens: usage.output_tokens,
            image: best.map(|b| ImageReport {
                candidates,
                original: [b.width, b.height],
                sent: send.as_ref().map(|p| [p.sent_width, p.sent_height]),
                tokens_sent: send.as_ref().map(|p| p.tokens).unwrap_or(0),
                tokens_full_size: billed_tokens(b.width, b.height, tier),
                skipped_same_scene: skipped,
                sharpness: b.sharpness,
            }),
            first_token_ms,
            total_ms: started.elapsed().as_millis() as u64,
        })
    }
}

/// Error type and message from a failed response, reading at most 8 KB.
async fn read_error(resp: reqwest::Response, wait: Duration) -> (String, String) {
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    while body.len() < 8192 {
        match tokio::time::timeout(wait, stream.next()).await {
            Ok(Some(Ok(b))) => body.extend_from_slice(&b),
            _ => break,
        }
    }
    body.truncate(8192);
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    let kind = v["error"]["type"].as_str().unwrap_or("api_error").to_string();
    let message = v["error"]["message"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| String::from_utf8_lossy(&body).chars().take(300).collect());
    (kind, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        let img = image::GrayImage::from_fn(w, h, |x, y| image::Luma([f(x, y)]));
        let mut out = Vec::new();
        image::DynamicImage::ImageLuma8(img).write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn prepare_fits_budget_and_measures() {
        let bytes = png(720, 1280, |x, y| if (x / 8 + y / 8) % 2 == 0 { 0 } else { 255 });
        let p = prepare_image(&bytes, &Settings::default()).unwrap();
        assert_eq!((p.width, p.height), (720, 1280));
        assert!(p.tokens <= 500 && p.sent_height <= 768, "{p:?}");
        assert!(p.sharpness > 0.0);
    }

    #[test]
    fn rejects_garbage_and_oversized() {
        assert!(prepare_image(b"not an image", &Settings::default()).is_err());
        let s = Settings { max_image_dimension: 100, ..Settings::default() };
        assert!(prepare_image(&png(200, 50, |_, _| 0), &s).is_err());
    }

    #[test]
    fn cost_uses_per_model_cache_price() {
        let u = Usage { input_tokens: 1_000_000, cache_read_input_tokens: 1_000_000, ..Default::default() };
        let c = cost_of("claude-opus-5-5", &u).unwrap();
        assert!((c - 4.2).abs() < 1e-9, "{c}");
        assert!(cost_of("unknown-model", &u).is_none());
    }

    #[test]
    fn cost_sums_fallback_iterations() {
        let it = |model: &str, out| Iteration {
            kind: "message".into(),
            model: Some(model.into()),
            usage: Usage { input_tokens: 1_000_000, output_tokens: out, ..Default::default() },
        };
        let c = cost("claude-opus-5", &Usage::default(), &[it("claude-opus-5-5", 0), it("claude-opus-5", 0)]).unwrap();
        assert!((c - 9.0).abs() < 1e-9, "{c}");
    }

    #[test]
    fn session_ids() {
        assert!(valid_session_id(&random_session_id()));
        assert!(!valid_session_id("short"));
        assert!(!valid_session_id("has space in it"));
        assert_ne!(random_session_id(), random_session_id());
    }
}
