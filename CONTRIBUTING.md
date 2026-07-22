# Contributing to aeryth-proxy

Thanks for wanting to help. This relay is small, readable, and held to a high bar: one module = one responsibility, zero `unsafe`, and one non-negotiable rule — **never block the user's traffic**. This document covers how to set up the project, the standard we hold code to, and how to propose a change.

> To understand the architecture before diving into code, read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). It walks through the module breakdown piece by piece.

---

## Prerequisites

Just one thing: **Rust** (2021 edition). Install it with [rustup](https://rustup.rs) — it sets up `cargo`, `rustfmt`, and `clippy`, which is all you need for everything below.

CI runs on the `stable` toolchain. Stick with it: nightly isn't needed.

---

## Setting up the project

```bash
git clone https://github.com/aerythian/aeryth-proxy
cd aeryth-proxy
cargo build          # compile le binaire `aeryth` (target/debug/aeryth)
```

The package is called `aeryth-proxy` but the binary is called **`aeryth`** — that's the command used everywhere in the docs. To run it in dev:

```bash
cargo run -- run            # starts the relay (listens on 127.0.0.1:8080)
cargo run -- status         # lists detected AI tools
```

(The `--` separates `cargo`'s arguments from `aeryth`'s.)

---

## Dev commands

Four commands to run locally. They cover the **same checks as CI** — `cargo build` isn't a separate CI step, but building before you push saves you surprises. **Run all of them before opening a PR.**

```bash
cargo build                                    # build
cargo test                                     # unit + integration tests
cargo clippy --all-targets -- -D warnings      # lints: any warning fails the build
cargo fmt                                       # format the code
```

Note: CI doesn't run these exact forms. It checks formatting with `cargo fmt --all -- --check` (which fails if formatting hasn't been applied, without rewriting anything) and runs tests with `cargo test --all-targets`. Details:

| Local command | What it checks | Form CI replays |
|---|---|---|
| `cargo test` | All tests pass (see [Adding tests](#adding-tests)). | `cargo test --all-targets` |
| `cargo clippy --all-targets -- -D warnings` | No clippy warnings, **including in tests** (`--all-targets`). One warning = one failure. | same |
| `cargo fmt` | Formats according to `rustfmt`'s default style. | `cargo fmt --all -- --check` (checks without rewriting; fails if formatting hasn't been applied). |

> The project has **no** `rustfmt.toml` or `clippy.toml`: we stick with the defaults. Clippy's strictness comes from the attributes at the top of `src/lib.rs` (see below), not a config file.

---

## Quality standard

These rules are non-negotiable. They're set at the top of [`src/lib.rs`](src/lib.rs) and apply automatically to all code:

```rust
#![forbid(unsafe_code)]   // no `unsafe` block in our crate, ever
#![warn(clippy::pedantic)] // clippy in strict mode
```

Concretely:

- **Zero `unsafe`.** `#![forbid(unsafe_code)]` fails the build on any `unsafe` block. If you need a system primitive that requires one (e.g. the Job Object on Windows), go through a crate that wraps it properly (`win32job`), not `unsafe` in our own code.
- **Clippy `pedantic`, no warnings.** Code ships clean under `cargo clippy --all-targets -- -D warnings`.
- **All tests pass**, on all three OSes (CI handles this, see [CI](#ci)).

### Justified `allow`s

`pedantic` is deliberately picky. Two of its lints are disabled globally in `lib.rs`, each with its reasoning in a comment:

```rust
#![allow(clippy::missing_errors_doc)] // app, not a public lib: `# Errors` everywhere = noise
#![allow(clippy::must_use_candidate)] // `#[must_use]` on every getter = noise here
```

Rule for `allow`s: we **don't** switch off a lint just to make life easier. If a specific case genuinely warrants it, put the `allow` **as close as possible** to the code it applies to (on the function or block in question), not at the top of the file, and **explain why** in a comment. An unjustified `allow` will be rejected in review.

---

## Code style

The code follows a few simple principles. The best way to internalize them is to read an existing module: [`src/usage/anthropic.rs`](src/usage/anthropic.rs) (a token reader, well commented) or [`src/ingest.rs`](src/ingest.rs) (sending to the server, fail-open).

### One responsibility per module (SRP)

Every file has **a single reason to change**. A token reader changes if a provider's format changes; `forward` changes if the upstream call changes; and so on. Before adding code to a module, ask yourself: "is this really ITS responsibility?" If the answer isn't obvious, the code probably belongs elsewhere (often in a module that doesn't exist yet).

The litmus test: the `handler` ([`src/server/handler.rs`](src/server/handler.rs)) only **coordinates** the other pieces. It doesn't parse anything, route anything, or compute anything. If you find yourself adding business logic to the handler, that's a signal it's missing from a dedicated module.

### Comments explain WHY, not WHAT

Comments are written **in French**, and they explain **why** the code is the way it is, not what it does (the code already says that). Example from [`src/lib.rs`](src/lib.rs):

```rust
// Security: NEVER follow a redirect ourselves. reqwest only strips
// Authorization/Cookie on a cross-host hop, NOT `x-api-key` (Anthropic's auth):
// a hostile 3xx would replay the request — API key in cleartext — to another host.
.redirect(reqwest::redirect::Policy::none())
```

A comment that paraphrases the next line (`// increment the counter`) adds nothing and will be removed in review. A comment that explains a gotcha, a security constraint, or a non-obvious choice absolutely belongs.

### No `unwrap` / `expect` / `panic!` on the hot path

The **hot path** is everything that handles a user request: `handler`, `forward`, `tee`, the `usage/*` readers, `ingest`. There, **we never panic.** A malformed response, a missing token, an upstream that drops the connection: these get handled, they don't bring the relay down. We use tools that degrade gracefully:

```rust
let text = std::str::from_utf8(&line).unwrap_or("").trim();   // invalid bytes → line skipped
let json: Value = serde_json::from_slice(bytes).ok()?;        // broken JSON → no measurement, keep going
let Some(paths) = std::env::var_os("PATH") else { return false; };
```

`unwrap` / `expect` remain acceptable in **two** places only:

1. **At startup**, where failing early is the right behavior (the relay can't run without it). E.g. in `lib.rs`: `.build().expect("construction du client HTTP")`.
2. **In tests**, where a panicking `unwrap` = a failing test, which is exactly what we want.

### Fail-open: never add an outage

This is the project's core invariant. Any error in measurement or in sending to the server is **swallowed and logged**, never propagated to the client. If upstream is unreachable, the client gets upstream's own error — as if it had called the AI provider directly. We never add an outage, and we never hide one either.

Concretely, this means: `ingest` is fire-and-forget (the handler never waits on its result), a full ingestion queue simply drops the measurement, and the stream returned to the client is built directly from upstream — the "token reading" branch is isolated and can't corrupt it. See [`src/error.rs`](src/error.rs), [`src/ingest.rs`](src/ingest.rs), and [`src/tee.rs`](src/tee.rs).

### Privacy: never the prompt content

The relay measures **metadata** (tokens, model, provider) — **never** request content. Logs mask secrets (API keys, `Authorization`). No code should ever log a request body. Keep this in mind if your change touches logging.

---

## Adding tests

Two places, depending on what you're testing:

- **Unit tests: next to the code**, in a `#[cfg(test)] mod tests` at the bottom of the file. This is the most common case. Look at the end of [`src/usage/anthropic.rs`](src/usage/anthropic.rs): a full SSE stream, a stream **split in two** between chunks, a response **without usage**, JSON with a BOM… A token reader is tested in isolation, no network, against real captures. The client-disconnect test (`la_mesure_remonte_meme_si_le_client_coupe`) lives at the bottom of [`src/tee.rs`](src/tee.rs).
- **Integration tests: in `tests/`**, one file per end-to-end scenario. [`tests/passthrough.rs`](tests/passthrough.rs) sends a request through the entire relay (fake upstream + fake ingestion server, via `build_router` and `Router::oneshot`) and checks that the response reaches the client intact and that the measurement gets through — including when upstream gzip-compresses its response. [`tests/install.rs`](tests/install.rs) checks that hooking in (Claude Code) preserves the existing config, and that unhooking **restores the prior state exactly**.

A few expectations:

- **Test the messy cases, not just the happy path.** A stream cut at the wrong spot, an empty response, malformed input, a client disconnecting mid-request: these are what catch the real bugs (a hook-reversibility test already caught one).
- **No external network, no API key.** Tests spin up fake servers on `127.0.0.1:0` (ephemeral port). See the `spawn_*` helpers in `tests/passthrough.rs`.
- **If you fix a bug, add the test that would have caught it.** If you add a feature, add the tests that cover it.
- French test names are welcome (`la_mesure_remonte_meme_si_le_client_coupe`), matching the existing convention.

---

## CI

On every push to `main` and every pull request, [`.github/workflows/ci.yml`](.github/workflows/ci.yml) replays everything. If CI is red, the PR doesn't pass — get it green locally first.

**`check` job** — on a matrix of **all three OSes** (`ubuntu-latest`, `macos-latest`, `windows-latest`):

```bash
cargo fmt --all -- --check          # is formatting applied?
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

Why all three OSes: the relay has platform-specific code (the Windows supervisor and its Job Object, the systemd/launchd/`HKCU…\Run` services, PATH resolution). A change that passes on Linux can break elsewhere — the matrix catches that.

**`audit` job** — a dependency security scan ([`rustsec/audit-check`](https://github.com/rustsec/audit-check)). It runs on every PR **and** once a week (Monday morning), even without a new commit, to catch new advisories on dependencies we haven't touched.

---

## Proposing a change

The usual flow:

1. **Discuss non-trivial changes first.** Open an issue (or comment on yours) before diving into a big feature — better to agree on the approach before writing code.
2. **Branch** off `main` (`git switch -c my-change`).
3. **Write the code**, following the [style](#code-style) and [quality standard](#quality-standard). One module = one responsibility; comments explain the why.
4. **Add tests** covering your change (see [Adding tests](#adding-tests)).
5. **Get all four commands green** locally: `cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`.
6. **Open the PR.** Describe what you're changing and **why**. Keep the PR focused: one intent per PR is easier to review and merge.

### Special case: adding an AI provider

This is the project's main extension point, designed to be simple (open/closed principle: you **add**, you don't modify). Use an existing provider as a template — for example OpenAI: [`src/providers/openai.rs`](src/providers/openai.rs) + [`src/usage/openai.rs`](src/usage/openai.rs). In practice:

1. **The token reader**: create `src/usage/<x>.rs` implementing the `UsageParser` trait (`feed` consumes chunks, `usage` returns the measurement once it's ready). Declare the module in [`src/usage/mod.rs`](src/usage/mod.rs).
2. **The provider**: create `src/providers/<x>.rs` implementing the `Provider` trait (`matches` recognizes its requests by host/path, `upstream_base` gives its upstream, `new_parser` builds its reader, `id` identifies it). Declare the module in [`src/providers/mod.rs`](src/providers/mod.rs).
3. **The catalog**: add **one line** to `Catalog::from_config` ([`src/providers/catalog.rs`](src/providers/catalog.rs)).

The `handler`, `server`, `tee`, and `ingest`: **unchanged**. And you add tests for the reader (against real SSE/JSON captures) and for routing, just like the providers already there.

---

## License

By contributing, you agree that your code will be distributed under the project's dual license: **MIT OR Apache-2.0** (see [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE)).

Thanks, and happy coding.
