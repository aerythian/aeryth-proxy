//! Interface en ligne de commande (clap). `run` (défaut) lance le relais, `supervise` le lance
//! sous surveillance (relance auto), `install` / `uninstall` / `status` gèrent le branchement des
//! outils IA, et `service` le démarrage automatique à l'ouverture de session.

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "aery",
    version,
    about = "Relais Aery — mesure la consommation de tes outils IA"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Lance le relais (comportement par défaut).
    Run,
    /// Lance le relais sous supervision : le relance automatiquement s'il s'arrête ou se fige
    /// (c'est le mécanisme du démarrage auto). Tourne en avant-plan ; Ctrl+C arrête tout.
    Supervise,
    /// Installe tout en une commande depuis la clé du tableau de bord : écrit la config, branche
    /// les outils détectés, active le démarrage auto et lance le relais.
    Setup {
        /// La clé du tableau de bord (commence par `aery_`). Mieux : la passer sur l'entrée
        /// standard (`… | aery setup`) ou via `AERY_TOKEN` — un argument reste dans l'historique
        /// du shell et est visible des autres processus.
        key: Option<String>,
    },
    /// Branche tes outils IA sur le relais (sélection interactive si aucun `--tool`).
    Install {
        /// Outils à brancher, par id (ex. `--tool claude-code --tool codex`).
        #[arg(long = "tool")]
        tools: Vec<String>,
        /// URL du relais.
        #[arg(long, default_value = "http://127.0.0.1:8080")]
        url: String,
        /// Montrer les changements sans rien écrire.
        #[arg(long)]
        dry_run: bool,
    },
    /// Débranche tes outils du relais (tous les branchés si aucun `--tool`).
    Uninstall {
        /// Outils à débrancher, par id.
        #[arg(long = "tool")]
        tools: Vec<String>,
        /// Montrer les changements sans rien écrire.
        #[arg(long)]
        dry_run: bool,
    },
    /// Affiche les outils IA détectés et leur état de branchement.
    Status,
    /// Gère le démarrage automatique du relais (à l'ouverture de session).
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Subcommand)]
pub enum ServiceAction {
    /// Active le démarrage automatique.
    Install {
        /// Montrer la commande sans l'exécuter.
        #[arg(long)]
        dry_run: bool,
    },
    /// Désactive le démarrage automatique.
    Uninstall {
        /// Montrer la commande sans l'exécuter.
        #[arg(long)]
        dry_run: bool,
    },
    /// Affiche l'état du démarrage automatique.
    Status,
}
