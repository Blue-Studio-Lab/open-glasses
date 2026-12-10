# Changelog

## 0.1.0 (2026-12-10)

First public release.

- **og-core:** frame scoring (sharpness × motion), 64-bit scene hash, image token budget with the API's own downscaling per model tier, cache-friendly context building with chunked trimming, model presets (`quality`, `balanced`, `eco`), Messages API stream parser (usage, fallbacks, refusals, errors), sentence splitter for streaming speech (abbreviations, decimals, CJK, long unpunctuated text).
- **og-engine:** embeddable engine. Picks the sharpest of up to 8 photos, skips repeated scenes, fits each photo to a token budget, keeps per-session context, streams answers and reports usage, served model and cost. Hardened with decoder limits, timeouts, cut-off stream detection, refusal handling, random session ids, per-session serialization and a model allowlist.
- **og-cli:** `og ask`, `og serve` (HTTP API with SSE, bearer token checked before the body is read, localhost-only without a token, optional CORS, concurrency, per-minute and daily-budget limits, JSON errors, cancellation on client disconnect) and `og tokens` (cost estimator).
