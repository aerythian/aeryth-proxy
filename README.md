# aeryth-proxy

Aeryth's **relay** (open source edition). A small program that runs **on your machine**.
It sits between your AI tools (Claude Code, Codex, OpenAI, Gemini) and the real providers,
**measures what you consume** (token counts, model, provider) and sends those numbers to your
dashboard. It **never reads the content of your prompts** — it only measures metadata.

> Detailed design: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Privacy guarantees

Three guarantees, and they're backed by the code:

- **Metadata only, never content.** The relay forwards your request to the provider as-is,
  without reading it. The only thing it looks at along the way is the **token count** returned
  by the provider (input, output, cache), the **model**, and the **provider**. The text of your
  prompts and responses is **never** extracted or sent to the dashboard.
- **Your API key never leaks.** The relay refuses to send your key anywhere except an upstream
  over `https` (`http` is only tolerated toward `localhost`, for development) — otherwise it
  refuses to start. It never follows redirects itself, and it rejects any request whose provider
  it doesn't recognize — no blind forwarding to an unknown upstream.
- **No secrets in the logs.** Authentication headers (`Authorization`, `x-api-key`) and request
  bodies are **never** written to the logs: only the provider, model, and token counters are logged.

## Installation

Prerequisite: [Rust](https://rustup.rs).

```bash
# Build the binary (it's called `aeryth`):
cargo build --release          # binary: target/release/aeryth

# …or install it into your PATH:
cargo install --path .         # installs the `aeryth` command
```

> The package is called `aeryth-proxy` but the binary is called **`aeryth`** (that's the command you
> use throughout this doc).

## Get started in one command

Once `aeryth` is installed, all you need is **your dashboard key** (it starts with
`aeryth_`). This single command writes the config, wires up the detected AI tools, enables
automatic startup, and launches the relay:

```bash
# Best practice: pass the key on stdin (keeps it out of your shell history)
echo "aeryth_xxxxx" | aeryth setup

# …or via the AERYTH_TOKEN environment variable
AERYTH_TOKEN="aeryth_xxxxx" aeryth setup
```

> You **can** pass the key as an argument (`aeryth setup aeryth_xxxxx`), but it's not recommended: an
> argument stays in your shell history and is visible to other processes. The relay warns you if you do.

That's it. Run your AI tools as usual — your usage flows to the dashboard.
To remove everything: `aeryth uninstall` then `aeryth service uninstall`.

## Commands

| Command | What it does |
|---|---|
| `aeryth run` | Runs the relay (default behavior). Listens on `127.0.0.1:8080`. |
| `aeryth supervise` | Runs the relay under supervision and restarts it if it crashes or hangs. Runs in the foreground; Ctrl+C stops everything. |
| `aeryth setup` | Does everything at once from the dashboard key: config, tool wiring, auto-start, launch. |
| `aeryth install` | Wires your AI tools up to the relay (interactive prompt, or `--tool claude-code --tool codex`). |
| `aeryth uninstall` | Unwires your tools and restores the prior state. |
| `aeryth status` | Lists detected AI tools and which ones are wired up. |
| `aeryth service install` | Enables automatic startup at login (in the background, no window, auto-restart, no admin rights needed). `aeryth service uninstall` removes it, `aeryth service status` shows its state. |

`aeryth install` and `aeryth uninstall` accept `--dry-run`: they show the changes without writing anything.
Everything is **reversible** and **non-destructive** — your tools' existing config is preserved.

The two tools wired up so far:

- **Claude Code** — via `env.ANTHROPIC_BASE_URL` in `~/.claude/settings.json`.
- **Codex** — via an `aeryth` provider in `~/.codex/config.toml`.

## Configuration

The relay works out of the box with no configuration. To tune it, the precedence order is: default
values, then the `~/.aeryth/config.toml` file, then environment variables (the last source wins).

| Variable | Default | Role |
|---|---|---|
| `PROXY_PORT` | `8080` | The relay's listening port. |
| `AERYTH_UPSTREAM` | `https://api.anthropic.com` | Default Anthropic upstream (mainly useful in development). OpenAI and Gemini have a fixed base. |
| `AERYTH_INGEST_URL` / `AERYTH_INGEST_KEY` | — | Ingestion server and key. Normally set by `aeryth setup`. |
| `RUST_LOG` | `info` | Log verbosity. |

The same setting name is accepted in `~/.aeryth/config.toml` without the prefix: `port`, `upstream`,
`ingest_url`, `ingest_key`.

If sending to the server isn't configured (no `AERYTH_INGEST_URL`), the relay still works: it simply
**logs** the measurements. An insecure upstream or ingestion URL (http to a remote host) is rejected:
for the upstream this fails startup, while for ingestion it's simply disabled.

## Architecture at a glance

The code is split into a library (`src/lib.rs`, all the logic) and a thin binary
(`src/main.rs`). Ground rule: **one module, one responsibility**, and **never block traffic**.
A request's path: `server`/`handler` (listening) → `providers` (which provider) → `forward`
(the call to the real provider) → `tee` (duplicates the response stream) → `usage` (reads the
tokens) → `ingest` (sends the measurement to the server, without blocking the response). Alongside
the traffic path: `install` (wiring up tools), `service` (auto-start), and `supervisor` (the
restart watchdog). Any error in measurement or sending is swallowed and logged, never returned to
the client.

For details: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Supported providers

| Provider | Recognized on | Measures tokens in streaming (SSE) and JSON |
|---|---|---|
| Anthropic | `/v1/messages`, host containing `anthropic` | yes |
| OpenAI | `/v1/chat/completions`, `/v1/responses`, host containing `openai` | yes |
| Google Gemini | `:generateContent`, `:streamGenerateContent`, `/v1beta/`, host containing `generativelanguage` | yes |

Adding a provider means writing a reader file (`src/providers/<x>.rs` plus its reader in
`src/usage/`) and adding a line to the catalog (`src/providers/catalog.rs`) — nothing else changes.

## Development

```bash
cargo test --all-targets            # unit + integration tests
cargo clippy --all-targets          # lints (pedantic, zero warnings)
cargo fmt                           # formatting
```

CI (`.github/workflows/ci.yml`) runs fmt + clippy + tests on Linux/macOS/Windows on every push to
`main` and on every pull request, plus a dependency security audit (also re-run weekly to catch new
advisories).

## Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — how the relay works internally (modules, request lifecycle, patterns, supervisor).
- [docs/CONFIGURATION.md](docs/CONFIGURATION.md) — every setting: config file, environment variables, token format.
- [docs/SECURITY.md](docs/SECURITY.md) — threat model, what's protected, what leaves the machine (metadata only), how to report a vulnerability.
- [docs/PROVIDERS.md](docs/PROVIDERS.md) — supported providers and how to add one.
- [CONTRIBUTING.md](CONTRIBUTING.md) — setting up the project, running tests, code style.

## License

Licensed under either of [MIT](LICENSE-MIT) **OR** [Apache-2.0](LICENSE-APACHE) at your option.
