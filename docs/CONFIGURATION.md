# Configuration

> The complete reference for every relay setting. To get started: the [README](../README.md). To understand the architecture: [ARCHITECTURE.md](ARCHITECTURE.md).

The relay is configured in two ways: a **file** at `~/.aery/config.toml` and **environment variables**. Most of the time you won't need to touch either by hand: the `aery setup` command writes the file for you from your dashboard key.

---

## 1. The `~/.aery/config.toml` file

[TOML](https://toml.io) format. All keys are **optional**: anything missing falls back to its default value. Unknown keys are simply ignored.

| Key | Type | Default | Purpose |
|---|---|---|---|
| `port` | integer | `8080` | The relay's listening port (locally, on `127.0.0.1`). |
| `upstream` | string | `https://api.anthropic.com` | The **Anthropic** upstream to forward to. (OpenAI and Gemini use a fixed address and aren't configured here.) |
| `ingest_url` | string | *(none)* | The full address to send metrics to (provided by the dashboard). |
| `ingest_key` | string | *(none)* | The secret sent alongside metrics (provided by the dashboard). |

Without `ingest_url`, the relay still works: it forwards traffic and writes metrics to its logs, but doesn't send them anywhere.

Example of a complete file:

```toml
port = 8080
upstream = "https://api.anthropic.com"
ingest_url = "https://ingest.aery.com/api/v1/w/ws_abc/key_xyz/events"
ingest_key = "sek_..."
```

> `ingest_url` and `ingest_key` are written by `aery setup`; you normally shouldn't need to type them yourself. If you edit the file by hand, the relay **preserves** `port` and `upstream` when `aery setup` is run again (it only overwrites the two ingestion keys).

---

## 2. Environment variables

An environment variable, when set, **takes precedence** over the file. Handy for a one-off test without touching the file.

| Variable | Target setting | Default | Purpose |
|---|---|---|---|
| `PROXY_PORT` | `port` | `8080` | Listening port. An unparseable value is ignored (falls back to the file / default). |
| `AERY_UPSTREAM` | `upstream` | `https://api.anthropic.com` | The Anthropic upstream to forward to. |
| `AERY_INGEST_URL` | `ingest_url` | *(none)* | The address metrics are sent to. |
| `AERY_INGEST_KEY` | `ingest_key` | *(none)* | The secret sent with them. |
| `AERY_TOKEN` | *(`aery setup` token)* | *(none)* | The dashboard key, read by `aery setup` (see §4). |
| `RUST_LOG` | log verbosity | `info` | Log detail level (`error`, `warn`, `info`, `debug`, `trace`). |

`AERY_TOKEN` is only used by `aery setup`: it isn't a setting for the running relay, but a way to supply the key without putting it on the command line.

`RUST_LOG` follows the standard [`EnvFilter`](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) syntax (for example `RUST_LOG=debug`, or `RUST_LOG=aery_proxy=debug` to scope detail to the relay only). Logs **never** contain secrets or prompt content.

---

## 3. Precedence order

From weakest to strongest:

```
default values   <   config.toml file   <   environment variables
```

In other words: the environment variable wins if it's set; otherwise the file value is used; otherwise the built-in default.

Example for the port:

| `PROXY_PORT` | `port` in the file | Port used |
|---|---|---|
| `9000` | `8080` | **9000** (the variable wins) |
| *(unset)* | `8080` | **8080** (the file) |
| *(unset)* | *(unset)* | **8080** (the default) |

---

## 4. The `aery setup` token format

The key your dashboard gives you is an **opaque token**: you don't need to decode it, just pass it as-is to `aery setup`. Here's how it's built anyway, for reference.

A token is:

```
aery_<base64url-no-padding encoding of a JSON {url, secret}>
```

- The `aery_` prefix is **mandatory**: a token that doesn't start with it is rejected.
- What follows is the [base64url](https://datatracker.ietf.org/doc/html/rfc4648#section-5) encoding (URL-safe variant, **without** `=` padding characters) of a small two-field JSON object:

| JSON field | Fills in | Purpose |
|---|---|---|
| `url` | `ingest_url` | The full address to send metrics to. |
| `secret` | `ingest_key` | The secret sent alongside metrics. |

Example. The following JSON:

```json
{"url":"https://ingest.aery.com/api/v1/w/ws1/key1/events","secret":"sek_abc"}
```

once base64url-no-padding encoded and prefixed, gives a token of the form:

```
aery_eyJ1cmwiOiJodHRwczovL2luZ2VzdC5hZXJ5LmNvbS9hcGkvdjEvdy93czEva2V5MS9ldmVudHMiLCJzZWNyZXQiOiJzZWtfYWJjIn0
```

At `aery setup` time, the relay decodes this token and extracts `url` and `secret`, which it writes to `config.toml` under `ingest_url` and `ingest_key`.

### How to supply the token

Three ways, from safest to least safe:

```bash
echo <token> | aery setup      # recommended: via standard input
AERY_TOKEN=<token> aery setup  # via the environment variable
aery setup <token>             # as an argument — not recommended
```

A token passed as an **argument** stays in your shell history and is visible to other processes: the relay even prints a warning if you do it this way. Prefer standard input.

> Note: if multiple sources are present at once, the **argument** is read first, then `AERY_TOKEN`, then standard input. The ordering above ranks methods by safety, not by precedence.

---

## 5. File locations

Everything lives under `~/.aery/` (on Windows: `%USERPROFILE%\.aery\`).

| File | Written by | Contains |
|---|---|---|
| `~/.aery/config.toml` | `aery setup` (or you, by hand) | The settings (§1). Contains the ingestion secret → access restricted to the owner. |
| `~/.aery/state.json` | `aery install` | What the install changed in each tool, so it can be undone identically (`aery uninstall`). |
| `~/.aery/launch-hidden.vbs` | `aery service install` (Windows only) | A small windowless launcher that starts the relay at login. Created and removed along with autostart. |

On permissions: on Linux and macOS, `config.toml` is restricted to the owner only (`0600`, with the directory at `0700`) because it contains the secret. On Windows, the file inherits the permissions of the user profile, which are already restricted to your account.

On `state.json`: it's a dictionary of `"<tool>.<key>" → previous value`, where `null` means "this key didn't exist before." This is what lets `aery uninstall` restore the exact prior state.

The `launch-hidden.vbs` launcher exists **only on Windows**. On Linux and macOS, autostart goes through systemd and launchd, with no file under `~/.aery/`.

---

## 6. Validation rules

The relay carries sensitive secrets (your tools' API key to the AI, and the ingestion secret to the cloud). To make sure they're never sent in the clear, it enforces one simple rule on addresses: **HTTPS is required, except to localhost**.

A URL is considered safe if:

- it starts with `https://`, **or**
- it starts with `http://` **and** targets `localhost` or `127.0.0.1` (allowed for development and testing).

Everything else is rejected: an `http://` URL to a remote host, or a scheme other than http/https.

> In practice, for loopback over `http://`, use `localhost` or `127.0.0.1`. IPv6 forms (`::1`, `[::1]`) are **not** recognized by this check — a URL using them is rejected as a remote host.

This rule applies in two places:

| Setting | When it's rejected | What happens |
|---|---|---|
| `upstream` (the upstream AI) | Unsafe URL | The relay **refuses to start**, with an error message: otherwise the API key would travel in the clear. |
| `ingest_url` (metrics reporting) — from the file or an env variable | Unsafe URL | Reporting is **disabled** (a warning is logged); the relay keeps running and forwarding traffic. |
| `ingest_url` — at `aery setup` time | Unsafe URL in the token | `aery setup` **aborts** with an error and doesn't write the config: a token can't be made to send your metrics to an arbitrary host. |

The same constraint applies to the URL passed to `aery install --url …` (and to the one derived by `aery setup`): only loopback (`http://127.0.0.1:…`) or `https://` is accepted, otherwise the command is rejected.
