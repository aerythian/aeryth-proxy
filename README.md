# aeryth-proxy

**A meter for your AI usage.** A small program that runs on your machine, sits between your AI
tools and the providers they call, and counts what you spend — tokens, model, provider. It never
reads what you write.

The package is `aeryth-proxy`; the command it installs is **`aeryth`**.

---

## How it works

Your AI tools normally talk straight to the provider. The relay puts one local hop in the middle:

```
  Claude Code ─┐                                  ┌─→ api.anthropic.com
  Codex ───────┼─→  aeryth (127.0.0.1:8080)  ─────┼─→ api.openai.com
  your script ─┘         │                        └─→ generativelanguage.googleapis.com
                         │
                         └──→ your dashboard   (tokens, model, provider — never the text)
```

Three things happen on the way through:

1. **Your request is forwarded untouched.** The relay does not open it, rewrite it, or hold it.
2. **The provider's response is read as it streams past**, only for the token counts it reports.
   Your tool receives every byte at the same speed it would have without the relay.
3. **The measurement is sent to your dashboard afterwards**, on a separate queue. If the dashboard
   is down or slow, the measurement is dropped — your AI request is never delayed or failed by it.

### What leaves your machine

Only counters: `provider`, `model`, input/output/cache token counts, latency, the host contacted,
and a timestamp. **Never** the text of a prompt or a response.

Three guarantees, enforced in code rather than promised:

- **Metadata only.** The response body is read for its `usage` block and nothing else. Prompt and
  response text is never extracted, buffered for analysis, or transmitted.
- **Your API key stays put.** The relay refuses to send it anywhere but a recognized provider over
  `https` (plain `http` only to localhost, for development). It never follows redirects, and it
  rejects any request whose provider it doesn't recognize — no blind forwarding to an unknown host.
- **No secrets in the logs.** `Authorization` and `x-api-key` headers and request bodies are never
  logged. Only provider, model and token counts are.

---

## Install

Prerequisite: [Rust](https://rustup.rs).

```bash
cargo install --path .
```

That puts `aeryth` on your PATH. To build without installing, `cargo build --release` leaves the
binary at `target/release/aeryth`.

### Set up in one command

You need your **dashboard key** — it starts with `aeryth_` and encodes where to send measurements.
One command writes the config, connects the AI tools it finds, enables start-at-login, and launches
the relay:

```bash
echo "aeryth_xxxxx" | aeryth setup
```

Prefer standard input, as above, or the `AERYTH_TOKEN` environment variable. Passing the key as an
argument works but leaves it in your shell history, where other processes can read it — the relay
warns you when you do.

That's the whole setup. Run your tools as usual.

> Upgrading from the relay's former name, `aery`? `setup` takes the old install over for you: it
> carries your restore points across, removes the old start-at-login entry, and drops the stale
> Codex provider. Nothing to do by hand.

---

## Use

Check what's connected:

```bash
aeryth status
```

```
AI tools on this machine:

  • Claude Code   wired → http://127.0.0.1:8080
  • Codex         — not found
```

| Command | What it does |
|---|---|
| `aeryth status` | Lists the AI tools found on this machine and which are connected. |
| `aeryth setup` | Everything at once, from the dashboard key: config, tools, start-at-login, launch. |
| `aeryth install` | Connects your tools to the relay. Pick interactively, or name them: `--tool claude-code --tool codex`. |
| `aeryth uninstall` | Disconnects them and restores exactly what was there before. |
| `aeryth run` | Runs the relay in the foreground on `127.0.0.1:8080`. |
| `aeryth supervise` | Same, under a watchdog that restarts it if it crashes or hangs. Ctrl+C stops both. |
| `aeryth service install` | Starts the relay at login — background, no window, no admin rights. Also `uninstall` and `status`. |

`install` and `uninstall` accept `--dry-run`: they print what they would change and write nothing.

### The tools it connects

| Tool | How it's connected |
|---|---|
| Claude Code | `env.ANTHROPIC_BASE_URL` in `~/.claude/settings.json` |
| Codex | an `aeryth` provider in `~/.codex/config.toml` |

Every change is reversible. Before touching a file, the relay records what was there; `uninstall`
puts that value back, or removes the setting if there was none. The rest of your config is left
untouched.

Anything else that lets you set a base URL works too — point it at `http://127.0.0.1:8080` and the
relay will recognize the provider from the request path.

### Supported providers

| Provider | Recognized on | Streaming (SSE) | Non-streaming (JSON) |
|---|---|---|---|
| Anthropic | `/v1/messages`, host containing `anthropic` | yes | yes |
| OpenAI | `/v1/chat/completions`, `/v1/responses`, host containing `openai` | yes | yes |
| Google Gemini | `:generateContent`, `:streamGenerateContent`, `/v1beta/`, host containing `generativelanguage` | yes | yes |

Adding one means writing a provider file and its token reader, then one line in the catalog. See
[docs/PROVIDERS.md](docs/PROVIDERS.md).

---

## Uninstall

Two commands, in this order:

```bash
aeryth uninstall          # disconnect your tools, restore their previous settings
aeryth service uninstall  # remove the start-at-login entry
```

On macOS and Linux the second command also stops the running relay. On Windows it removes the
startup entry but leaves the current process alive until you log out — `taskkill /IM aeryth.exe` if
you want it gone now.

To remove every trace, delete the config directory and the binary:

```bash
rm -rf ~/.aeryth
cargo uninstall aeryth-proxy
```

---

## Configuration

The relay runs with no configuration at all. When you do need to tune it, settings are read from
defaults, then `~/.aeryth/config.toml`, then environment variables — the last one wins.

| Variable | Config file key | Default | What it's for |
|---|---|---|---|
| `PROXY_PORT` | `port` | `8080` | The port the relay listens on. |
| `AERYTH_UPSTREAM` | `upstream` | `https://api.anthropic.com` | Anthropic upstream. Mostly for development; OpenAI and Gemini are fixed. |
| `AERYTH_INGEST_URL` | `ingest_url` | — | Where measurements are sent. Normally written by `setup`. |
| `AERYTH_INGEST_KEY` | `ingest_key` | — | The secret that authenticates them. Same. |
| `RUST_LOG` | — | `info` | Log verbosity. |

Without an ingestion URL the relay still works — it logs the measurements instead of sending them.
An insecure URL (plain `http` to a remote host) is refused: for the upstream that stops startup,
for ingestion it disables sending rather than leaking the key.

---

## Development

```bash
cargo test --all-targets     # unit + integration tests
cargo clippy --all-targets   # lints (pedantic, zero warnings)
cargo fmt                    # formatting
```

CI runs all three on Linux, macOS and Windows for every push and pull request, plus a dependency
security audit that also re-runs weekly to catch newly published advisories.

## Documentation

| Document | What's in it |
|---|---|
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | How the relay works inside: modules, request lifecycle, the watchdog. |
| [docs/CONFIGURATION.md](docs/CONFIGURATION.md) | Every setting, the config file, the token format. |
| [docs/SECURITY.md](docs/SECURITY.md) | Threat model, what is protected, how to report a vulnerability. |
| [docs/PROVIDERS.md](docs/PROVIDERS.md) | Supported providers and how to add one. |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Project setup, running the tests, code style. |

## License

[MIT](LICENSE-MIT) **or** [Apache-2.0](LICENSE-APACHE), at your option.
