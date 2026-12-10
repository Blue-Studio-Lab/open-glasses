# Open Glasses HTTP API

Start the server on your own machine. Your Anthropic key stays there.

```bash
export ANTHROPIC_API_KEY=sk-ant-...      # from console.anthropic.com (or --api-key-file path)
og serve                                 # http://127.0.0.1:8787, accepts only localhost requests

# reachable from other devices on your network: a token is required
export OG_TOKEN=$(openssl rand -hex 16)  # (or --token-file path)
og serve --addr 0.0.0.0:8787
```

| Option | Default | |
|---|---|---|
| `--preset` | `quality` | default model preset |
| `--allow-models` | `claude-opus-5-5,claude-sonnet-5-5,claude-haiku-5-5` | models clients may request, or `any` |
| `--max-concurrent` | `8` | answers at the same time; more get HTTP 429 |
| `--per-minute` | `60` | requests accepted per minute across all clients (`0` = no limit) |
| `--daily-budget-usd` | none | stop answering for the day once estimated spend reaches this |
| `--cors-origin` | none | browser origin allowed to call the API (repeatable). `*` requires a token. |
| `--max-side` / `--max-image-tokens` | `768` / `500` | photo size budget |

> **Transport:** `og serve` speaks plain HTTP. On your own machine that's fine. Across a network, put it behind a TLS reverse proxy (for example Caddy) or a private tunnel, because the token and photos otherwise travel unencrypted. iOS apps calling a LAN address over HTTP need `NSAppTransportSecurity › NSAllowsLocalNetworking = YES` in Info.plist.

## `POST /v1/ask`

| Field | Type | |
|---|---|---|
| `question` | string | required, up to 4,000 characters |
| `images` | string[] | base64 photos (JPEG, PNG or WebP), raw or `data:` URLs. Send up to 8 and the sharpest is used. Max 8192 px per side. |
| `session` | string | continue a conversation: use the `session` value from the previous report (8 to 64 characters of `A-Z a-z 0-9 - _`). Treat it as a secret. |
| `preset` | string | `quality` (default), `balanced` or `eco` |
| `model` | string | force a model id from the allowlist, e.g. `claude-haiku-5-5` |
| `stream` | bool | `true` streams Server-Sent Events |

Send header `Authorization: Bearer <token>` when the server has a token. The body limit is 16 MB.

### Response (`stream: false`)

```json
{
  "session": "og_4f9c2a1e7b3d5a6c8e0f1a2b3c4d5e6f",
  "model": "claude-opus-5-5",
  "requested_model": "claude-opus-5-5",
  "fallback_used": false,
  "answer": "It is a 10 mm hex bolt with a split washer.",
  "stop_reason": "end_turn",
  "refused": false,
  "refusal_category": null,
  "input_tokens": 612,
  "cache_read_input_tokens": 0,
  "cache_creation_input_tokens": 0,
  "output_tokens": 18,
  "image": {
    "candidates": 3,
    "original": [720, 1280],
    "sent": [432, 768],
    "tokens_sent": 442,
    "tokens_full_size": 1228,
    "skipped_same_scene": false,
    "sharpness": 913.4
  },
  "first_token_ms": 820,
  "total_ms": 1310,
  "estimated_cost_usd": 0.0028
}
```

The values above are only an example. Every real response reports what was sent and billed, so you can measure your own savings.

- `model` is the model that actually answered. With server-side fallback it can differ from `requested_model`, and `fallback_used` is `true`.
- When `refused` is `true` the model declined. `answer` is then empty, and `refusal_category` (e.g. `"cyber"`) explains why. Discard any text you already showed or spoke for that answer.
- Prompt caching starts once the system prompt plus history passes 512 tokens, usually after a few questions. `cache_read_input_tokens` shows when it kicks in.

### Streaming (`stream: true`)

| Event | Data |
|---|---|
| `text` | raw text delta |
| `sentence` | a complete sentence, ready for text-to-speech |
| `refused` | the model declined (data = category). Discard what you received for this answer. |
| `report` | the JSON report above. This is always the last event when the answer completed. |
| `error` | error message. This is the last event when the answer failed. |

If the client disconnects mid-answer, the server stops the request to Claude.

### Errors

Every error body is JSON: `{"error": "..."}`.

| HTTP | When |
|---|---|
| 400 | invalid input or malformed JSON (message explains) |
| 401 / 403 | wrong token, or a request not addressed to localhost while the server has no token |
| 413 | body larger than 16 MB |
| 429 | server busy, per-minute limit, daily budget reached, or upstream rate limit |
| 502 / 503 | upstream unavailable or overloaded (details are in the server log, not in the response) |

## `DELETE /v1/sessions/{id}`
Forget a conversation (it waits for an answer in progress on it to finish first).

## `GET /health`
`{"ok": true, "version": "0.1.0"}`

---

## Examples

### curl
```bash
IMG=$(base64 -i photo.jpg | tr -d '\n')
curl -s localhost:8787/v1/ask -H 'content-type: application/json' \
  -d "{\"question\":\"What is this part?\",\"images\":[\"$IMG\"]}"
```

### Python
```python
import base64, requests

API = "http://127.0.0.1:8787/v1/ask"
img = base64.b64encode(open("photo.jpg", "rb").read()).decode()
report = requests.post(API, json={"question": "What is this part?", "images": [img],
                                  "preset": "balanced"}).json()
print(report["answer"], report["estimated_cost_usd"])

# follow-up in the same conversation; the same scene is not resent
report = requests.post(API, json={"question": "How do I remove it?", "session": report["session"]}).json()
```

### JavaScript (Node 18+, or a browser page allowed with `--cors-origin`)
```js
const res = await fetch("http://127.0.0.1:8787/v1/ask", {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: JSON.stringify({ question: "Read the label", images: [base64Jpeg], stream: true }),
});
const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
let buf = "";
for (;;) {
  const { value, done } = await reader.read();
  if (done) break;
  buf += value;
  let i;
  while ((i = buf.indexOf("\n\n")) >= 0) {          // one SSE event per blank-line block
    const block = buf.slice(0, i); buf = buf.slice(i + 2);
    const event = /^event: (.*)$/m.exec(block)?.[1];
    const data = [...block.matchAll(/^data: ?(.*)$/gm)].map(m => m[1]).join("\n");
    if (event === "sentence") speechSynthesis.speak(new SpeechSynthesisUtterance(data));
    if (event === "refused") speechSynthesis.cancel();
    if (event === "report") console.log(JSON.parse(data));
  }
}
```

### Swift (iOS)
```swift
struct Ask: Encodable { let question: String; let images: [String]; var session: String? }
var req = URLRequest(url: URL(string: "http://192.168.1.20:8787/v1/ask")!)   // see the transport note above
req.httpMethod = "POST"
req.setValue("application/json", forHTTPHeaderField: "Content-Type")
req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
req.httpBody = try JSONEncoder().encode(Ask(question: "What am I looking at?",
                                            images: [jpegData.base64EncodedString()]))
let (data, _) = try await URLSession.shared.data(for: req)
```

### Rust (embed the engine, no server)
```rust
use og_engine::{AskRequest, Chunk, Engine, Settings};

let engine = Engine::new(std::env::var("ANTHROPIC_API_KEY")?, Settings::default());
let report = engine
    .ask(
        AskRequest { question: "What is this?".into(), images: vec![std::fs::read("photo.jpg")?], ..Default::default() },
        |chunk| if let Chunk::Sentence(s) = chunk { println!("{s}") },
    )
    .await?;
println!("{:?}", report.estimated_cost_usd);
```
