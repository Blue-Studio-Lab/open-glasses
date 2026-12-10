//! `og` — Open Glasses command line.
//!
//!   og ask -i photo.jpg "what is this part?"     one question from the terminal
//!   og serve                                      HTTP API for glasses, phones, robots and apps
//!   og tokens --turns 20                          cost estimate: naive bridge vs Open Glasses
//!
//! Secrets come from the environment or files, never from arguments (other users can see those in `ps`):
//!   ANTHROPIC_API_KEY or --api-key-file;  OG_TOKEN or --token-file

mod serve;
mod tokens;

use std::io::Write;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use og_core::router::ModelRouter;
use og_engine::{AskRequest, Chunk, Engine, Settings};

#[derive(Parser)]
#[command(name = "og", version, about = "Open Glasses — low-cost vision with Claude")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Clone)]
pub struct EngineArgs {
    /// File holding the Anthropic API key (default: the ANTHROPIC_API_KEY environment variable).
    #[arg(long)]
    api_key_file: Option<PathBuf>,
    /// Default preset: quality | balanced | eco.
    #[arg(long, default_value = "quality")]
    preset: String,
    /// Longest side of the photo sent to Claude. Raise it for fine print; each step up costs more tokens.
    #[arg(long, default_value_t = 768)]
    max_side: u32,
    /// Max tokens per photo.
    #[arg(long, default_value_t = 500)]
    max_image_tokens: u32,
}

fn read_secret(file: Option<&PathBuf>, env: &str, what: &str) -> Option<String> {
    match file {
        Some(p) => match std::fs::read_to_string(p) {
            Ok(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
            Err(e) => {
                eprintln!("can't read {what} file {}: {e}", p.display());
                std::process::exit(2)
            }
        },
        None => std::env::var(env).ok().filter(|s| !s.is_empty()),
    }
}

impl EngineArgs {
    pub fn engine(&self, allowed_models: Option<Vec<String>>) -> Engine {
        let Some(key) = read_secret(self.api_key_file.as_ref(), "ANTHROPIC_API_KEY", "API key") else {
            eprintln!("set ANTHROPIC_API_KEY (or --api-key-file). Get a key at https://console.anthropic.com");
            std::process::exit(2)
        };
        let Some(router) = ModelRouter::preset(&self.preset) else {
            eprintln!("unknown preset '{}' (quality | balanced | eco)", self.preset);
            std::process::exit(2)
        };
        let s = Settings {
            router,
            max_long_side: self.max_side,
            max_image_tokens: self.max_image_tokens,
            allowed_models,
            ..Settings::default()
        };
        Engine::new(key, s)
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Ask one question about one or more photos (the sharpest is used).
    Ask {
        #[command(flatten)]
        engine: EngineArgs,
        /// Photo file (JPEG, PNG or WebP). Repeat to give several candidates.
        #[arg(short, long = "image")]
        images: Vec<PathBuf>,
        /// Force a model id (e.g. claude-haiku-5-5).
        #[arg(long)]
        model: Option<String>,
        /// Print the full JSON report.
        #[arg(long)]
        json: bool,
        question: String,
    },
    /// Run the HTTP API (POST /v1/ask). See docs/API.md.
    Serve {
        #[command(flatten)]
        engine: EngineArgs,
        /// Address to listen on. Non-loopback addresses require a token.
        #[arg(long, default_value = "127.0.0.1:8787")]
        addr: String,
        /// File holding the bearer token clients must send (default: the OG_TOKEN environment variable).
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Models clients may use, comma-separated, or "any".
        #[arg(long, default_value = "claude-opus-5-5,claude-sonnet-5-5,claude-haiku-5-5")]
        allow_models: String,
        /// Browser origin allowed to call the API (repeatable), e.g. http://localhost:5173.
        #[arg(long = "cors-origin")]
        cors_origins: Vec<String>,
        /// Answers processed at the same time; more get HTTP 429.
        #[arg(long, default_value_t = 8)]
        max_concurrent: usize,
        /// Requests accepted per minute across all clients (0 = no limit).
        #[arg(long, default_value_t = 60)]
        per_minute: u32,
        /// Stop answering for the rest of the day once estimated spend reaches this many USD.
        #[arg(long)]
        daily_budget_usd: Option<f64>,
    },
    /// Estimate token cost: naive bridge vs Open Glasses.
    Tokens(tokens::TokensArgs),
}

#[tokio::main]
async fn main() {
    match Cli::parse().cmd {
        Cmd::Tokens(a) => tokens::run(a),
        Cmd::Ask { engine, images, model, json, question } => ask(engine, images, model, json, question).await,
        Cmd::Serve {
            engine,
            addr,
            token_file,
            allow_models,
            cors_origins,
            max_concurrent,
            per_minute,
            daily_budget_usd,
        } => {
            let allowed = (allow_models.trim() != "any")
                .then(|| allow_models.split(',').map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).collect());
            let token = read_secret(token_file.as_ref(), "OG_TOKEN", "token");
            let opts = serve::ServeOptions { addr, token, cors_origins, max_concurrent, per_minute, daily_budget_usd };
            serve::run(engine.engine(allowed), opts).await
        }
    }
}

async fn ask(engine: EngineArgs, images: Vec<PathBuf>, model: Option<String>, json: bool, question: String) {
    let mut bytes = Vec::new();
    for p in &images {
        match std::fs::read(p) {
            Ok(b) => bytes.push(b),
            Err(e) => {
                eprintln!("can't read {}: {e}", p.display());
                std::process::exit(1);
            }
        }
    }
    let eng = engine.engine(None);
    let req = AskRequest { question, images: bytes, model, ..Default::default() };
    let res = eng
        .ask(req, |c| match c {
            Chunk::Text(t) => {
                print!("{t}");
                let _ = std::io::stdout().flush();
            }
            Chunk::Refused { category } => {
                println!("\n[declined{}]", category.map(|c| format!(": {c}")).unwrap_or_default())
            }
            Chunk::Sentence(_) => {}
        })
        .await;
    println!();
    match res {
        Ok(r) if json => println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default()),
        Ok(r) => {
            let img = r
                .image
                .as_ref()
                .map(|i| {
                    if i.skipped_same_scene {
                        " · photo skipped (same scene)".to_string()
                    } else {
                        format!(" · photo {} tokens (original would bill {})", i.tokens_sent, i.tokens_full_size)
                    }
                })
                .unwrap_or_default();
            let model = if r.fallback_used { format!("{} (fallback)", r.model) } else { r.model.clone() };
            eprintln!(
                "— {model} · in {} (+{} cached) · out {}{img} · {} ms · {}",
                r.input_tokens,
                r.cache_read_input_tokens,
                r.output_tokens,
                r.total_ms,
                r.estimated_cost_usd.map(|c| format!("~${c:.4}")).unwrap_or_else(|| "price unknown".into())
            );
        }
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
