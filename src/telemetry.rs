//! Logs. Observabilité — et JAMAIS de secret. La verbosité suit `RUST_LOG` (défaut : `info`).

use tracing_subscriber::EnvFilter;

pub fn init() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
    // On ne logge ni corps de requête ni en-tête sensible (Authorization / x-api-key) :
    // aucune fuite de secret possible par les logs.
}
