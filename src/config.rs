//! Settings: default values < `~/.aeryth/config.toml` file < environment variables.
//! The file can be placed by the user (or, eventually, by `aeryth setup`); otherwise
//! environment variables alone are sufficient.

use std::env;
use std::path::{Path, PathBuf};
use toml_edit::DocumentMut;

pub struct Config {
    /// Port the relay listens on.
    pub port: u16,
    /// Default upstream (Anthropic). Multi-provider routing goes through the catalog.
    pub upstream: String,
    /// Ingestion server + local key (sends metrics to the cloud).
    pub ingest_url: Option<String>,
    pub ingest_key: Option<String>,
}

/// Location of the config file: `~/.aeryth/config.toml`.
pub fn config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join(".aeryth")
        .join("config.toml")
}

/// `true` if the URL is https, or http to localhost (allowed for dev/tests). Used to reject
/// sending a secret (upstream API key, ingestion secret) in plaintext to a remote host.
pub fn is_tls_safe(url: &str) -> bool {
    if url.starts_with("https://") {
        return true;
    }
    if let Some(rest) = url.strip_prefix("http://") {
        let host = rest.split(['/', ':']).next().unwrap_or("");
        return matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]");
    }
    false
}

/// Writes (or updates) the ingestion credentials in `~/.aeryth/config.toml`, **preserving**
/// any other settings already present (port, upstream). Used by `aeryth setup`.
pub fn write_ingest(ingest_url: &str, ingest_key: &str) -> anyhow::Result<()> {
    // The `aeryth setup` token is UNTRUSTED input: we validate the ingestion URL BEFORE
    // writing it (otherwise a malicious token could make us POST metrics to an arbitrary host — SSRF).
    anyhow::ensure!(
        is_tls_safe(ingest_url),
        "unsafe ingestion URL: {ingest_url} — requires https:// (http:// only allowed to localhost)."
    );
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut doc = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.parse::<DocumentMut>().ok())
        .unwrap_or_default();
    doc["ingest_url"] = toml_edit::value(ingest_url);
    doc["ingest_key"] = toml_edit::value(ingest_key);
    std::fs::write(&path, doc.to_string())?;
    // The file contains the ingestion secret -> readable only by the owner (Unix).
    restrict_to_owner(&path);
    Ok(())
}

/// Restricts a file (and its directory) to the owner only. Unix: 0600 / 0700; best-effort.
#[cfg(unix)]
fn restrict_to_owner(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    if let Some(dir) = path.parent() {
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
}

/// On Windows, the file inherits the user profile's ACLs (already restricted to the account).
#[cfg(not(unix))]
fn restrict_to_owner(_path: &Path) {}

impl Config {
    /// Loads the config: defaults, overridden by the file, overridden by env variables.
    pub fn load() -> anyhow::Result<Self> {
        let file = FileConfig::read();
        let upstream = env::var("AERYTH_UPSTREAM")
            .ok()
            .or(file.upstream)
            .unwrap_or_else(|| "https://api.anthropic.com".to_string());
        // Security: we relay the client's API key to the upstream. We require TLS (except for
        // localhost, allowed for dev/tests), otherwise the key would travel in plaintext over the network.
        anyhow::ensure!(
            is_tls_safe(&upstream),
            "unsafe upstream: {upstream} — requires https:// (http:// only allowed to localhost), otherwise the API key would travel in plaintext."
        );
        // Defense in depth: an unsafe ingestion URL (hand-edited config) is ignored rather than
        // used — we never send metrics in plaintext to a remote host.
        let ingest_url = env::var("AERYTH_INGEST_URL")
            .ok()
            .or(file.ingest_url)
            .filter(|u| {
                let ok = is_tls_safe(u);
                if !ok {
                    tracing::warn!("unsafe ingest_url ({u}) — ingestion disabled");
                }
                ok
            });
        Ok(Self {
            port: env::var("PROXY_PORT")
                .ok()
                .and_then(|s| s.parse().ok())
                .or(file.port)
                .unwrap_or(8080),
            upstream,
            ingest_url,
            ingest_key: env::var("AERYTH_INGEST_KEY").ok().or(file.ingest_key),
        })
    }
}

/// Whatever we managed to read from the file (everything is optional).
#[derive(Default)]
struct FileConfig {
    port: Option<u16>,
    upstream: Option<String>,
    ingest_url: Option<String>,
    ingest_key: Option<String>,
}

impl FileConfig {
    fn read() -> Self {
        let Ok(text) = std::fs::read_to_string(config_path()) else {
            return Self::default();
        };
        let Ok(doc) = text.parse::<DocumentMut>() else {
            return Self::default();
        };
        let get_str = |key: &str| {
            doc.get(key)
                .and_then(toml_edit::Item::as_str)
                .map(String::from)
        };
        Self {
            port: doc
                .get("port")
                .and_then(toml_edit::Item::as_integer)
                .and_then(|n| u16::try_from(n).ok()),
            upstream: get_str("upstream"),
            ingest_url: get_str("ingest_url"),
            ingest_key: get_str("ingest_key"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_tls_safe;

    #[test]
    fn tls_safe_accepts_https_and_localhost() {
        assert!(is_tls_safe("https://api.anthropic.com"));
        assert!(is_tls_safe("https://ingest.aeryth.dev/v1/w/a/b/events"));
        assert!(is_tls_safe("http://localhost:3000/x"));
        assert!(is_tls_safe("http://127.0.0.1:8080"));
    }

    #[test]
    fn tls_safe_rejects_remote_http_and_unknown_schemes() {
        assert!(!is_tls_safe("http://attacker.tld/collect"));
        assert!(!is_tls_safe("http://169.254.169.254/latest/meta-data/"));
        assert!(!is_tls_safe("ftp://x"));
        assert!(!is_tls_safe(""));
    }
}
