//! HTTP API.
//!
//! POST   /v1/ask              {"question", "images": [base64...], "session"?, "preset"?, "model"?, "stream"?}
//!                             stream=false → JSON report; stream=true → SSE: text, sentence, refused, report, error
//! DELETE /v1/sessions/{id}    forget a conversation
//! GET    /health

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine as _;
use og_engine::{AskError, AskRequest, Chunk, Engine};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Semaphore;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_stream::StreamExt;
use tower_http::cors::{AllowOrigin, CorsLayer};

pub struct ServeOptions {
    pub addr: String,
    pub token: Option<String>,
    pub cors_origins: Vec<String>,
    pub max_concurrent: usize,
    /// Requests accepted per minute across all clients (0 = no limit).
    pub per_minute: u32,
    /// Stop answering for the rest of the day once estimated spend reaches this (None = no cap).
    pub daily_budget_usd: Option<f64>,
}

struct AppState {
    engine: Engine,
    token: Option<String>,
    bound: SocketAddr,
    busy: Arc<Semaphore>,
    limits: Mutex<Limits>,
    per_minute: u32,
    daily_budget_usd: Option<f64>,
}

/// Fixed-window request counter and daily spend meter.
struct Limits {
    window: Instant,
    count: u32,
    day: Instant,
    spent_usd: f64,
}

impl AppState {
    /// Counts this request; Err(message) when a limit is reached.
    fn admit(&self) -> Result<(), &'static str> {
        let mut l = self.limits.lock().unwrap();
        if l.day.elapsed() >= Duration::from_secs(24 * 3600) {
            l.day = Instant::now();
            l.spent_usd = 0.0;
        }
        if self.daily_budget_usd.is_some_and(|b| l.spent_usd >= b) {
            return Err("daily budget reached");
        }
        if l.window.elapsed() >= Duration::from_secs(60) {
            l.window = Instant::now();
            l.count = 0;
        }
        if self.per_minute > 0 && l.count >= self.per_minute {
            return Err("too many requests this minute");
        }
        l.count += 1;
        Ok(())
    }

    fn record_spend(&self, usd: Option<f64>) {
        if let Some(c) = usd {
            self.limits.lock().unwrap().spent_usd += c;
        }
    }
}

#[derive(Deserialize)]
struct AskBody {
    question: String,
    #[serde(default)]
    images: Vec<String>,
    session: Option<String>,
    preset: Option<String>,
    model: Option<String>,
    #[serde(default)]
    stream: bool,
}

pub async fn run(engine: Engine, o: ServeOptions) {
    let addr: SocketAddr = o.addr.parse().unwrap_or_else(|_| {
        eprintln!("bad --addr '{}' (example: 127.0.0.1:8787)", o.addr);
        std::process::exit(2)
    });
    let token = o.token.filter(|t| !t.is_empty());
    if !addr.ip().is_loopback() && token.is_none() {
        eprintln!("refusing to listen on {addr} without a token: set OG_TOKEN or --token-file");
        std::process::exit(2);
    }
    if token.as_ref().is_some_and(|t| t.len() < 16) {
        eprintln!("warning: the token is short; use at least 16 random characters (openssl rand -hex 16)");
    }
    let max = o.max_concurrent.max(1);
    let wildcard = o.cors_origins.iter().any(|x| x.trim() == "*");
    if wildcard && token.is_none() {
        eprintln!("--cors-origin '*' lets any web page call the API: it needs a token (OG_TOKEN or --token-file)");
        std::process::exit(2);
    }
    let mut origins = Vec::new();
    for x in o.cors_origins.iter().filter(|x| x.trim() != "*") {
        match x.trim().parse::<HeaderValue>() {
            Ok(v) => origins.push(v),
            Err(_) => {
                eprintln!("bad --cors-origin '{x}' (example: http://localhost:5173)");
                std::process::exit(2)
            }
        }
    }
    let state = Arc::new(AppState {
        engine,
        token,
        bound: addr,
        busy: Arc::new(Semaphore::new(max)),
        limits: Mutex::new(Limits { window: Instant::now(), count: 0, day: Instant::now(), spent_usd: 0.0 }),
        per_minute: o.per_minute,
        daily_budget_usd: o.daily_budget_usd,
    });

    let api = Router::new()
        .route("/v1/ask", post(ask))
        .route("/v1/sessions/{id}", delete(forget))
        // Runs before the body is read: unauthenticated requests never cost a parse.
        .route_layer(middleware::from_fn_with_state(state.clone(), guard));
    let mut app = Router::new()
        .route("/health", get(|| async { Json(json!({"ok": true, "version": env!("CARGO_PKG_VERSION")})) }))
        .merge(api)
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(state);
    if wildcard || !origins.is_empty() {
        let allow = if wildcard { AllowOrigin::any() } else { AllowOrigin::list(origins) };
        app = app.layer(
            CorsLayer::new()
                .allow_origin(allow)
                .allow_methods([Method::GET, Method::POST, Method::DELETE])
                .allow_headers([header::CONTENT_TYPE, header::AUTHORIZATION]),
        );
    }
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap_or_else(|e| {
        eprintln!("can't listen on {addr}: {e}");
        std::process::exit(1)
    });
    eprintln!("Open Glasses API on http://{addr}  (POST /v1/ask, up to {max} at a time)");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .unwrap_or_else(|e| eprintln!("server error: {e}"));
}

/// Token check when one is set; otherwise only accept requests addressed to localhost
/// (blocks DNS-rebinding attacks from web pages against a token-less local server).
async fn guard(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    match &state.token {
        Some(expected) => {
            let got = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer "))
                .unwrap_or("");
            if !constant_time_eq(got.as_bytes(), expected.as_bytes()) {
                return err(StatusCode::UNAUTHORIZED, "missing or wrong bearer token");
            }
        }
        None => {
            if !local_host_header(req.headers(), state.bound) {
                return err(StatusCode::FORBIDDEN, "without a token, only http://127.0.0.1 / localhost is accepted");
            }
        }
    }
    next.run(req).await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = (a.len() ^ b.len()) as u8 | ((a.len() ^ b.len()) >> 8) as u8;
    for (i, &x) in b.iter().enumerate() {
        diff |= a.get(i).copied().unwrap_or(0) ^ x;
    }
    diff == 0 && a.len() == b.len()
}

/// Host header names this machine: localhost, 127.0.0.1, [::1] or the exact address the server is bound to.
fn local_host_header(h: &HeaderMap, bound: SocketAddr) -> bool {
    let Some(host) = h.get(header::HOST).and_then(|v| v.to_str().ok()) else { return false };
    let port = bound.port();
    let ip = match bound.ip() {
        std::net::IpAddr::V6(v6) => format!("[{v6}]"),
        v4 => v4.to_string(),
    };
    ["127.0.0.1", "localhost", "[::1]", ip.as_str()]
        .iter()
        .any(|name| host == *name || host == format!("{name}:{port}"))
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({"error": msg.into()}))).into_response()
}

/// Client-facing error: our own validation messages are passed on; upstream details are logged, not leaked.
fn ask_error(e: &AskError) -> Response {
    match e {
        AskError::BadRequest(m) => err(StatusCode::BAD_REQUEST, m.clone()),
        AskError::Busy => err(StatusCode::TOO_MANY_REQUESTS, "busy, try again"),
        AskError::Api { status, kind, .. } => {
            eprintln!("upstream error: {e}");
            let code = match *status {
                429 => StatusCode::TOO_MANY_REQUESTS,
                529 | 503 => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::BAD_GATEWAY,
            };
            (code, Json(json!({"error": "upstream error", "upstream_status": status, "kind": kind}))).into_response()
        }
        AskError::Network(_) => {
            eprintln!("upstream error: {e}");
            err(StatusCode::BAD_GATEWAY, "upstream unavailable")
        }
    }
}

async fn forget(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    Json(json!({"forgotten": state.engine.reset(&id).await})).into_response()
}

async fn ask(State(state): State<Arc<AppState>>, body: Result<Json<AskBody>, JsonRejection>) -> Response {
    let body = match body {
        Ok(Json(b)) => b,
        Err(r) => {
            let code = if r.status() == StatusCode::PAYLOAD_TOO_LARGE { r.status() } else { StatusCode::BAD_REQUEST };
            return err(code, r.body_text());
        }
    };
    if let Err(why) = state.admit() {
        return err(StatusCode::TOO_MANY_REQUESTS, why);
    }
    let max = state.engine.settings.max_candidates;
    if body.images.len() > max {
        return err(StatusCode::BAD_REQUEST, format!("too many images (max {max})"));
    }
    let mut images = Vec::with_capacity(body.images.len());
    for (i, b64) in body.images.iter().enumerate() {
        // Accept raw base64 or a data URL.
        let raw = b64.split_once(";base64,").map(|(_, d)| d).unwrap_or(b64);
        match base64::engine::general_purpose::STANDARD.decode(raw.trim()) {
            Ok(b) => images.push(b),
            Err(_) => return err(StatusCode::BAD_REQUEST, format!("images[{i}] is not valid base64")),
        }
    }
    let req =
        AskRequest { session: body.session, question: body.question, images, preset: body.preset, model: body.model };

    let Ok(permit) = state.busy.clone().try_acquire_owned() else {
        return ask_error(&AskError::Busy);
    };

    if !body.stream {
        let res = state.engine.ask(req, |_| {}).await;
        drop(permit);
        return match res {
            Ok(r) => {
                state.record_spend(r.estimated_cost_usd);
                Json(r).into_response()
            }
            Err(e) => ask_error(&e),
        };
    }

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    let st = state.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let watch = tx.clone();
        let chunks = tx.clone();
        let work = st.engine.ask(req, move |c| {
            let ev = match c {
                Chunk::Text(t) => Event::default().event("text").data(t),
                Chunk::Sentence(s) => Event::default().event("sentence").data(s),
                Chunk::Refused { category } => Event::default().event("refused").data(category.unwrap_or_default()),
            };
            let _ = chunks.send(ev);
        });
        // Client gone → drop the request so Claude stops generating (and billing).
        let res = tokio::select! {
            r = work => r,
            _ = watch.closed() => return,
        };
        let last = match res {
            Ok(r) => {
                st.record_spend(r.estimated_cost_usd);
                Event::default().event("report").json_data(&r).unwrap_or_default()
            }
            Err(e) => {
                let msg = match &e {
                    AskError::BadRequest(m) => m.clone(),
                    other => {
                        eprintln!("upstream error: {other}");
                        "upstream error".to_string()
                    }
                };
                Event::default().event("error").data(msg)
            }
        };
        let _ = tx.send(last);
    });
    let stream = UnboundedReceiverStream::new(rx).map(Ok::<_, Infallible>);
    Sse::new(stream).keep_alive(KeepAlive::default()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_compare() {
        assert!(constant_time_eq(b"secret-token", b"secret-token"));
        assert!(!constant_time_eq(b"secret-tokeX", b"secret-token"));
        assert!(!constant_time_eq(b"secret", b"secret-token"));
        assert!(!constant_time_eq(b"", b"x"));
    }

    #[test]
    fn host_check() {
        let bound: SocketAddr = "127.0.0.1:8787".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "127.0.0.1:8787".parse().unwrap());
        assert!(local_host_header(&h, bound));
        h.insert(header::HOST, "localhost".parse().unwrap());
        assert!(local_host_header(&h, bound));
        h.insert(header::HOST, "evil.example:8787".parse().unwrap());
        assert!(!local_host_header(&h, bound));
        h.insert(header::HOST, "127.0.0.1:9999".parse().unwrap());
        assert!(!local_host_header(&h, bound));
        let other: SocketAddr = "127.0.0.2:8787".parse().unwrap();
        h.insert(header::HOST, "127.0.0.2:8787".parse().unwrap());
        assert!(local_host_header(&h, other));
    }
}
