//! Point d'entrée du binaire. La logique vit dans la bibliothèque `aery_proxy` ; ici on ne fait
//! que router la commande : lancer le relais, le superviser, brancher les outils, ou gérer le
//! démarrage auto. Seul `run` a besoin du runtime async — le reste est synchrone.

use aery_proxy::cli::{Cli, Command, ServiceAction};
use aery_proxy::{config::Config, install, service, setup, supervisor, telemetry, AppState};
use clap::Parser;

fn main() -> anyhow::Result<()> {
    match Cli::parse().command.unwrap_or(Command::Run) {
        Command::Run => run_relay(),
        Command::Supervise => supervisor::run(),
        Command::Setup { key } => setup::run(key.as_deref()),
        Command::Install {
            tools,
            url,
            dry_run,
        } => install::run_install(&tools, &url, dry_run),
        Command::Uninstall { tools, dry_run } => install::run_uninstall(&tools, dry_run),
        Command::Status => install::print_status(),
        Command::Service { action } => match action {
            ServiceAction::Install { dry_run } => service::install(dry_run),
            ServiceAction::Uninstall { dry_run } => service::uninstall(dry_run),
            ServiceAction::Status => service::print_status(),
        },
    }
}

/// Lance le relais. Construit le runtime Tokio à la demande (les autres commandes n'en ont pas
/// besoin : inutile de payer un runtime pour `install` ou `status`).
fn run_relay() -> anyhow::Result<()> {
    telemetry::init();
    // L'état est construit DANS le runtime : l'ingestion démarre son worker via `tokio::spawn`,
    // qui exige un reactor actif. (Le construire avant `block_on` paniquerait au démarrage.)
    tokio::runtime::Runtime::new()?.block_on(async {
        let state = AppState::from_config(Config::load()?);
        match &state.ingest {
            Some(_) => tracing::info!("envoi au serveur : activé"),
            None => tracing::info!(
                "envoi au serveur : désactivé (AERY_INGEST_URL absent) — mesures loggées seulement"
            ),
        }
        aery_proxy::run(state).await
    })
}
