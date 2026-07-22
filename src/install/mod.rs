//! Installation: wiring the machine's AI tools up to the relay.
//!
//! Same principle as the provider catalog (Strategy + Registry): one adapter per tool, each
//! able to detect itself, report whether it's wired, and wire/unwire itself reversibly. Adding
//! a tool = one file + one line in `all_tools()`. Reversibility is handled by `state`.

pub mod claude_code;
pub mod codex;
mod state;

use std::path::Path;

use dialoguer::MultiSelect;
use serde_json::Value;

/// Wiring state of a tool.
pub enum Wired {
    /// Wired to this URL.
    On(String),
    /// Not wired.
    Off,
}

/// Human-readable summary of an action (for display and `--dry-run`).
pub struct Change {
    pub summary: String,
}

/// An installable AI tool. Each adapter knows the details of ITS tool (and of the OS).
pub trait Tool: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// Is the tool present on this machine?
    fn detect(&self) -> bool;
    /// Is it already pointed at a relay?
    fn wired(&self) -> Wired;
    /// Wire it to `relay_url`. `dry_run`: write nothing, just describe.
    fn install(&self, relay_url: &str, dry_run: bool) -> anyhow::Result<Change>;
    /// Unwire it and restore the previous state.
    fn uninstall(&self, dry_run: bool) -> anyhow::Result<Change>;
}

/// Where the reversibility record lives for the current user.
pub(crate) fn state_path() -> std::path::PathBuf {
    state::path(&dirs::home_dir().unwrap_or_default())
}

/// The known tools, instantiated for the current machine.
pub fn all_tools() -> Vec<Box<dyn Tool>> {
    let home = dirs::home_dir().unwrap_or_default();
    vec![
        Box::new(claude_code::ClaudeCode::new(home.clone())),
        Box::new(codex::Codex::new(home)),
    ]
}

/// `aeryth status`: lists the detected tools and their wiring state.
pub fn print_status() -> anyhow::Result<()> {
    println!("AI tools on this machine:\n");
    for t in all_tools() {
        if !t.detect() {
            println!("  • {:<13} — not found", t.name());
            continue;
        }
        let state = match t.wired() {
            Wired::On(url) => format!("wired → {url}"),
            Wired::Off => "detected, not wired".to_string(),
        };
        println!("  • {:<13} {state}", t.name());
    }
    Ok(())
}

/// Rejects a relay URL that would carry the API key and the tool's prompts in plaintext to
/// another host. Guards every entry point that writes a URL into a tool's config.
fn check_relay_url(relay_url: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        crate::config::is_tls_safe(relay_url),
        "Relay URL rejected: {relay_url} — expected http://127.0.0.1:… (loopback) or https://… (otherwise the API key and tool prompts would travel to this host in plaintext)."
    );
    Ok(())
}

/// The adapters whose tool is actually present on this machine.
fn detected(tools: &[Box<dyn Tool>]) -> Vec<&dyn Tool> {
    tools.iter().filter(|t| t.detect()).map(|b| &**b).collect()
}

/// Narrows a list to the `--tool` ids given, or leaves it whole when none were.
fn by_ids<'a>(tools: Vec<&'a dyn Tool>, selected: &[String]) -> Vec<&'a dyn Tool> {
    if selected.is_empty() {
        return tools;
    }
    tools
        .into_iter()
        .filter(|t| selected.iter().any(|s| s == t.id()))
        .collect()
}

/// `aeryth install`: wires the chosen tools (interactive selection if no `--tool`).
pub fn run_install(selected: &[String], relay_url: &str, dry_run: bool) -> anyhow::Result<()> {
    check_relay_url(relay_url)?;
    if !dry_run {
        crate::migrate::from_legacy_install();
    }
    let tools = all_tools();
    let present = detected(&tools);
    if present.is_empty() {
        println!("No AI tools detected on this machine.");
        return Ok(());
    }

    let chosen = choose(&present, selected)?;
    if chosen.is_empty() {
        println!("Nothing selected.");
        return Ok(());
    }

    for t in chosen {
        let change = t.install(relay_url, dry_run)?;
        println!(
            "{}{} : {}",
            crate::marker(dry_run),
            t.name(),
            change.summary
        );
    }
    if !dry_run {
        println!("\nDone. Launch your tools as usual — usage will show up on the dashboard.");
        println!("To undo: aeryth uninstall");
    }
    Ok(())
}

/// Wires ALL detected tools, without interactive selection (for `aeryth setup`).
pub fn wire_all_detected(relay_url: &str) -> anyhow::Result<()> {
    check_relay_url(relay_url)?;
    let tools = all_tools();
    let present = detected(&tools);
    if present.is_empty() {
        println!("No AI tools detected — the relay will run, but nothing is wired to it.");
        return Ok(());
    }
    for t in present {
        let change = t.install(relay_url, false)?;
        println!("{}{} : {}", crate::marker(false), t.name(), change.summary);
    }
    Ok(())
}

/// `aeryth uninstall`: unwires the chosen tools (all wired ones if no `--tool`).
pub fn run_uninstall(selected: &[String], dry_run: bool) -> anyhow::Result<()> {
    let tools = all_tools();
    let wired: Vec<&dyn Tool> = tools
        .iter()
        .filter(|t| matches!(t.wired(), Wired::On(_)))
        .map(|b| &**b)
        .collect();
    if wired.is_empty() {
        println!("No tool is wired to the relay.");
        return Ok(());
    }
    for t in by_ids(wired, selected) {
        let change = t.uninstall(dry_run)?;
        println!(
            "{}{} : {}",
            crate::marker(dry_run),
            t.name(),
            change.summary
        );
    }
    Ok(())
}

/// Tool selection: uses `--tool` values if provided, otherwise interactive checkboxes.
fn choose<'a>(detected: &[&'a dyn Tool], selected: &[String]) -> anyhow::Result<Vec<&'a dyn Tool>> {
    if !selected.is_empty() {
        return Ok(by_ids(detected.to_vec(), selected));
    }
    let labels: Vec<&str> = detected.iter().map(|t| t.name()).collect();
    let picks = MultiSelect::new()
        .with_prompt("Tools to wire to the relay (space = toggle, enter = confirm)")
        .items(&labels)
        .interact()?;
    Ok(picks.into_iter().map(|i| detected[i]).collect())
}

// --- helpers shared by the adapters ---

/// Looks for an executable in PATH (including Windows extensions).
pub(crate) fn which(bin: &str) -> bool {
    let exts: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd"]
    } else {
        &[""]
    };
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        exts.iter()
            .any(|ext| dir.join(format!("{bin}{ext}")).is_file())
    })
}

/// Writes pretty-printed JSON (creating parent directories as needed).
pub(crate) fn write_json(path: &Path, value: &Value) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(value)?)?;
    Ok(())
}
