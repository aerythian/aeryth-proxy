# Relay Architecture (aeryth-proxy)

> How it works **on the inside**, for contributors. This is the design document for the open-source relay: the module boundaries, what each piece is responsible for, the lifecycle of a request, and the invariants to respect when touching the code.
>
> User-facing docs: [README](../README.md). Settings: [CONFIGURATION.md](CONFIGURATION.md). Security model: [SECURITY.md](SECURITY.md).

The relay is a **local** Rust proxy. It sits between a developer's AI tools (Claude Code, Codex, and more broadly any OpenAI, Anthropic, or Gemini client) and the real APIs. It forwards the request unchanged, and reads **token usage** off the response as it goes by — metadata only (model, input/output tokens, cache), **never prompt content**. That measurement is shipped to a cloud dashboard.

Two ideas hold up everything else:

1. **One module, one responsibility.** Every file has exactly one reason to change.
2. **Never block traffic.** Measuring usage must never slow down or break what the client receives. If the measurement fails, it's dropped silently — the client never notices.

---

## 1. Design principles

1. **Single Responsibility per module (SRP).** The server changes if the listening protocol changes; a usage reader changes if a provider's format changes; ingestion changes if the server contract changes. Never all three for the same reason.

2. **Open for extension, closed for modification.** Adding an AI provider means writing two small files (`providers/<x>.rs` and `usage/<x>.rs`) plus one line in the catalog. Nothing else is touched. This is the project's main extension seam.

3. **The core knows nothing about the network.** The rules — which provider, how to read tokens, the shape of a measurement — depend on neither reqwest nor config. They're pure values and functions, easy to test without spinning anything up.

4. **Hot path and cold path are separate.** The response streamed back to the client (hot, latency-sensitive) must never wait on reading tokens or sending to the cloud (cold). The client is served first; everything else happens alongside.

5. **"Never block" is an invariant, not an option.** Any error in measurement or delivery is swallowed and logged, never propagated to the client. See §6.

6. **Everything is wired up in one place.** `AppState::from_config` (in `lib.rs`) builds the components once and hands them to the rest of the code. No module quietly constructs its own dependencies — that's what keeps the whole thing testable against fake servers.

---

## 2. Module tree

The project follows the standard Rust **library + binary** layout: all the logic lives in the lib (`src/lib.rs` and its modules), and the binary (`src/main.rs`) does nothing but route the command. This split makes the logic testable end-to-end (the tests under `tests/` spin up a real router without opening a socket).

```
src/
  lib.rs             The assembly point: AppState, the HTTP client, build_router/run (re-exported).
  main.rs            Thin binary: reads the CLI and routes to run / supervise / setup / install / uninstall / status / service.
  cli.rs             Command-line definition (clap).
  config.rs          Settings: defaults < ~/.aeryth/config.toml file < environment variables. TLS guardrails.
  error.rs           The error type (thiserror) and its conversion into an HTTP response (fail-open).
  telemetry.rs       Logging (tracing + RUST_LOG), with no secrets whatsoever.
  event.rs           UsageEvent: the exact shape sent to the server (the contract, in camelCase).
  forward.rs         Upstream call (reqwest): sends the request, returns the response as a stream.
  tee.rs             Duplicates the response stream: each chunk → the client + the usage reader.
  ingest.rs          Delivery to the server: bounded queue + background worker (producer-consumer), fail-open.
  setup.rs           `aeryth setup <key>`: the entire OSS install in one command.
  migrate.rs         Takes over an install left by the relay's former name (`aery`). No-op otherwise.
  supervisor.rs      The watchdog: restarts the relay if it crashes or freezes. Pure std, zero dependencies.

  server/
    mod.rs           build_router() + run() (listens on the port + clean shutdown on Ctrl+C).
    handler.rs       Orchestrates ONE request: route → forward → tee → measure. No business logic.

  providers/         Routing + providers (Strategy + Registry).
    mod.rs           The Provider trait (+ upstream_url, provided by default).
    catalog.rs       Catalog: built from config; route(host, path) → the right Provider.
    anthropic.rs     Anthropic / Claude provider (configurable upstream base + reader factory).
    openai.rs        OpenAI provider (Chat Completions + Responses, fixed upstream base).
    google.rs        Google Gemini provider (generateContent + streaming, fixed upstream base).

  usage/             Token reading (one reader per format).
    mod.rs           The Usage struct (the raw measurement) + the UsageParser trait.
    framing.rs       Body framing shared by every reader (shape detection, SSE line splitting).
    anthropic.rs     Anthropic reader (SSE + non-streaming JSON).
    openai.rs        OpenAI reader (Chat + Responses, SSE + JSON).
    google.rs        Gemini reader (SSE alt=sse + JSON array + non-streaming JSON).

  install/           `aeryth install`: wiring tools up to the relay (Strategy per tool).
    mod.rs           The Tool trait + the registry (all_tools) + the commands (status/install/uninstall).
    claude_code.rs   Claude Code adapter (env.ANTHROPIC_BASE_URL in ~/.claude/settings.json).
    codex.rs         Codex adapter (`aeryth` provider in ~/.codex/config.toml, via toml_edit).
    state.rs         Reversibility: records the prior state (~/.aeryth/state.json, Recorded enum).

  service/           `aeryth service`: auto-start on session login (Strategy per OS).
    mod.rs           The ServiceManager trait + the commands.
    windows.rs       HKCU…\Run key → wscript + a hidden .vbs → launches `aeryth supervise`, no window, no admin rights.
    macos.rs         LaunchAgent (RunAtLoad + KeepAlive).
    linux.rs         systemd user service (Restart=always).

tests/
  passthrough.rs     Integration: request → relay → fake upstream → measurement delivered to the fake server (including a gzip case).
  install.rs         Integration: Claude Code install (preserves existing config + reversible uninstall).

.github/workflows/ci.yml   CI: fmt + clippy (pedantic) + tests (Linux/macOS/Windows) + RustSec audit.
```

> **What exists vs. what's planned.** Everything above exists in code today. The module boundaries are deliberately laid out to accommodate "enterprise" features that **haven't been written yet**: a server-driven *kill switch* (cutting off traffic remotely) and enterprise-side identity attribution (tying a measurement to a directory user). Neither exists in OSS — attribution rides on the local account key, and the relay never blocks traffic. The seams (a new module, no changes to the handler) are there so these can be added later without breaking anything.

---

## 3. Every piece, one responsibility

For each module: **what it does**, **what it doesn't do** (the SRP guardrail), **what it depends on**.

### `config`
- **Does:** reads settings with a clear priority — defaults, overridden by the `~/.aeryth/config.toml` file, overridden by environment variables (`PROXY_PORT`, `AERYTH_UPSTREAM`, `AERYTH_INGEST_URL`, `AERYTH_INGEST_KEY`). Produces a `Config` (port, default upstream, ingestion URL and key). Also holds the TLS guardrails (`is_tls_safe`) and the config-writing logic used by `aeryth setup` (`write_ingest`).
- **Does not:** contain any network logic; make any routing decisions.
- **Depends on:** parsing libraries (`toml_edit`, `dirs`).

### `server`
- **Does:** owns the socket (`127.0.0.1:<port>`), accepts requests, and calls `handler::handle` for each one. Router construction (`build_router`) is kept separate from listening (`run`) so it can be tested off-network. Shuts down cleanly on Ctrl+C (in-flight requests finish).
- **Does not:** know what a provider or a token is. Just "listen and delegate." The router uses a `fallback`: **every** request, whatever the path, goes through the handler.
- **Depends on:** `handler`.

### `handler` (the orchestrator)
- **Does:** drives a request through its lifecycle by calling the other pieces in order (§4). Reads the measurement context (`host`, `user-agent` headers) before consuming the request, captures latency at the right point, and prepares the small end-of-stream *callback* (log + send to ingest).
- **Does not:** contain **any business logic of its own** — no parsing, no routing, no computing. It coordinates. This is the litmus test for SRP: if logic starts creeping in here, it's missing somewhere else.
- **Depends on:** `catalog`, `forward`, `tee`, `usage`, `event`, `ingest` (all received via `AppState`).

### `providers` (catalog + traits)
- **Does:** given a request's host/path, decides **which provider** handles it (and its upstream URL), or nothing if none recognizes it. Each provider also knows how to build **its own** usage reader.
- **Does not:** read tokens itself (it supplies the reader); perform any network I/O.
- **Depends on:** `usage` (the traits) and `config` (to build the catalog).
- **Security note:** an unrecognized request is **never** blindly forwarded to a default upstream. The catalog returns "no provider" and the handler responds with an error (see `error`). This means there's no risk of relaying an API key to a host we haven't identified.

### `forward`
- **Does:** sends the request to the real AI provider and returns the **streamed response** (status, headers, streamed body). Copies the client's headers, dropping the ones that get recomputed (`host`, `content-length`, `transfer-encoding`) plus `accept-encoding` (see decompression, §7).
- **Does not:** read usage; choose the provider (it's handed the already-resolved URL).
- **Depends on:** `reqwest`, the error type.
- **Guardrail:** the request body read into memory is capped (8 MB) so a local client can't force unbounded allocation.

### `tee` (the delicate part, kept isolated)
- **Does:** for every chunk of the upstream stream, **forwards it to the client immediately** AND **hands a copy to the usage reader**. The measurement is delivered to the callback **at most once**: at the stream's normal end, or — to avoid losing anything — on `Drop` if the client disconnects early. Along the way, it copies the upstream response headers to the client, stripping the "hop-by-hop" headers (`connection`, `content-length`, `transfer-encoding`, `keep-alive`, `upgrade`) that axum recomputes.
- **Does not:** know **what** the bytes mean (that's the reader's job). It just duplicates, full stop. This separation is exactly what keeps the hot path fast: feeding the reader is a passive read that can neither delay nor break the chunk sent back to the client.
- **Depends on:** `usage` (the reader trait).
- **Guardrail:** the response streamed back to the client is capped (128 MB) — a defense against a "decompression bomb" from a hostile upstream.

### `usage` (one reader per provider)
- **Does:** `feed(&[u8])` consumes chunks (reassembling them, spotting `data:` lines in SSE), `usage()` returns the measurement once it's ready. Each file understands **exactly one** format and normalizes it to the same `Usage` struct (provider, model, input/output tokens, cache). Pure domain logic.
- **Does not:** touch the network; know anything about the client or the server. Just "bytes in, `Usage` out."
- **Depends on:** `serde_json`, nothing else. **Testable against real captures** (every reader has its own tests, including the "stream split mid-chunk" case and the "no usage" case).
- **Detail:** the buffering half is shared, in `framing.rs`: it detects the shape from the first meaningful byte (`{` = one JSON object, `[` = an array of chunks, otherwise SSE), skips an optional UTF-8 BOM, splits `data:` lines back out of chunks that arrive cut in half, and caps its buffer (16 MB). A reader therefore only holds what is provider-specific — which fields mean what. Adding a provider means writing that half alone.

### `event` + `ingest`
- **`event` does:** defines `UsageEvent`, the exact shape sent to the server (camelCase fields via serde, matching the contract). A pure value, built from a `Usage` plus context (upstream host, source app, latency). In OSS, `toolStatus` is always `"unknown"` (no approved/shadow classification).
- **`ingest` does:** takes `UsageEvent`s and **delivers them to the server without blocking the caller**. The handler (producer) drops events into a bounded queue (capacity 1024); a background worker (consumer) drains the queue and POSTs. Full queue or dead worker → the measurement is dropped (fail-open). Short timeout (5s), **no retries** in v1.
- **Does not:** ever block the response path; compute cost (that's the server's job). If ingestion isn't configured (`AERYTH_INGEST_URL` unset), `Ingest` is `None` and the relay just logs the measurement.
- **Depends on:** `reqwest`, `config`, `event`.

### `telemetry`
- **Does:** sets up logging (`tracing`), with verbosity controlled by `RUST_LOG` (default `info`).
- **Does not:** **ever** log a request body or a sensitive header (`Authorization`, `x-api-key`). No secret can leak through the logs.

### `error`
- **Does:** a single error type (`RelayError`) and its conversion into an HTTP response. Unreachable upstream or unreadable body → `502 Bad Gateway`; unroutable request → `404 Not Found`.
- **Does not:** ever crash the server. An error becomes a clean response; the process keeps running.

### `supervisor` (reliability — outside the data path)
- **Does:** launches the relay (`aeryth run`) as a **child process** and **restarts** it if it stops (crash, panic, failed *bind*) or stops responding (TCP probe on the port). Between restarts, a bounded exponential *backoff* (1s → 30s), reset once the relay has run healthily for long enough. This is what makes the relay "unkillable" on Windows **without admin rights** (details in §5).
- **Does not:** touch traffic in any way; it knows nothing about requests. **Pure std, zero dependencies** — the dumber it is, the more reliable it is.
- **Depends on:** `config` (the port to probe). On Windows only, the `win32job` crate for the Job Object.

### `setup` (the one-command OSS onboarding flow)
- **Does:** `aeryth setup <key>` chains everything together for the user — decoding the dashboard key (an `aeryth_…` token that base64url-encodes the ingestion URL and secret), writing `~/.aeryth/config.toml`, wiring up detected tools, enabling auto-start, and launching the relay.
- **Does not:** do anything beyond orchestrating `config`, `install`, and `service`. The token is treated as **untrusted input**: it's preferably read from standard input (`echo <token> | aeryth setup`) or the `AERYTH_TOKEN` variable rather than as an argument (which lingers in shell history and is visible to other processes), and the ingestion URL it encodes is validated before being written.

### `install` and `service` (alongside the data path)
- **`install` does:** wire up / unwire the machine's AI tools to the relay, **reversibly**. Same structure as the providers (Strategy + Registry): one adapter per tool (`claude_code`, `codex`), each able to detect itself, report whether it's wired up, and (un)wire itself. Claude Code goes through `env.ANTHROPIC_BASE_URL` in `~/.claude/settings.json`; Codex through an `aeryth` provider (`model_providers.aeryth`) in `~/.codex/config.toml`. Reversibility is handled by `state.rs`, which records the prior state in `~/.aeryth/state.json` — `uninstall` restores the original config exactly.
- **`service` does:** register auto-start on session login, with one implementation per OS (Strategy): Run key (Windows), LaunchAgent (macOS), systemd user service (Linux). Always at the **user** level, never SYSTEM: the relay serves the user's local tools and reads THEIR config.

---

## 4. The lifecycle of a request

This is the core of the system. A request comes in, flows through the relay, and goes out to the real AI provider; the measurement is read along the way, without ever slowing down the response.

```mermaid
flowchart TB
  client["AI tool (Claude Code, Codex…)"] -->|request| server
  server["server\nholds the port"] --> handler

  subgraph hot["Hot path — latency-sensitive"]
    handler["handler\norchestrates"]
    catalog["catalog\nwhich provider?"]
    forward["forward\ncalls the real AI"]
    tee["tee\nduplicates each chunk"]
    handler -->|1. route host/path| catalog
    handler -->|2. send| forward
    handler -->|3. wrap the response| tee
  end

  forward -->|streamed response| tee
  tee -->|each chunk, right away| client

  subgraph cold["Cold path — best-effort, never blocks"]
    usage["usage\nreads the tokens"]
    event["event\nUsageEvent"]
    ingest["ingest\nqueue + worker"]
    cloud["Cloud dashboard"]
    tee -.->|copy of each chunk| usage
    usage -.->|measurement ready| event
    event -.->|drops without waiting| ingest
    ingest -.->|POST| cloud
  end
```

Step by step, from the handler's point of view:

1. **Route.** The catalog looks at the host and path and returns the `Provider` that recognizes the request. No match → reject with 404, never a blind forward.
2. **Forward.** `forward` sends the request to the provider's upstream URL and returns the response as a stream. **Latency** is captured here (request → first byte of response), not at the end of the stream — otherwise it would measure total generation time, which depends on output size.
3. **Prepare the ending.** The handler creates a small "when the measurement is ready" callback: it logs the usage and, if ingestion is configured, builds the `UsageEvent` and drops it into the queue.
4. **Return the response while reading along the way.** `tee` wraps the upstream response with the provider's reader. Every chunk goes to the client right away; a copy feeds the reader. At the end of the stream (or on `Drop` if the client disconnects), the callback fires exactly once.

The call sequence, who calls whom:

```mermaid
sequenceDiagram
  participant S as server
  participant H as handler
  participant C as catalog
  participant F as forward
  participant T as tee
  participant U as usage (reader)
  participant I as ingest
  S->>H: handle(req)
  H->>C: route(host, path) → Provider + upstream URL
  H->>F: send(req, URL) → streamed response
  Note over H: latency measured here (response received)
  H->>C: new_parser() → a fresh usage reader
  H->>T: relay_stream(response, reader, callback)
  Note over T,U: each chunk: client first, then feed(reader)
  T-->>S: stream returned to the client (hot path)
  U-->>H: usage ready → builds UsageEvent
  H-)I: send(event) (cold path, non-blocking)
```

Every actor does **exactly one job**. The handler only chains them together — it contains no parsing, no routing, no computation.

---

## 5. The supervisor and the watchdog

The relay needs to survive crashes and freezes without anyone having to think about it, and ideally **without requiring admin rights**. That's `supervisor`'s job.

`aeryth supervise` launches `aeryth run` as a child process and watches it in a loop. Two kinds of failure are covered:

| Failure | How it's detected | Reaction |
|---|---|---|
| **Stopped** (crash, panic, failed *bind*) | `try_wait` sees the process has exited | restart after *backoff* |
| **Frozen** (process is alive but no longer accepts connections) | TCP probe on the port: 3 consecutive failures | the child is killed (which triggers a clean restart) |

Between restarts, a bounded exponential *backoff* (1s, 2s, 4s… capped at 30s) prevents a runaway loop if the relay crashes right after launch. It resets to zero once the relay has stayed healthy long enough (≥ 45s): a one-off failure doesn't penalize subsequent restarts. A startup grace period (10s) gives the relay time to bind to the port before probing begins. If the port is already responding at startup, the supervisor doesn't launch a second instance (which would just fail to *bind* in a loop).

### The Windows Job Object (anti-orphan)

A watchdog that dies abruptly can leave behind an orphaned child squatting on the port — on the next launch, the new relay would be unable to bind. On Windows, `supervisor` attaches its children to a **Job Object** configured for "kill on close" (via the `win32job` crate, a safe wrapper — no `unsafe` in our own code). When the Job's last handle closes — meaning the supervisor has died, **even if force-killed** — the OS terminates all its children. No orphans. On Linux and macOS, this role is filled by the service manager (systemd / launchd), which kills the whole process tree.

### Auto-start, per OS

`aeryth service install` registers `aeryth supervise` to run at session login:

- **Windows** — a value (`AerythRelay`) in the `HKCU\…\Run` key (no elevation needed: it only writes to ITS OWN Registry hive). One subtlety: `aeryth` is a **console** binary, so launching it directly would pop up a terminal window every session. The Run key instead points at `wscript.exe` (a **console-less** host) which runs a small `~/.aeryth/launch-hidden.vbs` script that launches the relay (`aeryth supervise`) with window style 0 (hidden). No window, no flash, no admin rights.
- **macOS** — a LaunchAgent (`RunAtLoad` + `KeepAlive`: launchd restarts it on its own).
- **Linux** — a systemd user service (`Restart=always`).

What a user-level watchdog does **not** cover (and what a true SYSTEM service would): running before session login, and surviving if the supervisor itself is killed. That's a deliberate trade-off to stay admin-free.

---

## 6. Where the "never block" invariant lives

This is a **cross-cutting** property, enforced at specific points:

- **The client stream comes directly from the upstream stream** (via `tee`). The "usage reading" branch is isolated: feeding the reader is passive, and any error inside it is swallowed. It **cannot** corrupt or delay the chunk sent back to the client.
- **`ingest` is *fire-and-forget*.** The handler never `await`s the delivery result on the response path. Full queue → measurement dropped, never a wait.
- **If the upstream is unreachable**, the client gets the upstream's error (502), exactly as if it had called the AI provider directly. "Fail-open" here means: **we never introduce a new failure**, and we never mask one either.
- **`tee` delivers the measurement even on `Drop`**: if the client disconnects mid-stream, whatever was already read (e.g. input tokens seen early in the response) isn't lost.
- **`error.rs`**: at the handler's boundary, every internal error becomes a clean response; the server keeps running.

---

## 7. Transparent decompression

The upstream (or a CDN sitting in front of it) may return a response compressed with gzip, brotli, or deflate. If the usage reader received those raw bytes, it would see nothing but binary — the measurement would be silently lost.

The fix lives in two places:

1. In `forward`, the client's **`accept-encoding` is stripped** before forwarding. reqwest then handles negotiation itself (the `gzip`/`brotli`/`deflate` features are enabled on the client built in `lib.rs`).
2. reqwest **decompresses the response** transparently and strips the corresponding `content-encoding` / `content-length` headers.

The result: the reader always sees plaintext, and the client gets a coherent response. This is tested end-to-end (`tests/passthrough.rs`: a fake upstream returns gzipped SSE, the client receives it decompressed, and the measurement is read correctly).

---

## 8. The patterns, and why

Three patterns shape the code. None of them are there for show — each solves a specific need.

### Strategy + Registry — the providers

Every provider implements the same `Provider` trait (the *strategy*); the `Catalog` holds the list and picks the right one for each request (the *registry*).

```rust
/// Recognizes a provider, its upstream, and builds its usage reader.
pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;                 // "anthropic", "openai", "gemini"
    fn matches(&self, host: &str, path: &str) -> bool;
    fn upstream_base(&self) -> &str;              // "https://api.anthropic.com"
    fn new_parser(&self) -> Box<dyn UsageParser>; // Factory Method (below)
    // upstream_url(path) = base (without trailing /) + path: default-provided method, shared by all.
}
```

The handler only knows about the trait. Adding Gemini changed nothing on its end.

### Factory Method — the usage readers

A provider doesn't read tokens itself: it **builds** a fresh reader per response (`new_parser`). This is necessary because a reader carries state (it accumulates chunks); each request needs its own, not a shared one.

```rust
/// Reads token usage from the response stream (one per format).
pub trait UsageParser: Send {
    fn feed(&mut self, chunk: &[u8]);     // called for each chunk
    fn usage(&self) -> Option<Usage>;     // the measurement, once ready
}
```

### Producer-consumer — ingestion

The handler (producer) drops events into a **bounded queue**; a dedicated worker (consumer) delivers them to the server. Compared to spawning a task per event, this keeps memory and task count bounded under load, and a full queue simply **drops the measurement** (backpressure, fail-open) instead of growing without limit.

```rust
// Producer (in the handler, via AppState):
ingest.send(event);   // drops without blocking; full queue → dropped

// Consumer (background task, launched at startup):
while let Some(event) = rx.recv().await {
    deliver(&client, &url, &secret, &event).await;  // POST, short timeout, no retry
}
```

> To add a provider, then, the **only** files touched are: `usage/<x>.rs` (the reader), `providers/<x>.rs` (the *strategy*), and one line in the `Catalog`. The handler, the server, `tee`, `ingest`: unchanged. That's open/closed in practice.

---

## 9. Security, by default

The relay sees plaintext API keys pass through (it relays them upstream) and an ingestion secret. Several guardrails limit the damage a forged config or a hostile upstream could do:

- **TLS required for any secret.** `is_tls_safe` accepts only `https://`, or `http://` to localhost (`localhost`, `127.0.0.1`, `::1`, allowed in dev/tests). The upstream, the ingestion URL, and the relay URL (at install time) are all checked; an unsafe URL is rejected (upstream, relay) or ignored (ingestion) rather than used. A key is never sent in plaintext to a remote host.
- **No redirects followed.** The upstream client is configured to **never** follow a `3xx`. reqwest doesn't strip `x-api-key` on a cross-host hop: a hostile `3xx` could replay the request — plaintext key included — to a different host. The `3xx` response is relayed as-is to the client, which decides what to do with it.
- **No blind forwarding.** A request that no provider recognizes is rejected (404), not sent to a default upstream.
- **The `aeryth setup` token is treated as untrusted input.** The ingestion URL it encodes is validated before being written (otherwise a malicious token could make measurements POST to an arbitrary host — SSRF). It's also kept out of command-line arguments where possible (standard input or `AERYTH_TOKEN` instead).
- **Memory bounds.** Request body (8 MB), reader buffer (16 MB), response streamed to the client (128 MB, anti-decompression-bomb). Plus timeouts (10s connect, 45s idle read) on the upstream client.
- **No secrets in logs.** `telemetry` never logs a request body or a sensitive header.
- **Config files restricted to the owner** (Unix: 0600/0700; Windows: ACLs inherited from the profile).
- **Reversible install.** Every change to a tool is recorded and undone exactly by `aeryth uninstall`; `--dry-run` shows the changes without writing anything.
- **No `unsafe` in our own code** (`#![forbid(unsafe_code)]`), including for the Windows Job Object (safe wrapper).

---

## 10. Testability (a consequence of the module boundaries)

The module boundaries pay off most at test time: each piece can be verified in isolation, with no external network and no keys.

- **Usage readers** (`usage/*`): tested standalone against real SSE/JSON captures, including the stream **split mid-line**, a leading BOM, and a response **with no usage**. Each format has its own cases (Chat vs. Responses for OpenAI; SSE vs. JSON array vs. non-streaming for Gemini; cache read from `message_delta` for Anthropic).
- **catalog**: host/path routing → expected provider, and unknown request → rejection.
- **install**: `state` (round-trip of the `Recorded` enum) plus the Claude Code and Codex integrations, which verify that existing config is **preserved** and that uninstall **restores the prior state exactly**.
- **`tee`**: the measurement gets delivered **even if the client disconnects** mid-stream (a `Drop` test).
- **`supervisor`**: the *backoff* (1 → 30s, capped then reset) is tested in isolation.
- **End-to-end** (`tests/passthrough.rs`): request → relay (`build_router` + `oneshot`) → fake upstream → measurement delivered to the fake ingestion server. Plus the **gzipped** response case, decompressed and then measured.

All of this runs in CI on Linux, macOS, and Windows, with `cargo fmt`, `cargo clippy` (pedantic level, no warnings), and a dependency security audit (RustSec).

---

## Further reading

- All settings (config, env variables, token format): [CONFIGURATION.md](CONFIGURATION.md).
- The security model and what gets sent to the server (the `UsageEvent`): [SECURITY.md](SECURITY.md).
- The providers and how to add one: [PROVIDERS.md](PROVIDERS.md).
- Running the relay, wiring up tools, contributing: [README.md](../README.md) and [CONTRIBUTING.md](../CONTRIBUTING.md).
