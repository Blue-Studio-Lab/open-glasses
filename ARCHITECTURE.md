# Architecture

## Goals

1. **Low latency:** the first spoken word should come back under 2 s after you stop talking.
2. **Low token cost:** cost should stay flat as a conversation grows, instead of growing with every turn.
3. **Model freedom:** Opus, Sonnet or Haiku, chosen per turn kind or forced.
4. **Open and portable:** iOS first, then Android, with an optional desktop hub, and one shared core.

## Lessons from prior art

We studied [VisionClaude](https://github.com/mrdulasolutions/visionclaude) (MIT, Swift + TypeScript). It proved the concept, and it works in two modes: a Claude Code *channel* (an MCP server feeds phone messages into a running Claude Code session) and a REST *gateway* (Node.js plus the Messages API plus MCP tools). Here is what we kept and what we changed:

| Area | What we found | Open Glasses |
|---|---|---|
| Glasses stream | `raw` codec at 720×1280@30, with a `UIImage` built for every frame on the main thread and a JPEG made once a second | HEVC passthrough at 504×896, 15 fps. Frames are decoded only when one is needed. Motion comes from compressed frame sizes, so nothing is decoded to measure it. |
| Frame choice | the most recent JPEG from the last 1 s timer tick, possibly blurry | the sharpest, steadiest frame of the last 1.5 s. A repeated scene is detected with a 64-bit dHash and not resent. |
| Image size | full 720×1280 at q0.5, ~1,228 tokens | fitted to a token budget (default 432×768, ~442 tokens) |
| History | every image stays in history and is resent on every turn, for up to 30 minutes | text-only history; the image of the previous turn only (`images_kept = 1`) |
| Prompt caching | none; the mode prompt is pasted into every user message | stable system prompt, a cache breakpoint on the last stable turn, trimming in chunks so the cached prefix survives (caching starts once the prefix passes the API's 512-token minimum) |
| Streaming | the full reply first, then TTS (optionally ElevenLabs MP3) | streamed tokens go through the sentence splitter to on-device TTS, so the first sentence plays while the rest is generated |
| Model | a single configured model | presets (`quality`, `balanced`, `eco`) plus a per-turn router |
| Transport | plain HTTP/WS on the LAN; the token can travel in a query string | `og serve` is localhost-only without a token. On a network it needs a bearer token in a header, checked before the body is read. It speaks plain HTTP: use a TLS proxy or tunnel across networks (built-in TLS is on the roadmap). |
| Claude Code channel | great idea: reuse your sessions and all your MCP tools | on the roadmap as an optional hub backend, for long tasks rather than live voice |

## Components

```
crates/og-core    Rust, pure logic, no I/O (UniFFI bindings for Swift/Kotlin planned)
crates/og-engine  Rust, Claude client: photo prep with decoder limits, sessions, streaming, usage + cost report
crates/og-cli     Rust, the `og` binary: `og ask`, `og serve` (HTTP API, today's integration path), `og tokens`
apps/ios          Swift, glasses app (in progress): glasses SDK via SPM (not vendored), AVFoundation, Speech, Keychain
apps/android      Kotlin (later)
```

### og-core modules

| Module | Responsibility |
|---|---|
| `frame` | rank candidate frames (sharpness × motion penalty), detect "same scene" by Hamming distance |
| `budget` | image token estimate (`w·h/750`) including the API's own downscaling per model tier; fit a frame to a long side and a token cap |
| `context` | build `messages` with only the recent images, a cache breakpoint and chunked trimming |
| `router` | pick a model by turn kind or a forced model; tell which models accept server-side fallbacks |
| `speech` | split streamed text into speakable sentences (handles decimals, abbreviations, CJK punctuation and long unpunctuated text) |
| `sse` | parse Messages API stream events: usage, served model, fallbacks, refusals, errors, end of stream |
| `vision` | 64-bit difference hash and Laplacian sharpness on a grayscale buffer |

## Why Rust (and where not)

- **Yes, for the core and the hub:** one implementation of the policies for iOS, Android and desktop; predictable latency without a GC; a single static hub binary that's easy to install (`brew` or `cargo install`); memory safety for a long-running process that handles media buffers.
- **No, for media and the glasses SDK:** Apple's and Android's hardware codecs and speech engines are already optimal, and the glasses SDK is Swift/Kotlin only. Rewriting them would add FFI cost and gain nothing.

## Latency budget (target)

| Step | Target |
|---|---|
| End of speech detected (on-device) | 300–600 ms |
| Frame pick, resize and encode | < 50 ms |
| Claude time to first token (effort `low`) | 0.5–1.0 s |
| First sentence to speech | 100–200 ms |
| **Total to first spoken word** | **≈ 1.2–2.0 s** |
