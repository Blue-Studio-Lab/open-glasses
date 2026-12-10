//! End-to-end test of the engine against a local fake Messages API (no network, no key).

use std::io::Cursor;
use std::sync::{Arc, Mutex};

use og_engine::{AskRequest, Chunk, Engine, Settings};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SSE: &str = concat!(
    "event: message_start\n",
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"usage\":{\"input_tokens\":500,\"cache_read_input_tokens\":0,\"cache_creation_input_tokens\":0,\"output_tokens\":1}}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"It is a hex bolt. \"}}\n\n",
    "event: content_block_delta\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"About ten millimetres wide.\"}}\n\n",
    "event: message_delta\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":12}}\n\n",
    "event: message_stop\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

/// Model answers with a refusal after some partial text (mid-stream decline).
const REFUSAL: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":50,\"output_tokens\":1}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Sure, here is how. \"}}\n\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\",\"stop_details\":{\"type\":\"refusal\",\"category\":\"cyber\"}},\"usage\":{\"output_tokens\":4}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

/// Stream that stops without message_delta / message_stop (connection cut).
const CUT: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"usage\":{\"input_tokens\":50,\"output_tokens\":1}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"It is a\"}}\n\n",
);

/// Served by a fallback model.
const FALLBACK: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"claude-opus-5-5\",\"usage\":{\"input_tokens\":50,\"output_tokens\":1}}}\n\n",
    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"fallback\",\"from\":{\"model\":\"claude-opus-5-5\"},\"to\":{\"model\":\"claude-opus-5\"}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"It is a valve.\"}}\n\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
    "data: {\"type\":\"message_stop\"}\n\n",
);

async fn fake_api() -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    fake_api_with(SSE).await
}

/// Serves `sse` for every request and records each request body.
async fn fake_api_with(sse: &'static str) -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let seen = seen2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 65536];
                // Read headers, then exactly Content-Length bytes of body.
                let body = loop {
                    let n = sock.read(&mut tmp).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let head = String::from_utf8_lossy(&buf[..end]).to_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse().unwrap()))
                        .unwrap_or(0);
                    if buf.len() >= end + 4 + len {
                        break buf[end + 4..end + 4 + len].to_vec();
                    }
                };
                seen.lock().unwrap().push(serde_json::from_slice(&body).unwrap());
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            });
        }
    });
    (url, seen)
}

fn photo(seed: u32) -> Vec<u8> {
    let img = image::GrayImage::from_fn(720, 1280, |x, y| {
        image::Luma([if ((x + seed * 37) / 40 + y / 40).is_multiple_of(2) { 20 } else { 230 }])
    });
    let mut out = Vec::new();
    image::DynamicImage::ImageLuma8(img).write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg).unwrap();
    out
}

fn gradient() -> Vec<u8> {
    let img = image::GrayImage::from_fn(720, 1280, |x, _| image::Luma([(x * 255 / 719) as u8]));
    let mut out = Vec::new();
    image::DynamicImage::ImageLuma8(img).write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg).unwrap();
    out
}

#[tokio::test]
async fn streams_reports_and_skips_repeated_scene() {
    let (url, seen) = fake_api().await;
    let engine = Engine::new("test-key", Settings::default()).with_api_url(url);

    // Turn 1: a photo.
    let mut sentences = Vec::new();
    let r1 = engine
        .ask(AskRequest { question: "what is this?".into(), images: vec![photo(0)], ..Default::default() }, |c| {
            if let Chunk::Sentence(s) = c {
                sentences.push(s)
            }
        })
        .await
        .unwrap();
    assert_eq!(r1.answer, "It is a hex bolt. About ten millimetres wide.");
    assert_eq!(sentences, ["It is a hex bolt.", "About ten millimetres wide."]);
    assert_eq!((r1.input_tokens, r1.output_tokens), (500, 12));
    let img = r1.image.as_ref().unwrap();
    assert_eq!(img.tokens_full_size, 1228);
    assert!(img.tokens_sent <= 500 && !img.skipped_same_scene);
    assert_eq!(r1.model, "claude-opus-5-5");

    // Turn 2: same scene again → no new photo, previous one still in context.
    let r2 = engine
        .ask(
            AskRequest {
                session: Some(r1.session.clone()),
                question: "how wide?".into(),
                images: vec![photo(0)],
                ..Default::default()
            },
            |_| {},
        )
        .await
        .unwrap();
    assert!(r2.image.as_ref().unwrap().skipped_same_scene);

    // Turn 3: new scene, balanced preset, text-only fallback model must not be used (photo attached).
    let r3 = engine
        .ask(
            AskRequest {
                session: Some(r1.session.clone()),
                question: "and this?".into(),
                images: vec![gradient()],
                preset: Some("balanced".into()),
                ..Default::default()
            },
            |_| {},
        )
        .await
        .unwrap();
    assert!(!r3.image.as_ref().unwrap().skipped_same_scene);
    assert_eq!(r3.model, "claude-opus-5-5");

    // Turn 4: text only on balanced → Haiku.
    let r4 = engine
        .ask(
            AskRequest {
                session: Some(r1.session.clone()),
                question: "thanks, anything else?".into(),
                preset: Some("balanced".into()),
                ..Default::default()
            },
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(r4.model, "claude-haiku-5-5");

    let bodies = seen.lock().unwrap().clone();
    assert_eq!(bodies.len(), 4);
    let count_images = |b: &serde_json::Value| b.to_string().matches("\"type\":\"image\"").count();
    assert_eq!(count_images(&bodies[0]), 1);
    assert_eq!(count_images(&bodies[1]), 1, "turn 2 reuses turn 1's photo, sends no new one");
    assert_eq!(count_images(&bodies[2]), 1, "turn 1's photo dropped, only the new one");
    assert_eq!(count_images(&bodies[3]), 1, "turn 3's photo still in context for the follow-up");
    // System prompt is cacheable; Opus gets server-side fallbacks, Haiku does not.
    assert!(bodies[0]["system"][0]["cache_control"].is_object());
    assert_eq!(bodies[0]["fallbacks"], "default");
    assert!(bodies[3].get("fallbacks").is_none());
    // History carries a cache breakpoint once a turn is stable.
    assert!(bodies[3].to_string().contains("cache_control"));
}

#[tokio::test]
async fn rejects_empty_question_and_bad_image() {
    let engine = Engine::new("k", Settings::default()).with_api_url("http://127.0.0.1:9/never");
    assert!(engine.ask(AskRequest { question: " ".into(), ..Default::default() }, |_| {}).await.is_err());
    let bad = AskRequest { question: "q".into(), images: vec![b"nope".to_vec()], ..Default::default() };
    assert!(engine.ask(bad, |_| {}).await.is_err());
}

#[tokio::test]
async fn cut_off_stream_is_an_error_and_not_remembered() {
    let (url, seen) = fake_api_with(CUT).await;
    let engine = Engine::new("k", Settings::default()).with_api_url(url);
    let req = AskRequest { session: Some("session-cut-1".into()), question: "q".into(), ..Default::default() };
    assert!(engine.ask(req.clone(), |_| {}).await.is_err());
    // Next ask on the same session carries no history from the cut answer.
    let _ = engine.ask(req, |_| {}).await;
    let bodies = seen.lock().unwrap().clone();
    assert_eq!(bodies[1]["messages"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn refusal_discards_partial_text() {
    let (url, _) = fake_api_with(REFUSAL).await;
    let engine = Engine::new("k", Settings::default()).with_api_url(url);
    let mut refused = None;
    let r = engine
        .ask(AskRequest { question: "q".into(), ..Default::default() }, |c| {
            if let Chunk::Refused { category } = c {
                refused = Some(category)
            }
        })
        .await
        .unwrap();
    assert!(r.refused);
    assert_eq!(r.answer, "");
    assert_eq!(r.refusal_category.as_deref(), Some("cyber"));
    assert_eq!(refused, Some(Some("cyber".to_string())));
}

#[tokio::test]
async fn reports_the_fallback_model_that_answered() {
    let (url, _) = fake_api_with(FALLBACK).await;
    let engine = Engine::new("k", Settings::default()).with_api_url(url);
    let r = engine.ask(AskRequest { question: "q".into(), ..Default::default() }, |_| {}).await.unwrap();
    assert!(r.fallback_used);
    assert_eq!((r.requested_model.as_str(), r.model.as_str()), ("claude-opus-5-5", "claude-opus-5"));
    assert_eq!(r.answer, "It is a valve.");
}

#[tokio::test]
async fn enforces_request_limits() {
    let engine = Engine::new("k", Settings::default()).with_api_url("http://127.0.0.1:9/never");
    let many = AskRequest { question: "q".into(), images: vec![photo(0); 9], ..Default::default() };
    assert!(engine.ask(many, |_| {}).await.is_err());
    let bad_session = AskRequest { question: "q".into(), session: Some("x y".into()), ..Default::default() };
    assert!(engine.ask(bad_session, |_| {}).await.is_err());
    let s = Settings { allowed_models: Some(vec!["claude-haiku-5-5".into()]), ..Settings::default() };
    let engine = Engine::new("k", s).with_api_url("http://127.0.0.1:9/never");
    let opus = AskRequest { question: "q".into(), ..Default::default() };
    assert!(engine.ask(opus, |_| {}).await.unwrap_err().to_string().contains("not allowed"));
}

/// Valid answer whose last line has no trailing newline (some proxies strip it).
const NO_TRAILING_NEWLINE: &str = concat!(
    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"A bolt.\"}}\n\n",
    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
    "data: {\"type\":\"message_stop\"}",
);

#[tokio::test]
async fn accepts_last_line_without_newline() {
    let (url, _) = fake_api_with(NO_TRAILING_NEWLINE).await;
    let engine = Engine::new("k", Settings::default()).with_api_url(url);
    let r = engine.ask(AskRequest { question: "q".into(), ..Default::default() }, |_| {}).await.unwrap();
    assert_eq!(r.answer, "A bolt.");
}

#[tokio::test]
async fn silent_server_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/messages", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut tmp = [0u8; 65536];
                let _ = sock.read(&mut tmp).await;
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\r\n").await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await; // then nothing
            });
        }
    });
    let s = Settings { idle_timeout: std::time::Duration::from_millis(300), ..Settings::default() };
    let engine = Engine::new("k", s).with_api_url(url);
    let t = std::time::Instant::now();
    let r = engine.ask(AskRequest { question: "q".into(), ..Default::default() }, |_| {}).await;
    assert!(r.is_err());
    assert!(t.elapsed() < std::time::Duration::from_secs(5));
}
