<div align="center">

# 👓 Open Glasses

**Low-cost vision for smart glasses, phones, robots and apps, powered by Claude.**

Send photos and a question, and get a spoken-style answer back. Open Glasses picks the sharpest photo, doesn't resend a scene Claude already saw, fits each image to a token budget and keeps the conversation cacheable. Every answer comes with a report of what it cost.

[![CI](https://github.com/Blue-Studio-Lab/open-glasses/actions/workflows/ci.yml/badge.svg)](https://github.com/Blue-Studio-Lab/open-glasses/actions/workflows/ci.yml)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)
[![Rust](https://img.shields.io/badge/core-Rust-orange)](crates)
[![Built by Blue Studio Lab](https://img.shields.io/badge/built%20by-Blue%20Studio%20Lab-0a7cff)](https://github.com/Blue-Studio-Lab)

</div>

## Why

Vision models read photos, not video. Most camera-to-LLM bridges send a full-size frame on every turn and keep every past image in the conversation, so the cost grows with each question. Open Glasses sends **the one right frame**, only when the scene changed:

| 20-question conversation, 720×1280 camera | Naive bridge | **Open Glasses** |
|---|---|---|
| Photo per question | full frame, ~1,228 tokens | sharpest frame at 432×768, ~442 tokens, only when the scene changed |
| Past photos | all of them, resent every turn | only the last one |
| Prompt caching | none | system prompt + text history (once past the 512-token minimum) |
| Input-token equivalents* | ~277,000 | **~16,100 (≈17× less)** |
| Input cost on Claude Opus 5.5* | ~$1.11 | **~$0.06** |

<sub>*Estimated by `og tokens` (20 questions, 60% show a new scene, Opus 5.5 list prices, cache reads at $0.20/MTok, cache writes at 1.25×). Output tokens are the same either way. Run `og tokens --help` to try your own assumptions. Every real answer returns its measured usage and cost in the `report`; please share yours in Discussions.</sub>

> Trade-off: smaller photos are cheaper, and 432×768 still reads labels and parts well. For fine print or detailed drawings, raise `--max-side` (or send a closer photo). You choose the balance between cost and detail.

## Quick start

```bash
git clone https://github.com/Blue-Studio-Lab/open-glasses && cd open-glasses
cargo install --path crates/og-cli          # needs Rust 1.88+ (https://rustup.rs); installs `og`
export ANTHROPIC_API_KEY=sk-ant-...           # your key from console.anthropic.com

og ask -i photo.jpg "What is this part and how do I remove it?"
og serve                                      # HTTP API on http://127.0.0.1:8787
og tokens --turns 20                          # cost model: naive vs Open Glasses
```

Then call it from any language:

```bash
curl -s localhost:8787/v1/ask -H 'content-type: application/json' \
  -d "{\"question\":\"Read the label\",\"images\":[\"$(base64 -i photo.jpg | tr -d '\n')\"]}"
```

Full reference with Python, JavaScript, Swift and Rust examples: **[docs/API.md](docs/API.md)**.

## Pick your model

| Preset | Photos | Text-only follow-ups | When |
|---|---|---|---|
| `quality` (default) | Claude Opus 5.5 | Claude Opus 5.5 | best reading of labels, parts and plans |
| `balanced` | Claude Opus 5.5 | Claude Haiku 5.5 | most apps |
| `eco` | Claude Haiku 5.5 | Claude Haiku 5.5 | high volume, lowest latency |

Any request can also force a model with `"model": "..."`, as long as the server's `--allow-models` list includes it (by default Opus, Sonnet and Haiku 5.5).

## How it works

```
camera / glasses ──▶ your app ──▶ og serve (or og-engine in-process)
                                    ├─ sharpness score per photo → keep the best
                                    ├─ 64-bit scene hash → skip if Claude already saw it
                                    ├─ resize to the token budget (default ≤ 500 tokens)
                                    ├─ cache-friendly context: text history + last photo
                                    └─▶ Claude Messages API (streaming, server-side fallback)
speaker / UI ◀── sentence-by-sentence stream + cost report ◀──┘
```

Built to run safely: decoder limits against image bombs, per-request caps, one answer at a time per conversation, random session ids, a model allowlist, per-minute and daily-spend limits, a token check before the body is read, localhost-only access without a token, timeouts, and cut-off streams that are never mistaken for answers.

| Crate | What it is |
|---|---|
| [`og-core`](crates/og-core) | pure logic, no I/O: frame scoring, scene hash, token budget, context and caching policy, model router, stream parser, sentence splitter |
| [`og-engine`](crates/og-engine) | embeddable Rust engine: photo prep, sessions, streaming Claude client, usage and cost reports |
| [`og-cli`](crates/og-cli) | the `og` binary: `ask`, `serve`, `tokens` |

Design notes and the comparison with prior art: [ARCHITECTURE.md](ARCHITECTURE.md).

## Roadmap

- [x] **v0.1:** core, engine, `og ask`, `og serve` HTTP API with streaming and cost reports
- [ ] **v0.2:** iOS app for camera glasses (Meta Wearables Device Access Toolkit): "Claude, …" voice trigger, best-frame capture from the HEVC stream, answers spoken in the glasses
- [ ] Swift and Kotlin bindings for og-core (UniFFI)
- [ ] MCP tools and Claude Code sessions through the hub
- [ ] Task recorder: narrated recordings → step-by-step manuals
- [ ] Dataset export (LeRobot format) for robot learning

Release notes: [CHANGELOG.md](CHANGELOG.md). Prebuilt binaries for macOS and Linux are attached to each [release](https://github.com/Blue-Studio-Lab/open-glasses/releases).

## Contributing

Stars, issues and pull requests all help. Read [CONTRIBUTING.md](CONTRIBUTING.md), pick a `good first issue`, or share your token and latency numbers in Discussions. Good ideas to take on: glare and text-aware frame scoring, an OCR pre-pass that saves a round trip, Android client, translations.

## Privacy

- Your API key stays on your machine. Open Glasses runs no server of its own.
- Don't hide or disable a camera's capture light. The default prompt tells Claude not to identify people.
- The glasses SDK isn't included here. It's fetched from Meta's official repository under Meta's terms.

## Credits and license

Created by **[Blue Studio Lab](https://github.com/Blue-Studio-Lab)**. Inspired by community work such as [VisionClaude](https://github.com/mrdulasolutions/visionclaude).

Licensed under [Apache-2.0](LICENSE). Under that license, redistributions must keep the [NOTICE](NOTICE) attribution. See [TRADEMARKS.md](TRADEMARKS.md) for the name and the "Powered by Open Glasses" badge, and [CITATION.cff](CITATION.cff) to cite the project.

Open Glasses is an independent project, not affiliated with or endorsed by Meta, EssilorLuxottica or Anthropic. Product names are trademarks of their owners.
