# Multi-provider AI — supported providers and how to add one

> The relay doesn't just talk to a single AI. It recognizes the request, forwards it to the right provider, and reads usage from the response — **tokens and model, never content**. This document covers: which providers are supported, how each is routed and parsed, the two internal contracts that make it all work, and a step-by-step guide for wiring up a new one.
>
> Overall design: [ARCHITECTURE.md](ARCHITECTURE.md). The code lives under `src/providers/*` (routing) and `src/usage/*` (token parsing) — these are the paths referenced throughout this document.

---

## 1. Supported providers

Three providers are implemented and tested today:

| Provider | `id` | APIs covered | Upstream base | Configurable base? |
|---|---|---|---|---|
| Anthropic (Claude) | `anthropic` | Messages | `https://api.anthropic.com` | **Yes** (`AERYTH_UPSTREAM`) |
| OpenAI | `openai` | Chat Completions **and** Responses | `https://api.openai.com` | No (hardcoded) |
| Google Gemini | `gemini` | Generative Language (`generateContent`) | `https://generativelanguage.googleapis.com` | No (hardcoded) |

Each provider is a file in `src/providers/` (the **routing**: which request belongs to it, which upstream to send it to) paired with a file in `src/usage/` (the **parser**: how to read tokens out of its response). The two are wired together by the catalog (`src/providers/catalog.rs`), which lists them at startup.

One rule applies to all three: **a request nobody recognizes is rejected**, never forwarded blindly. This is a safety measure — we don't forward an API key to an upstream we haven't identified. The catalog is what decides (see §4).

---

## 2. How each provider is routed and parsed

For each one: **how the relay recognizes the request** (routing, by path or by host) and **where it reads usage from** (token fields, cache, streaming).

Routing looks at two things: the host (the `Host` header) and the request path (including its query string). In practice, since tools are pointed at the relay locally, it's usually **the path** that decides.

### Anthropic (`anthropic`)

**Routing** — `src/providers/anthropic.rs`. A request is for Anthropic if:

- the host contains `anthropic`, **or**
- the path starts with `/v1/messages`.

This is the only provider whose upstream base is **configurable**: it defaults to `https://api.anthropic.com`, but can be overridden via `AERYTH_UPSTREAM` (handy in dev and for tests, where you point it at a fake server). Anthropic is also the relay's "default" upstream in terms of config — see [ARCHITECTURE.md](ARCHITECTURE.md).

**Usage parsing** — `src/usage/anthropic.rs`. The parser detects the format on its own from the first meaningful byte: a `{` → a single JSON object (non-streaming); anything else → an SSE stream. A leading UTF-8 BOM, if present, is stripped so it doesn't throw off this detection.

- **Streaming (SSE).** Input tokens and the model arrive in the `message_start` event, under `message.usage` and `message.model`. The counters are then refined across `message_delta` events: output (`output_tokens`) is **cumulative** there (so we keep the latest value seen, we don't add them up), and the cache fields (`cache_creation_input_tokens`, `cache_read_input_tokens`) can be updated the same way. The `data: [DONE]` marker is ignored.
- **Non-streaming (JSON).** The whole body is a single object; `usage` and `model` are read at the end.

Fields read, in both cases:

| Concept | Anthropic field | Maps to |
|---|---|---|
| Input | `input_tokens` | `tokens_in` |
| Output | `output_tokens` | `tokens_out` |
| Cache write | `cache_creation_input_tokens` | `cache_creation` |
| Cache read | `cache_read_input_tokens` | `cache_read` |
| Model | `model` | `model` |

Anthropic is the only provider that reports `cache_creation` (writing to a prompt cache). Claude Code makes heavy use of caching, which is why surfacing both counters matters: they factor into the cost (computed server-side).

### OpenAI (`openai`)

**Routing** — `src/providers/openai.rs`. A request is for OpenAI if:

- the host contains `openai`, **or**
- the path starts with `/v1/chat/completions` (Chat Completions API), **or**
- the path starts with `/v1/responses` (Responses API).

Upstream base is **hardcoded**: `https://api.openai.com`. Authentication stays the client's own (the `Authorization: Bearer …` header) — the relay only forwards it.

**Usage parsing** — `src/usage/openai.rs`. **One parser serves both APIs** (Chat Completions and Responses): depending on the route called, the response speaks one dialect or the other, and the parser tolerates both sets of field names. As with Anthropic, it detects JSON vs. SSE from the first byte and strips the BOM.

Both APIs express the same concepts under different names:

| Concept | Chat Completions | Responses | Maps to |
|---|---|---|---|
| Input | `prompt_tokens` | `input_tokens` | `tokens_in` |
| Output | `completion_tokens` | `output_tokens` | `tokens_out` |
| Cache read | `prompt_tokens_details.cached_tokens` | `input_tokens_details.cached_tokens` | `cache_read` |
| Model | `model` | `model` | `model` |

Streaming differs between the two APIs — this is the part worth knowing:

- **Chat Completions, streaming.** Content chunks carry `usage: null`. The `usage` block only arrives on an **extra final chunk** (with an empty `choices`), and **only if the client requested it** via `stream_options.include_usage = true`. Without that option, the response has no usage to read → no measurement (this is expected, not a failure).
- **Responses, streaming.** Usage is carried on the `response` object and is only populated on the **terminal** event (`response.completed`, or its `response.failed` / `response.incomplete` variants), under `response.usage`. Intermediate deltas have no usable `usage` block and are ignored — we never sum them.
- **Non-streaming (JSON).** A single object; `usage` is read at the end (Chat or Responses, either way).

Worth noting: `cached_tokens` is **already counted** within the input (`prompt_tokens` / `input_tokens`) — we surface it for information, not to add it on top. And OpenAI has no equivalent of Anthropic's "cache write" concept: `cache_creation` is therefore always empty for this provider.

### Google Gemini (`gemini`)

**Routing** — `src/providers/google.rs`. A request is for Gemini if:

- the path contains `:generateContent` (non-streaming), **or**
- the path contains `:streamGenerateContent` (streaming), **or**
- the path starts with `/v1beta/`, **or**
- the host contains `generativelanguage`.

Upstream base is **hardcoded**: `https://generativelanguage.googleapis.com`. A Gemini quirk: the API key is most often passed **as a query parameter** (`?key=…`), not in a header. The relay forwards the path **and query string as-is**, so this works with no special handling.

**Usage parsing** — `src/usage/google.rs`. Gemini has **three possible** response formats, all handled (detected from the first byte):

- **SSE stream** (calls with `alt=sse`): lines of `data: {chunk}`. Gemini only emits `data:` lines (no `event:`).
- **Non-streaming**: a single JSON object at the root.
- **JSON array stream** (streaming **without** `alt=sse`): the entire body is an array `[ {chunk}, {chunk}, … ]`, parsed once the response is complete.

In every case, the `usageMetadata` block sits **at the root** of the chunk and carries **cumulative totals**; in streaming mode it only appears on the last chunk. So we keep the **last value seen**, never sum across chunks.

| Concept | Gemini field | Maps to |
|---|---|---|
| Input | `promptTokenCount` | `tokens_in` |
| Visible output | `candidatesTokenCount` | (part of `tokens_out`) |
| Reasoning | `thoughtsTokenCount` | (part of `tokens_out`) |
| Cache read | `cachedContentTokenCount` | `cache_read` |
| Model | `modelVersion` | `model` |

Two subtleties specific to Gemini:

- **Output sums two counters.** `tokens_out = candidatesTokenCount + thoughtsTokenCount`: reasoning tokens (often absent) are billed as output, so they're counted together. The sum is only computed if at least one of the two is present (so an "unknown" doesn't get turned into a zero), and it saturates instead of overflowing if an upstream ever returned huge counters.
- **The cache is a subset of the input.** `cachedContentTokenCount` is already included within `promptTokenCount`: it's reported as-is into `cache_read`, without subtracting it from `tokens_in`. Like OpenAI, Gemini has no "cache write" concept → `cache_creation` stays empty.

---

## 3. The two internal contracts: `Provider` and `UsageParser`

All of the extensibility rests on **two traits** (two interfaces). A provider is one implementation of each.

### The `Provider` trait — routing

Defined in `src/providers/mod.rs`. Its job: recognize a provider's requests, report its upstream, and build its usage parser.

```rust
pub trait Provider: Send + Sync {
    /// Short identifier ("anthropic", "openai", ...).
    fn id(&self) -> &'static str;

    /// Is this request for this provider? (routing by host/path)
    fn matches(&self, host: &str, path: &str) -> bool;

    /// Upstream API base (e.g. "https://api.anthropic.com").
    fn upstream_base(&self) -> &str;

    /// Builds a fresh usage parser for a response.
    fn new_parser(&self) -> Box<dyn UsageParser>;

    /// Full upstream URL = base + path. (provided by default, common to all)
    fn upstream_url(&self, path: &str) -> String {
        format!("{}{}", self.upstream_base().trim_end_matches('/'), path)
    }
}
```

`upstream_url` is **provided by default** (it stitches together the base — without a stray trailing `/` — and the path): a new provider doesn't need to write it.

### The `UsageParser` trait — token parsing

Defined in `src/usage/mod.rs`. Its job: consume the response in chunks as they arrive, and produce the measurement once it's ready. This is **pure domain logic**: no networking, no knowledge of the client or server. Just "bytes in → a `Usage` out."

```rust
pub trait UsageParser: Send {
    fn feed(&mut self, chunk: &[u8]);   // called for each chunk of the response
    fn usage(&self) -> Option<Usage>;   // the measurement, once it's ready
}
```

The measurement produced is the same struct for every provider (`src/usage/mod.rs`):

```rust
pub struct Usage {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    pub cache_creation: Option<u64>,   // often None (only Anthropic populates it)
    pub cache_read: Option<u64>,
}
```

It's the server, not the relay, that computes cost and CO₂ from these counters. The relay's only job is to **measure**: tokens and model, nothing else.

### How the two come together at runtime

The handler (`src/server/handler.rs`) orchestrates, but contains no provider-specific rules of its own:

1. `catalog.route(host, path)` → the right `Provider` (or a rejection if none matches).
2. `provider.upstream_url(path)` → the upstream URL; `provider.new_parser()` → a fresh parser.
3. The request goes out to the upstream (`forward::send`), and the response streams back.
4. The `tee` (`relay_stream`) forwards each chunk to the client **and** hands a copy to the parser (`feed`).
5. At the end of the stream, `parser.usage()` yields the measurement; the handler logs it and, if ingestion is configured, turns it into an event sent to the server.

Adding a provider touches **neither** the handler, **nor** the `tee`, **nor** ingestion. That's the whole point of the two traits.

---

## 4. The catalog: where providers are listed

The catalog (`src/providers/catalog.rs`) is the **list** of known providers, built once at startup from the config:

```rust
let providers: Vec<Box<dyn Provider>> = vec![
    Box::new(Anthropic::new(config.upstream.clone())), // configurable upstream
    Box::new(OpenAi::new()),                           // fixed upstream
    Box::new(Gemini::new()),                           // fixed upstream
];
```

To route a request, it queries each provider in order and keeps the **first** one whose `matches` returns true:

```rust
pub fn route(&self, host: &str, path: &str) -> Option<&dyn Provider> {
    self.providers
        .iter()
        .find(|p| p.matches(host, path))
        .map(std::convert::AsRef::as_ref)
}
```

If none recognizes the request, `route` returns `None` and the handler responds with an error (a 404) — **no blind forwarding**. The list order only matters if two `matches` implementations were to overlap; today they're disjoint (distinct paths and hosts), so order has no effect.

This is the file you edit to wire up a new provider: **one line** in the `vec!`.

---

## 5. Adding a provider (step by step)

Three steps, three places. Nothing else to touch.

1. **The parser**: `src/usage/<x>.rs` — implements `UsageParser` (reads tokens out of the response).
2. **The provider**: `src/providers/<x>.rs` — implements `Provider` (routing + builds the parser).
3. **The catalog**: **one line** in `Catalog::from_config` (`src/providers/catalog.rs`).

And declare the two new modules: add `pub mod <x>;` in both `src/usage/mod.rs` and `src/providers/mod.rs`.

### Step 1 — the usage parser

Create `src/usage/<x>.rs`. The skeleton below follows the structure of the existing parsers (JSON vs. SSE detection from the first byte, reassembly of SSE lines split across chunks, a memory guard rail). Adapt the field names to your provider's format.

```rust
//! Reader for the <X> format. Reads tokens out of the response (SSE and non-stream),
//! without ever blocking the client.

use super::{Usage, UsageParser};
use serde_json::Value;

/// Memory guard rail: the usage block is tiny, so we bound the buffer.
const MAX_BUFFER: usize = 16 * 1024 * 1024;
/// UTF-8 BOM to ignore at the start (otherwise a JSON body could be mistaken for SSE).
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Default, PartialEq)]
enum Mode { #[default] Unknown, Sse, Raw }

#[derive(Default)]
pub struct XParser {
    buffer: Vec<u8>,
    mode: Mode,
    model: Option<String>,
    tokens_in: Option<u64>,
    tokens_out: Option<u64>,
    // ... add cache counters here if the provider has any.
}

impl XParser {
    /// `{` = non-stream JSON, otherwise = SSE.
    fn detect_mode(&mut self) {
        if self.mode != Mode::Unknown { return; }
        let bytes = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        for &b in bytes {
            match b {
                b' ' | b'\r' | b'\n' | b'\t' => {}
                b'{' => { self.mode = Mode::Raw; return; }
                _ => { self.mode = Mode::Sse; return; }
            }
        }
    }

    /// SSE: process complete lines, keep the partial remainder.
    fn process_sse_lines(&mut self) {
        while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            let text = std::str::from_utf8(&line).unwrap_or("").trim();
            if let Some(rest) = text.strip_prefix("data:") {
                let rest = rest.trim();
                if rest.is_empty() || rest == "[DONE]" { continue; }
                if let Ok(json) = serde_json::from_str::<Value>(rest) {
                    self.apply_event(&json);
                }
            }
        }
    }

    /// Reads model + tokens from an object (SSE chunk or non-stream JSON).
    /// TO ADAPT: the field names of YOUR provider.
    fn apply_event(&mut self, json: &Value) {
        if let Some(m) = json.get("model").and_then(Value::as_str) {
            self.model = Some(m.to_string());
        }
        if let Some(u) = json.get("usage") {
            if let Some(v) = u.get("input_tokens").and_then(Value::as_u64) {
                self.tokens_in = Some(v);
            }
            if let Some(v) = u.get("output_tokens").and_then(Value::as_u64) {
                self.tokens_out = Some(v);
            }
        }
    }

    /// Non-stream: a single JSON object across the whole buffer.
    fn parse_raw(&self) -> Option<Usage> {
        let bytes = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        let json: Value = serde_json::from_slice(bytes).ok()?;
        let u = json.get("usage")?;
        Some(Usage {
            provider: Some("<x>".to_string()),
            model: json.get("model").and_then(Value::as_str).map(str::to_string),
            tokens_in: u.get("input_tokens").and_then(Value::as_u64),
            tokens_out: u.get("output_tokens").and_then(Value::as_u64),
            cache_creation: None,
            cache_read: None,
        })
    }
}

impl UsageParser for XParser {
    fn feed(&mut self, chunk: &[u8]) {
        if self.buffer.len() >= MAX_BUFFER { return; }
        self.buffer.extend_from_slice(chunk);
        self.detect_mode();
        if self.mode == Mode::Sse { self.process_sse_lines(); }
        // In Raw mode, we parse at the end, in usage().
    }

    fn usage(&self) -> Option<Usage> {
        if self.mode == Mode::Raw { return self.parse_raw(); }
        if self.tokens_in.is_none() && self.tokens_out.is_none() { return None; }
        Some(Usage {
            provider: Some("<x>".to_string()),
            model: self.model.clone(),
            tokens_in: self.tokens_in,
            tokens_out: self.tokens_out,
            cache_creation: None,
            cache_read: None,
        })
    }
}
```

A few rules drawn from the existing parsers, worth keeping in mind:

- **Cumulative vs. additive.** If the provider sends running totals as the stream progresses (Anthropic's and Gemini's case), keep the **latest** value, don't sum. If usage only arrives on a terminal event (the Responses case), read only that one.
- **No usage = no measurement.** If the response contains no token block at all (e.g. OpenAI streaming without `include_usage`), `usage()` should return `None`. This is a normal case, not an error.
- **The cache isn't subtracted from the input.** When a provider exposes tokens "served from cache," they're generally already counted within the input. We report them into `cache_read` for information only.

### Step 2 — the provider (routing)

Create `src/providers/<x>.rs`. For a fixed upstream (the most common case), copy the OpenAI/Gemini pattern:

```rust
//! Provider <X>. Recognizes its requests and builds its usage parser.

use super::Provider;
use crate::usage::x::XParser;
use crate::usage::UsageParser;

/// Base of the <X> API (hardcoded).
const UPSTREAM_BASE: &str = "https://api.exemple.com";

#[derive(Default)]
pub struct X;

impl X {
    #[must_use]
    pub fn new() -> Self { Self }
}

impl Provider for X {
    fn id(&self) -> &'static str { "<x>" }

    fn matches(&self, host: &str, path: &str) -> bool {
        host.contains("exemple") || path.starts_with("/v1/votre-endpoint")
    }

    fn upstream_base(&self) -> &str { UPSTREAM_BASE }

    fn new_parser(&self) -> Box<dyn UsageParser> {
        Box::new(XParser::default())
    }
}
```

If the upstream needs to be **configurable** (like Anthropic), give the provider a `base: String` field populated from the config (via `X::new(base)`), and return it from `upstream_base`.

Tip for `matches`: keep its criteria **disjoint** from the other providers' (non-overlapping paths or hosts), so you don't end up depending on catalog ordering.

### Step 3 — the catalog (one line)

In `src/providers/catalog.rs`, add the provider to the `from_config` list:

```rust
let providers: Vec<Box<dyn Provider>> = vec![
    Box::new(Anthropic::new(config.upstream.clone())),
    Box::new(OpenAi::new()),
    Box::new(Gemini::new()),
    Box::new(X::new()),   // <-- the only line to add
];
```

Plus the matching import at the top of the file (`use super::x::X;`).

That's it. The handler, the `tee`, ingestion: **all unchanged**.

### Testing your provider

The existing parsers are tested **in isolation**, with no network, against captured real responses (see the `mod tests` in each `src/usage/*.rs`). Reuse the same cases for your provider:

- a complete SSE response;
- the **same** SSE response split in two mid-stream (to check line reassembly);
- a non-streaming (JSON) response;
- a response **without** usage data (should return `None`);
- the cache case, if your provider has one.

On the routing side, add a test in `src/providers/<x>.rs` (confirming your `matches` correctly recognizes your paths/hosts) and, if needed, an assertion in the catalog test (`route` returns the right `id`).

---

## 6. Known limitations

- **No override for the OpenAI and Gemini bases.** Their upstream is hardcoded (the `UPSTREAM_BASE` constant). Only Anthropic accepts `AERYTH_UPSTREAM`. The practical consequence: you **can't** redirect OpenAI or Gemini to a fake server for an end-to-end test (the way we do for Anthropic in `tests/passthrough.rs`). Their parsers and routing are still tested in isolation, but the full "request → relay → fake upstream → measurement" path is currently only covered for Anthropic.
- **OpenAI streaming needs a client-side option.** In Chat Completions, without `stream_options.include_usage = true` in the tool's request, the response carries no usage data at all: the relay then has nothing to measure. This isn't a shortcoming of the relay — it's how the OpenAI API behaves.
- **Upstream compression is decompressed for parsing.** The relay strips the client's `accept-encoding` (`src/forward.rs`); reqwest then negotiates compression on its own (the client is built with `gzip`/`brotli`/`deflate` in `src/lib.rs`) and **decompresses** the response, so the parser always reads plain text. reqwest also strips `content-encoding`/`content-length`, so the client receives a decompressed, consistent response. This is an implementation detail, not a setting — there's nothing to configure per provider.
