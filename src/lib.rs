//! Aeryth — the OSS relay (library crate).
//!
//! All the logic lives here; the `main.rs` binary is just an entry point. This lib/bin
//! split is the standard Rust layout: it makes the logic testable end to end (see
//! `tests/`) and keeps the entry point minimal. Design: `docs/RELAY_DESIGN.md`.

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]
// Justified allows (opinionated doc/style lints, not quality issues):
#![allow(clippy::missing_errors_doc)] // app, not a public lib: `# Errors` everywhere is just noise
#![allow(clippy::must_use_candidate)] // `#[must_use]` on every getter would be noise here

pub mod config;
pub mod error;
pub mod event;
pub mod forward;
pub mod ingest;
pub mod providers;
pub mod tee;
pub mod telemetry;
pub mod usage;

pub mod cli;
pub mod install;
pub mod migrate;
pub mod service;
pub mod setup;
pub mod supervisor;

mod server;

pub use server::{build_router, run};

use std::sync::Arc;
use std::time::Duration;

/// Shared state, injected into the handler (composition root). Cloned per request: everything
/// is either behind an `Arc` or cheap to clone (`reqwest::Client` shares its connection pool).
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<config::Config>,
    pub client: reqwest::Client,
    pub catalog: Arc<providers::catalog::Catalog>,
    pub ingest: Option<Arc<ingest::Ingest>>,
}

impl AppState {
    /// Assembles the state from the config: HTTP client, provider catalog, ingest.
    pub fn from_config(config: config::Config) -> Self {
        let config = Arc::new(config);
        let client = http_client();
        let catalog = Arc::new(providers::catalog::Catalog::from_config(&config));
        let ingest = ingest::Ingest::from_config(client.clone(), &config).map(Arc::new);
        Self {
            config,
            client,
            catalog,
            ingest,
        }
    }
}

/// Prefix marking a line the CLI prints about an action: what it *would* do, or what it did.
/// Shared so `install` and `service` never drift into announcing themselves differently.
pub(crate) fn marker(dry_run: bool) -> &'static str {
    if dry_run {
        "[dry-run] "
    } else {
        "✓ "
    }
}

/// Upstream HTTP client, configured for a service (timeouts, identity, pool) — rather than the
/// bare defaults of `Client::new()`.
fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        // Cuts an IDLE upstream response (slowloris: headers sent, then nothing) without
        // breaking a long-lived SSE stream that emits regularly. Without this, a frozen
        // connection would tie up a task and a file descriptor indefinitely.
        .read_timeout(Duration::from_secs(45))
        .pool_idle_timeout(Duration::from_secs(90))
        // Caps idle outbound connections kept per host (anti-amplification/exhaustion).
        .pool_max_idle_per_host(8)
        .user_agent(concat!("aeryth-relay/", env!("CARGO_PKG_VERSION")))
        // Security: NEVER follow a redirect ourselves. reqwest only strips
        // Authorization/Cookie on a cross-host hop, NOT `x-api-key` (Anthropic's auth
        // header): a hostile 3xx would replay the request — API key in the clear — to
        // another host. We relay the 3xx response as-is to the client, which decides.
        .redirect(reqwest::redirect::Policy::none())
        // Transparent decompression: the upstream (or a CDN) may return gzip/brotli/deflate.
        // reqwest then decodes the body and strips content-encoding/-length — the usage
        // reader always sees plaintext, and the client gets a consistent response. Without
        // this, a compressed response would reach the parser as raw bytes → usage silently lost.
        .gzip(true)
        .brotli(true)
        .deflate(true)
        .build()
        .expect("failed to build the HTTP client")
}
