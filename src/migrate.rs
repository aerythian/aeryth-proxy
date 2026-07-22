//! Takes over an install left behind by the relay's former name, `aery`.
//!
//! The rename moved everything the installer owns: the config directory, the auto-start entry,
//! and the Codex provider id. None of those move on their own, so a machine set up with the old
//! binary would end up running **both** — two auto-start entries racing for the same port, and an
//! `uninstall` that restores the old relay's URL instead of unwiring the tool.
//!
//! This runs once, before anything is written, and is a no-op on a machine that never saw `aery`.
//! It is deliberately best-effort: a leftover we fail to clear is reported and skipped, never
//! fatal — refusing to install because of an old artifact would be worse than the artifact.

use std::path::PathBuf;

use toml_edit::DocumentMut;

/// The former config directory. Everything the old binary owned lived here.
const LEGACY_DIR: &str = ".aery";
/// The former Codex provider id (`model_providers.aery` in `~/.codex/config.toml`).
const LEGACY_CODEX_PROVIDER: &str = "aery";

fn legacy_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(LEGACY_DIR)
}

/// Runs the takeover. Prints what it reclaimed; silent when there is nothing to do.
pub fn from_legacy_install() {
    let legacy = legacy_dir();
    let mut done: Vec<String> = Vec::new();

    if let Some(msg) = adopt_state(&legacy) {
        done.push(msg);
    }
    if let Some(msg) = drop_legacy_autostart() {
        done.push(msg);
    }
    if let Some(msg) = drop_legacy_codex_provider() {
        done.push(msg);
    }

    if done.is_empty() {
        return;
    }
    println!("Taking over the previous `aery` install:");
    for line in done {
        println!("  • {line}");
    }
}

/// Moves the reversibility record across, so `uninstall` can still restore what the tools looked
/// like **before any relay touched them**. Without this the record is unreachable and uninstall
/// falls back to deleting the setting outright — losing a base URL the user had set themselves.
///
/// Only moved when there is nothing on the new side to overwrite: a record written by the current
/// binary is always the more accurate one.
fn adopt_state(legacy: &std::path::Path) -> Option<String> {
    let from = legacy.join("state.json");
    let to = crate::install::state_path();
    if !from.exists() || to.exists() {
        return None;
    }
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    // Copy rather than rename: the two paths can sit on different volumes, and leaving the
    // original in place costs nothing.
    std::fs::copy(&from, &to).ok()?;
    std::fs::remove_file(&from).ok();
    Some(format!("restore points carried over to {}", to.display()))
}

/// Removes the old auto-start entry. Left alone it fires at every logon alongside the new one:
/// two relays fight over the port until one gives up, or the old launcher points at a script
/// that no longer exists.
#[cfg(windows)]
fn drop_legacy_autostart() -> Option<String> {
    const LEGACY_RUN_VALUE: &str = "AeryRelay";
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    let present = std::process::Command::new("reg")
        .args(["query", RUN_KEY, "/v", LEGACY_RUN_VALUE])
        .output()
        .is_ok_and(|o| o.status.success());
    if !present {
        return None;
    }
    std::process::Command::new("reg")
        .args(["delete", RUN_KEY, "/v", LEGACY_RUN_VALUE, "/f"])
        .output()
        .ok()?;
    std::fs::remove_file(legacy_dir().join("launch-hidden.vbs")).ok();
    Some(format!("startup entry '{LEGACY_RUN_VALUE}' removed"))
}

#[cfg(target_os = "macos")]
fn drop_legacy_autostart() -> Option<String> {
    const LEGACY_LABEL: &str = "com.aery.relay";

    let plist = dirs::home_dir()
        .unwrap_or_default()
        .join("Library/LaunchAgents")
        .join(format!("{LEGACY_LABEL}.plist"));
    if !plist.exists() {
        return None;
    }
    std::process::Command::new("launchctl")
        .args(["unload", "-w", &plist.to_string_lossy()])
        .output()
        .ok();
    std::fs::remove_file(&plist).ok();
    Some(format!("LaunchAgent '{LEGACY_LABEL}' removed"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn drop_legacy_autostart() -> Option<String> {
    const LEGACY_UNIT: &str = "aery-relay.service";

    let unit = dirs::config_dir()
        .unwrap_or_default()
        .join("systemd/user")
        .join(LEGACY_UNIT);
    if !unit.exists() {
        return None;
    }
    std::process::Command::new("systemctl")
        .args(["--user", "disable", "--now", LEGACY_UNIT])
        .output()
        .ok();
    std::fs::remove_file(&unit).ok();
    Some(format!("systemd user service '{LEGACY_UNIT}' removed"))
}

/// Drops the old Codex provider. Left alone, `model_provider = "aery"` keeps pointing Codex at a
/// provider entry the current binary never touches — and which `uninstall` would happily restore.
fn drop_legacy_codex_provider() -> Option<String> {
    let path = dirs::home_dir()
        .unwrap_or_default()
        .join(".codex")
        .join("config.toml");
    let mut doc = std::fs::read_to_string(&path)
        .ok()?
        .parse::<DocumentMut>()
        .ok()?;

    let had_provider = doc
        .get_mut("model_providers")
        .and_then(toml_edit::Item::as_table_like_mut)
        .is_some_and(|t| t.remove(LEGACY_CODEX_PROVIDER).is_some());
    // Only clear the selection if it pointed at us; another provider is the user's business.
    let was_selected =
        doc.get("model_provider").and_then(toml_edit::Item::as_str) == Some(LEGACY_CODEX_PROVIDER);
    if was_selected {
        doc.as_table_mut().remove("model_provider");
    }
    if !had_provider && !was_selected {
        return None;
    }
    // Don't leave an empty `model_providers` table behind.
    if doc
        .get("model_providers")
        .and_then(toml_edit::Item::as_table_like)
        .is_some_and(toml_edit::TableLike::is_empty)
    {
        doc.as_table_mut().remove("model_providers");
    }
    std::fs::write(&path, doc.to_string()).ok()?;
    Some(format!(
        "Codex provider '{LEGACY_CODEX_PROVIDER}' removed from {}",
        path.display()
    ))
}
