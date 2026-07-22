# Security

> aeryth-proxy runs **on your machine**, sits in the path of your requests to AI providers, and reads your API key to forward them. So let's be clear about what it does, what it doesn't do, and what still needs hardening. Design: [ARCHITECTURE.md](ARCHITECTURE.md). Settings and the token format: [CONFIGURATION.md](CONFIGURATION.md).

---

## The promise

The relay measures your usage. It does not read your prompts.

Concretely, **only numeric metadata** ever leaves your machine: how many tokens, which model, which provider, how long the response took. **Never** the content of your prompts, **never** the content of the responses, **never** your API key.

This invariant isn't just an intention — it's **verified in the code** (see [the threat model](#the-threat-model) and [what's been audited](#whats-been-audited)). The API key is never written to logs or returned to the client: it only ever goes **to the real AI provider**, exactly as if your tool were calling it directly.

---

## What gets measured, exactly

The relay reads the AI's response **as it streams through** to extract token counts, then builds a measurement (`UsageEvent`) that it sends to the server. Here are **all** the fields in that measurement — there are no others (source: `src/event.rs`):

| Field | Type | What it is |
|---|---|---|
| `ts` | number | timestamp of the measurement (milliseconds since epoch) |
| `host` | short string | the **upstream** host actually called (e.g. `api.anthropic.com`) — derived from the routed provider, not from the `Host` header sent by the tool |
| `toolStatus` | short string | always `"unknown"` in OSS (no approved/shadow classification) |
| `provider` | short string | the provider (`anthropic`, `openai`, `gemini`) |
| `model` | short string | the model (e.g. `claude-3-5-sonnet-20241022`) |
| `tokensIn` | number | input tokens |
| `tokensOut` | number | output tokens |
| `cacheCreation` | number | tokens written to cache |
| `cacheRead` | number | tokens read from cache |
| `latencyMs` | number | time between the request and the **start** of the AI's response |
| `appSource` | short string | the tool that issued the request, read from its `User-Agent` header (e.g. `claude-code`) |

That's it. Just numbers and short technical labels. The usage reader (`src/usage/`) can extract **only** these counters: it locates the `usage` / `usageMetadata` blocks in the response and ignores everything else. No prompt or response text is ever retained or transmitted. Cost and CO₂ are **not** computed here — that happens server-side, from this metadata alone.

> `appSource` is taken **verbatim** from the tool's `User-Agent`, not from you: it's the label the tool sets (for example `claude-code`, `codex`) — not a personal identifier. The relay doesn't modify it or make one up.

---

## The threat model

The relay sits between your tools and the real APIs. It was designed on the assumption that **several of the things around it can be hostile**. Here are the surfaces we take seriously.

### 1. A hostile or spoofed upstream

You think you're talking to `api.anthropic.com`, but poisoned DNS, a malicious corporate proxy, or a network attack routes you elsewhere. That "upstream" could then:

- return a response that never completes (slowloris) to freeze your tool;
- return a **decompression bomb** (a small compressed body that expands into several GB) to exhaust your memory;
- return bogus token counts to crash the relay or corrupt the measurement.

That's why the relay **requires TLS** to the upstream (except for localhost in dev): without `https://`, the relay refuses to start, and your key never travels in the clear.

### 2. Another local process on your machine

The relay listens on `127.0.0.1` (the loopback interface). It is **not** exposed to the network — a remote attacker cannot reach it. But **another program running under your account** can. So we assume an unprivileged local process could:

- open connections to the relay;
- attempt to read the secrets the relay writes to disk;
- attempt to read the arguments of the commands you run.

### 3. A malicious `aeryth setup` token

Installation uses a token provided by the dashboard. This token encodes **two things**: the URL to send measurements to, and the secret to authenticate with it. We treat this token as **untrusted input**: if someone hands you a fake token, it must **not** be able to hijack the relay into sending your metadata **in the clear**, nor use it to reach, over `http://`, services internal to your machine or network (SSRF — including cloud metadata addresses like `169.254.169.254`).

> Honest limitation: validation enforces **TLS**, not a host allowlist. An ingestion URL over `https://` to an **arbitrary** host would therefore pass the check. The current safeguard prevents plaintext exfiltration and `http://` SSRF toward internal targets; it does not yet restrict the HTTPS destination to our domain alone. This is noted in [residual risks](#known-residual-risks).

### 4. The supply chain

The relay is a binary that sees your API key. If a dependency is compromised, or if the distributed binary differs from the one that was audited, the risk is real. This is a point we **haven't fully locked down yet** (see [residual risks](#known-residual-risks)).

---

## Protections in place

All the protections below **exist in the code today**.

### Around your API key

- **TLS required to upstream.** The upstream URL must be `https://` (or `http://` to localhost only — `localhost`, `127.0.0.1`, `::1` — for dev). Otherwise the relay refuses to start. Your key therefore never travels in the clear over the network. (`src/config.rs`, function `is_tls_safe`, called from `Config::load`)
- **No redirect following.** The relay **never** follows a redirect itself (`redirect::Policy::none()`). A hostile `3xx` could replay your request — API key included — to another host, because the HTTP library only strips `Authorization`/`Cookie` on a cross-host hop, **not** the `x-api-key` header (Anthropic's auth). The `3xx` response is passed through to the client as-is, which decides what to do. (`src/lib.rs`, function `http_client`)
- **Never a blind forward.** A request to a host/path the relay doesn't recognize is **rejected** (404), not forwarded. A key is never sent to an upstream we haven't identified. (`src/providers/catalog.rs`, `src/server/handler.rs`, `src/error.rs`)
- **The key is never logged or returned.** Logs never write sensitive headers or request bodies. The key only ever goes to the upstream. (`src/telemetry.rs`)

### Around the token and the ingestion secret

- **TLS validation of the ingestion URL (anti-plaintext-exfiltration, anti-SSRF over `http://`).** The URL embedded in the token is validated **twice** — once at `aeryth setup` time before being written to disk, **and** on every config load — with the same TLS requirement as the upstream. An `http://` URL to a remote host (or to a cloud metadata address…) is rejected at write time, and ignored at load time (ingestion is then simply disabled, with a warning logged). (`src/config.rs`, functions `write_ingest` and `Config::load`) — *the restriction is on TLS, not on a host allowlist: see [residual risks](#known-residual-risks).*
- **Token read outside the command line.** The token doesn't **need** to be typed as an argument (where it would linger in shell history and be visible to other processes). The relay reads it, in priority order, from standard input (`echo <token> | aeryth setup`), then from the `AERYTH_TOKEN` variable, and only as a last resort from an argument — in which case it **warns** that the token is now in your shell history. (`src/setup.rs`, function `resolve_token`)
- **Config file restricted to the owner (Unix).** The `~/.aeryth/config.toml` file holds the ingestion secret; it's written with `0600` permissions (and the directory with `0700`) on Linux and macOS — readable only by your own account. On Windows, the file inherits your user profile's ACLs. (`src/config.rs`, function `restrict_to_owner`)

### Around robustness (never break your tools, never bring down your machine)

- **Read timeout to upstream.** An **idle** upstream response (headers sent, then nothing) is cut off after 45s, without breaking a long-lived SSE stream that emits regularly. Without this, a frozen connection would tie up a task and a file descriptor indefinitely. (`src/lib.rs`)
- **Decompression-bomb cap.** The response returned to the client is capped at **128 MB** (`MAX_RESPONSE`). `gzip`/`brotli`/`deflate` decompression is transparent so the usage reader always sees plaintext; this cap prevents a small hostile compressed body from materializing gigabytes in memory. (`src/tee.rs`)
- **Memory cap on the request body.** An incoming request body is capped at **8 MB** (`MAX_BODY`) — generous for real prompts, but bounded. (`src/forward.rs`)
- **Saturation instead of overflow.** Token counts read from the response are summed with saturation (`saturating_add`) where needed (output = candidates + reasoning for Gemini): an upstream returning numbers close to the maximum neither crashes the relay (in debug) nor produces a corrupted value (in release). (`src/usage/google.rs`)
- **Job Object on Windows.** The supervised relay is attached to a "kill on close" Job Object: if the supervisor dies, the child dies with it (no orphaned process). (`win32job`, `src/supervisor.rs`)
- **Escaped Windows launcher.** The `.vbs` script that starts the relay without a window escapes the executable path (a quote in the path cannot inject code executed at logon). (`src/service/windows.rs`, function `vbs_escape`)

### At the code level

- **`#![forbid(unsafe_code)]`** on the relay crate: no `unsafe` block in our own code. (`src/lib.rs`) — see the caveat in [residual risks](#known-residual-risks).
- **The config struct doesn't derive `Debug`**: no risk of accidentally printing the secret to a log.
- **Tests targeting the invariants** (the measurement still gets through even if the client disconnects, routing rejects unknown hosts, install is reversible…) and **clippy `pedantic`** enabled on the crate (`#![warn(clippy::pedantic)]`), with CI treating every clippy warning as an error (`cargo clippy --all-targets -- -D warnings`), run on Linux, macOS, and Windows.

---

## What's been audited

The central invariant — **no sensitive data leaves your machine except numeric metadata** — rests on specific points in the code, all covered by automated tests (`src/…` and `tests/`):

- the measurement contains only the fields listed above (`src/event.rs`, `src/usage/`);
- the API key is never logged or returned (`src/telemetry.rs`, `src/forward.rs`);
- a request to an unknown upstream is rejected rather than forwarded (`tests/` → routing, `src/providers/catalog.rs`);
- the measurement still gets through even if the client disconnects mid-stream (`src/tee.rs`);
- a compressed response is properly decompressed and measured without leaking anything (`tests/passthrough.rs`);
- tool installation is **reversible** and preserves the existing config (`tests/install.rs`).

CI re-runs these tests on all three OSes on every change, and a dependency audit (`cargo-audit` via `rustsec/audit-check`) runs on every PR **and** once a week to catch new RustSec advisories.

---

## Known residual risks

We'd rather be upfront about what's **not** yet in place. None of these points affect the confidentiality of your API key or your prompts — the central invariant holds. But they still need addressing to reach an "enterprise" bar.

- **URL validation enforces TLS, not a host allowlist.** `is_tls_safe` accepts any `https://` URL. A malicious token therefore can't make your metadata leave **in the clear**, nor target an internal service over `http://` — but it could, in theory, point to an arbitrary HTTPS host. Restricting the destination to our ingestion domain is a planned hardening step. (`src/config.rs`)
- **No limit on concurrent inbound connections.** The server accepts connections without a global cap. Since the relay is bound to `127.0.0.1`, this is only exploitable by a **local process** (not from the network); but a local program stuck in a loop — or a buggy tool — could pile up connections, consume memory and file descriptors, and **amplify** traffic to the upstream API by reusing your key. A global concurrency limit is planned. (`src/server/mod.rs`)
- **Supply chain still needs locking down.** Today: `Cargo.lock` isn't pinned at build time (CI doesn't build with `--locked`), there's no `cargo-deny`, the toolchain version isn't pinned (CI uses `stable`, with no `rust-toolchain.toml`), and the HTTP library still uses `native-tls` (switching the distributed binary to `rustls` is planned — noted in `Cargo.toml`). An advisory audit already exists (`cargo-audit`), but that doesn't guarantee binary **reproducibility**. As a result, the distributed binary could, in theory, bundle different dependency versions than the ones that were audited. For a binary that sees your API key, this is a gap worth closing.
- **`forbid(unsafe_code)` only covers our crate.** Our code has no `unsafe`, but dependencies (`reqwest`/`hyper`, `tokio`, `win32job`…) do, for network parsing, TLS, and the Job Object. All the critical memory-handling surface is therefore **delegated** to well-established libraries — that's the right tradeoff, but it's not "zero unsafe in the whole dependency tree."
- **The reader's memory cap only bounds the reader.** The 16 MB safeguard (`MAX_BUFFER`) in `src/usage/` limits the **usage reader's** internal buffer, not the response returned to the client. The real client-facing memory bound is the 128 MB cap in `src/tee.rs`.
- **Unix service units don't escape the executable path.** The `.plist` (macOS) and the systemd unit (Linux) interpolate the path without escaping — the same class of issue as the Windows launcher, but fixed only on the Windows side so far. Real-world impact is limited (the path comes from standard install directories), but it's a latent gap. (`src/service/macos.rs`, `src/service/linux.rs`)
- **Metadata dropped under heavy load (by design).** Measurements are sent through a bounded queue (1024) with a single worker; if the ingestion server is slow or unreachable, the queue fills up and subsequent measurements are **dropped** (`fail-open`). This is **intentional**: measurement must never block or slow down your response. It's not a flaw — just a silent metadata loss in that case, with zero impact on your tools. (`src/ingest.rs`)

> The detailed status of these points (and how they evolve) follows our internal security audit; this list will be updated as they're addressed.

---

## Reporting a vulnerability

If you think you've found a vulnerability, **please don't open a public issue**. We follow responsible disclosure.

Email us at **security@aeryth.dev** *(contact address to be confirmed)* with, if possible:

- a description of the issue and its impact;
- steps to reproduce it (or a minimal example);
- the affected relay version (`aeryth --version`, or the commit);
- your environment (OS, tools connected).

What we commit to:

- **acknowledging receipt** of your report promptly;
- keeping you updated on the fix's progress;
- **crediting** you publicly once the fix ships, if you'd like.

Please give us a reasonable amount of time to fix the issue before any public disclosure. We will **never** pursue legal action against good-faith security research (no access to data that isn't yours, no service degradation, no exfiltration).
