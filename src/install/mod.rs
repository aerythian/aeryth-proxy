//! Installation : brancher les outils IA de la machine sur le relais.
//!
//! Même principe que le catalogue de providers (Strategy + Registry) : un adaptateur par outil,
//! qui sait se détecter, dire s'il est branché, et (dé)brancher de façon réversible. Ajouter un
//! outil = un fichier + une ligne à `all_tools()`. La réversibilité passe par `state`.

pub mod claude_code;
pub mod codex;
mod state;

use std::path::Path;

use dialoguer::MultiSelect;
use serde_json::Value;

/// État de branchement d'un outil.
pub enum Wired {
    /// Branché sur cette URL.
    On(String),
    /// Pas branché.
    Off,
}

/// Résumé lisible d'une action (pour l'affichage et le `--dry-run`).
pub struct Change {
    pub summary: String,
}

/// Un outil IA installable. Chaque adaptateur connaît les détails de SON outil (et de l'OS).
pub trait Tool: Send + Sync {
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// L'outil est-il présent sur cette machine ?
    fn detect(&self) -> bool;
    /// Pointe-t-il déjà sur un relais ?
    fn wired(&self) -> Wired;
    /// Brancher sur `relay_url`. `dry_run` : ne rien écrire, seulement décrire.
    fn install(&self, relay_url: &str, dry_run: bool) -> anyhow::Result<Change>;
    /// Débrancher et restaurer l'état précédent.
    fn uninstall(&self, dry_run: bool) -> anyhow::Result<Change>;
}

/// Les outils connus, instanciés pour la machine courante.
pub fn all_tools() -> Vec<Box<dyn Tool>> {
    let home = dirs::home_dir().unwrap_or_default();
    vec![
        Box::new(claude_code::ClaudeCode::new(home.clone())),
        Box::new(codex::Codex::new(home)),
    ]
}

/// `aery status` : liste les outils détectés et leur état de branchement.
pub fn print_status() -> anyhow::Result<()> {
    println!("Outils IA sur cette machine :\n");
    for t in all_tools() {
        if !t.detect() {
            println!("  • {:<13} — absent", t.name());
            continue;
        }
        let state = match t.wired() {
            Wired::On(url) => format!("branché → {url}"),
            Wired::Off => "détecté, non branché".to_string(),
        };
        println!("  • {:<13} {state}", t.name());
    }
    Ok(())
}

/// `aery install` : branche les outils choisis (sélection interactive si aucun `--tool`).
pub fn run_install(selected: &[String], relay_url: &str, dry_run: bool) -> anyhow::Result<()> {
    anyhow::ensure!(
        crate::config::is_tls_safe(relay_url),
        "URL de relais refusée : {relay_url} — attendu http://127.0.0.1:… (loopback) ou https://… (sinon la clé API et les prompts des outils partiraient en clair vers cet hôte)."
    );
    let tools = all_tools();
    let detected: Vec<&dyn Tool> = tools.iter().filter(|t| t.detect()).map(|b| &**b).collect();
    if detected.is_empty() {
        println!("Aucun outil IA détecté sur cette machine.");
        return Ok(());
    }

    let chosen = choose(&detected, selected)?;
    if chosen.is_empty() {
        println!("Rien de sélectionné.");
        return Ok(());
    }

    for t in chosen {
        let change = t.install(relay_url, dry_run)?;
        println!("{}{} : {}", marker(dry_run), t.name(), change.summary);
    }
    if !dry_run {
        println!("\nTerminé. Lance tes outils normalement — la conso remonte au tableau de bord.");
        println!("Pour annuler : aery uninstall");
    }
    Ok(())
}

/// Branche TOUS les outils détectés, sans sélection interactive (pour `aery setup`).
pub fn wire_all_detected(relay_url: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        crate::config::is_tls_safe(relay_url),
        "URL de relais refusée : {relay_url} — attendu http://127.0.0.1:… (loopback) ou https://…."
    );
    let tools = all_tools();
    let detected: Vec<&dyn Tool> = tools.iter().filter(|t| t.detect()).map(|b| &**b).collect();
    if detected.is_empty() {
        println!("Aucun outil IA détecté — le relais tournera, mais rien n'est branché dessus.");
        return Ok(());
    }
    for t in detected {
        let change = t.install(relay_url, false)?;
        println!("✓ {} : {}", t.name(), change.summary);
    }
    Ok(())
}

/// `aery uninstall` : débranche les outils choisis (tous les branchés si aucun `--tool`).
pub fn run_uninstall(selected: &[String], dry_run: bool) -> anyhow::Result<()> {
    let tools = all_tools();
    let wired: Vec<&dyn Tool> = tools
        .iter()
        .filter(|t| matches!(t.wired(), Wired::On(_)))
        .map(|b| &**b)
        .collect();
    if wired.is_empty() {
        println!("Aucun outil n'est branché sur le relais.");
        return Ok(());
    }
    let chosen: Vec<&dyn Tool> = if selected.is_empty() {
        wired
    } else {
        wired
            .into_iter()
            .filter(|t| selected.iter().any(|s| s == t.id()))
            .collect()
    };
    for t in chosen {
        let change = t.uninstall(dry_run)?;
        println!("{}{} : {}", marker(dry_run), t.name(), change.summary);
    }
    Ok(())
}

/// Choix des outils : `--tool` fournis, sinon cases à cocher interactives.
fn choose<'a>(detected: &[&'a dyn Tool], selected: &[String]) -> anyhow::Result<Vec<&'a dyn Tool>> {
    if !selected.is_empty() {
        return Ok(detected
            .iter()
            .filter(|t| selected.iter().any(|s| s == t.id()))
            .copied()
            .collect());
    }
    let labels: Vec<&str> = detected.iter().map(|t| t.name()).collect();
    let picks = MultiSelect::new()
        .with_prompt("Outils à brancher sur le relais (espace = cocher, entrée = valider)")
        .items(&labels)
        .interact()?;
    Ok(picks.into_iter().map(|i| detected[i]).collect())
}

fn marker(dry_run: bool) -> &'static str {
    if dry_run {
        "[dry-run] "
    } else {
        "✓ "
    }
}

// --- helpers partagés par les adaptateurs ---

/// Cherche un exécutable dans le PATH (avec les extensions Windows).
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

/// Écrit un JSON pretty (en créant les dossiers parents).
pub(crate) fn write_json(path: &Path, value: &Value) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(value)?)?;
    Ok(())
}
