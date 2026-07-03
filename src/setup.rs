//! `aery setup <key>`: the one-command OSS onboarding flow.
//!
//! Starting from the key provided by the dashboard (an opaque `aery_…` token that encodes the
//! ingest URL and the secret), we chain: write `~/.aery/config.toml`, wire up the detected AI
//! tools, enable auto-start, and launch the relay. No more environment variables to set.

use std::io::Read;

use anyhow::Context;
use base64::Engine;
use serde::Deserialize;

/// What the token encodes: where to send metrics, and with which secret.
#[derive(Deserialize)]
struct Credentials {
    url: String,
    secret: String,
}

/// Runs the full setup flow starting from the key.
pub fn run(key: Option<&str>) -> anyhow::Result<()> {
    let token = resolve_token(key)?;
    let creds = parse_token(&token)?;

    crate::config::write_ingest(&creds.url, &creds.secret)?;
    println!(
        "✓ config written: {}",
        crate::config::config_path().display()
    );

    let port = crate::config::Config::load()?.port;
    let relay_url = format!("http://127.0.0.1:{port}");
    crate::install::wire_all_detected(&relay_url)?;

    crate::service::install(false)?;
    start_now();

    println!("\nDone ✦ Run your tools as usual — your usage will show up on the dashboard.");
    println!("To remove everything: aery uninstall then aery service uninstall");
    Ok(())
}

/// Retrieves the token without letting it pass through the command line when possible:
/// explicit argument (discouraged, we warn) > `AERY_TOKEN` environment variable > standard input.
/// (A token passed via argv stays in the shell history and is visible to other processes.)
fn resolve_token(key: Option<&str>) -> anyhow::Result<String> {
    if let Some(k) = key {
        eprintln!(
            "⚠ token passed as an argument: it stays in the shell history and is visible to \
             other processes. Prefer:  echo <token> | aery setup"
        );
        return Ok(k.to_string());
    }
    if let Ok(t) = std::env::var("AERY_TOKEN") {
        return Ok(t.trim().to_string());
    }
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .context("reading the token from standard input")?;
    let token = buf.trim().to_string();
    anyhow::ensure!(
        !token.is_empty(),
        "no token provided — pass it via standard input (echo <token> | aery setup), via AERY_TOKEN, or as an argument."
    );
    Ok(token)
}

/// Decodes the `aery_<base64url(json)>` token into ingest credentials.
fn parse_token(key: &str) -> anyhow::Result<Credentials> {
    let b64 = key
        .strip_prefix("aery_")
        .context("invalid key: a dashboard token starts with \"aery_\"")?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(b64)
        .context("invalid key: unreadable encoding")?;
    serde_json::from_slice(&bytes).context("invalid key: unreadable content")
}

/// Starts the relay immediately. On Unix, `service install` has already launched it (launchctl /
/// systemctl `--now`); on Windows, the Run key only kicks in at the next session — so we launch
/// it now instead, hidden.
fn start_now() {
    // On Windows, we launch the relay through the SAME mechanism as auto-start: `wscript` +
    // the hidden `.vbs` script (written just before by `service install`). `wscript` fully
    // detaches the relay from the calling terminal and exits immediately → `aery setup` returns
    // control right away.
    #[cfg(windows)]
    {
        let Some(vbs) = crate::config::config_path()
            .parent()
            .map(|d| d.join("launch-hidden.vbs"))
            .filter(|p| p.exists())
        else {
            println!("⚠ launcher missing — the relay will start at the next login");
            return;
        };
        match std::process::Command::new("wscript.exe").arg(&vbs).spawn() {
            Ok(_) => println!("✓ relay started in the background"),
            Err(e) => println!("⚠ relay not started ({e}) — it will start at the next session"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_token;
    use base64::Engine;

    #[test]
    fn decodes_url_and_secret() {
        let json =
            r#"{"url":"https://ingest.aery.com/api/v1/w/ws1/key1/events","secret":"sek_abc"}"#;
        let token = format!(
            "aery_{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
        );
        let creds = parse_token(&token).expect("valid token");
        assert_eq!(
            creds.url,
            "https://ingest.aery.com/api/v1/w/ws1/key1/events"
        );
        assert_eq!(creds.secret, "sek_abc");
    }

    #[test]
    fn rejects_missing_prefix() {
        assert!(parse_token("not_a_token").is_err());
    }

    #[test]
    fn rejects_invalid_base64() {
        assert!(parse_token("aery_!!!not-base64!!!").is_err());
    }
}
