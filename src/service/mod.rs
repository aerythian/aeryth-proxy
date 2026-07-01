//! Démarrage automatique du relais à l'ouverture de session — façon « service ».
//!
//! Implémentation par OS (Strategy) : tâche planifiée (Windows), `LaunchAgent` (macOS),
//! service utilisateur systemd (Linux). Volontairement au niveau **utilisateur** (pas SYSTEM) :
//! le relais sert les outils locaux de l'utilisateur et lit SA config — il doit donc tourner
//! en son nom, à l'ouverture de sa session.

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

/// Gère l'enregistrement du démarrage auto pour l'OS courant.
pub trait ServiceManager {
    /// Nom humain du mécanisme utilisé (tâche planifiée, `LaunchAgent`, service systemd…).
    fn mechanism(&self) -> &'static str;
    fn install(&self, dry_run: bool) -> anyhow::Result<String>;
    fn uninstall(&self, dry_run: bool) -> anyhow::Result<String>;
    fn status(&self) -> anyhow::Result<ServiceStatus>;
}

/// Le gestionnaire adapté à l'OS courant.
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

// --- handlers appelés par le CLI ---

pub fn install(dry_run: bool) -> anyhow::Result<()> {
    let m = manager();
    let summary = m.install(dry_run)?;
    println!("{}{summary}", if dry_run { "[dry-run] " } else { "✓ " });
    if !dry_run {
        println!(
            "Le relais démarrera à l'ouverture de session. Pour le lancer maintenant : aery run"
        );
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
        ServiceStatus::Installed => println!("Démarrage auto : ACTIVÉ (via {})", m.mechanism()),
        ServiceStatus::NotInstalled => println!("Démarrage auto : désactivé"),
    }
    Ok(())
}

// --- helpers partagés par les implémentations OS ---

/// Exécute une commande système ; erreur lisible en cas d'échec.
pub(crate) fn run(cmd: &str, args: &[&str]) -> anyhow::Result<()> {
    let out = std::process::Command::new(cmd)
        .args(args)
        .output()
        .with_context(|| format!("exécution de `{cmd}`"))?;
    if !out.status.success() {
        anyhow::bail!(
            "`{cmd}` a échoué : {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Chemin de l'exécutable courant (à enregistrer au démarrage).
pub(crate) fn current_exe() -> anyhow::Result<std::path::PathBuf> {
    std::env::current_exe().context("localisation de l'exécutable du relais")
}
