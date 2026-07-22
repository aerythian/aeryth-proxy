//! Automatic relay startup at login — "service" style.
//!
//! Per-OS implementation (Strategy pattern): Scheduled Task (Windows), `LaunchAgent` (macOS),
//! systemd user service (Linux). Deliberately scoped to the **user** level (not SYSTEM):
//! the relay serves the user's local tools and reads THEIR config — it therefore needs to run
//! as them, at the start of their session.

use anyhow::Context;

#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

pub enum ServiceStatus {
    Installed,
    NotInstalled,
}

/// Manages auto-start registration for the current OS.
pub trait ServiceManager {
    /// Human-readable name of the mechanism used (Scheduled Task, `LaunchAgent`, systemd service…).
    fn mechanism(&self) -> &'static str;
    fn install(&self, dry_run: bool) -> anyhow::Result<String>;
    fn uninstall(&self, dry_run: bool) -> anyhow::Result<String>;
    fn status(&self) -> anyhow::Result<ServiceStatus>;
}

/// The manager suited to the current OS.
pub fn manager() -> Box<dyn ServiceManager> {
    #[cfg(windows)]
    {
        Box::new(windows::RunKey)
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(macos::LaunchAgent)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Box::new(linux::SystemdUser)
    }
}

// --- handlers invoked by the CLI ---

pub fn install(dry_run: bool) -> anyhow::Result<()> {
    let m = manager();
    let summary = m.install(dry_run)?;
    println!("{}{summary}", if dry_run { "[dry-run] " } else { "✓ " });
    if !dry_run {
        println!("The relay will start at login. To launch it now: aeryth run");
    }
    Ok(())
}

pub fn uninstall(dry_run: bool) -> anyhow::Result<()> {
    let summary = manager().uninstall(dry_run)?;
    println!("{}{summary}", if dry_run { "[dry-run] " } else { "✓ " });
    Ok(())
}

pub fn print_status() -> anyhow::Result<()> {
    let m = manager();
    match m.status()? {
        ServiceStatus::Installed => println!("Auto-start: ENABLED (via {})", m.mechanism()),
        ServiceStatus::NotInstalled => println!("Auto-start: disabled"),
    }
    Ok(())
}

// --- helpers shared by the OS implementations ---

/// Runs a system command; produces a readable error on failure.
pub(crate) fn run(cmd: &str, args: &[&str]) -> anyhow::Result<()> {
    let out = std::process::Command::new(cmd)
        .args(args)
        .output()
        .with_context(|| format!("running `{cmd}`"))?;
    if !out.status.success() {
        anyhow::bail!(
            "`{cmd}` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Path to the current executable (to register for startup).
pub(crate) fn current_exe() -> anyhow::Result<std::path::PathBuf> {
    std::env::current_exe().context("locating the relay executable")
}
