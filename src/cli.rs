//! Command-line interface (clap). `run` (default) starts the relay, `supervise` runs it
//! under supervision (auto-restart), `install` / `uninstall` / `status` manage connecting
//! AI tools to the relay, and `service` manages auto-start at login.

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "aeryth",
    version,
    about = "Aeryth relay — measures the usage of your AI tools"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Starts the relay (default behavior).
    Run,
    /// Starts the relay under supervision: automatically restarts it if it stops or hangs
    /// (this is the mechanism behind auto-start). Runs in the foreground; Ctrl+C stops everything.
    Supervise,
    /// Installs everything in one command using the dashboard key: writes the config, connects
    /// detected tools, enables auto-start, and starts the relay.
    Setup {
        /// The dashboard key (starts with `aeryth_`). Prefer passing it via
        /// standard input (`… | aeryth setup`) or the `AERYTH_TOKEN` env var — a plain argument stays
        /// in shell history and is visible to other processes.
        key: Option<String>,
    },
    /// Connects your AI tools to the relay (interactive selection if no `--tool` is given).
    Install {
        /// Tools to connect, by id (e.g. `--tool claude-code --tool codex`).
        #[arg(long = "tool")]
        tools: Vec<String>,
        /// Relay URL.
        #[arg(long, default_value = "http://127.0.0.1:8080")]
        url: String,
        /// Show the changes without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Disconnects your tools from the relay (all connected tools if no `--tool` is given).
    Uninstall {
        /// Tools to disconnect, by id.
        #[arg(long = "tool")]
        tools: Vec<String>,
        /// Show the changes without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Shows detected AI tools and their connection status.
    Status,
    /// Manages the relay's auto-start behavior (at login).
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Subcommand)]
pub enum ServiceAction {
    /// Enables auto-start.
    Install {
        /// Show the command without running it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Disables auto-start.
    Uninstall {
        /// Show the command without running it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Shows the auto-start status.
    Status,
}
