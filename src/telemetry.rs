//! Logging and observability — and NEVER any secrets. Verbosity is controlled via `RUST_LOG` (default: `info`).

use tracing_subscriber::EnvFilter;

pub fn init() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    // We never log request bodies or sensitive headers (Authorization / x-api-key):
    // no secret can leak through the logs.
}
