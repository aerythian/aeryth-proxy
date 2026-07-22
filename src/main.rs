//! Binary entry point. The logic lives in the `aeryth_proxy` library; this file only routes
//! commands: launching the relay, supervising it, wiring up tools, or managing autostart.
//! Only `run` needs the async runtime — everything else is synchronous.

use aeryth_proxy::cli::{Cli, Command, ServiceAction};
use aeryth_proxy::{config::Config, install, service, setup, supervisor, telemetry, AppState};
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

/// Launches the relay. Builds the Tokio runtime on demand (the other commands don't need
/// one: no point paying for a runtime just for `install` or `status`).
fn run_relay() -> anyhow::Result<()> {
    telemetry::init();
    // The state is built INSIDE the runtime: ingestion starts its worker via `tokio::spawn`,
    // which requires an active reactor. (Building it before `block_on` would panic at startup.)
    tokio::runtime::Runtime::new()?.block_on(async {
        let state = AppState::from_config(Config::load()?);
        match &state.ingest {
            Some(_) => tracing::info!("server reporting: enabled"),
            None => tracing::info!(
                "server reporting: disabled (AERYTH_INGEST_URL not set) — metrics logged only"
            ),
        }
        aeryth_proxy::run(state).await
    })
}
