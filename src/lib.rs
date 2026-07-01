//! Aery — le relais OSS (bibliothèque).
//!
//! Toute la logique vit ici ; le binaire `main.rs` n'est qu'un point d'entrée. Ce découpage
//! lib/bin est le layout Rust standard : il rend la logique testable de bout en bout (voir
//! `tests/`) et garde un point d'entrée minimal. Conception : `docs/RELAY_DESIGN.md`.

#![forbid(unsafe_code)]
#![warn(clippy::pedantic)]
// Allows justifiés (lints de doc/style opinionnés, pas des problèmes de qualité) :
#![allow(clippy::missing_errors_doc)] // app, pas une lib publique : `# Errors` partout = bruit
#![allow(clippy::must_use_candidate)] // `#[must_use]` sur chaque getter = bruit ici

pub mod config;
pub mod error;
pub mod event;
pub mod forward;
pub mod ingest;
pub mod providers;
pub mod tee;
pub mod telemetry;
pub mod usage;

pub mod cli;
pub mod install;
pub mod service;
pub mod setup;
pub mod supervisor;

mod server;

pub use server::{build_router, run};

use std::sync::Arc;
use std::time::Duration;

/// État partagé, injecté dans le handler (composition root). Cloné par requête : tout est
/// derrière `Arc` ou bon marché à cloner (`reqwest::Client` partage son pool).
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<config::Config>,
    pub client: reqwest::Client,
    pub catalog: Arc<providers::catalog::Catalog>,
    pub ingest: Option<Arc<ingest::Ingest>>,
}

impl AppState {
    /// Assemble l'état depuis la config : client HTTP, catalogue de fournisseurs, ingestion.
    pub fn from_config(config: config::Config) -> Self {
        let config = Arc::new(config);
        let client = http_client();
        let catalog = Arc::new(providers::catalog::Catalog::from_config(&config));
        let ingest = ingest::Ingest::from_config(client.clone(), &config).map(Arc::new);
        Self {
            config,
            client,
            catalog,
            ingest,
        }
    }
}

/// Client HTTP amont, configuré pour un service (timeouts, identité, pool) — plutôt que les
/// défauts nus de `Client::new()`.
fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        // Coupe une réponse amont INACTIVE (slowloris : en-têtes envoyés puis plus rien) sans
        // casser un long SSE qui émet régulièrement. Sans ça, une connexion gelée immobilise une
        // tâche + un FD indéfiniment.
        .read_timeout(Duration::from_secs(45))
        .pool_idle_timeout(Duration::from_secs(90))
        // Borne les connexions sortantes oisives gardées par hôte (anti-amplification/épuisement).
        .pool_max_idle_per_host(8)
        .user_agent(concat!("aery-relay/", env!("CARGO_PKG_VERSION")))
        // Sécurité : ne JAMAIS suivre une redirection nous-mêmes. reqwest ne retire que
        // Authorization/Cookie sur un saut cross-host, PAS `x-api-key` (l'auth d'Anthropic) :
        // un 3xx hostile rejouerait la requête — clé API en clair — vers un autre hôte. On
        // relaie la réponse 3xx telle quelle au client, qui décidera.
        .redirect(reqwest::redirect::Policy::none())
        // Décompression transparente : l'amont (ou un CDN) peut renvoyer du gzip/brotli/deflate.
        // reqwest décode alors le corps et retire content-encoding/-length — le lecteur de conso
        // lit toujours du clair, et le client reçoit une réponse cohérente. Sans ça, une réponse
        // compressée passerait en octets bruts au parser → mesure silencieusement perdue.
        .gzip(true)
        .brotli(true)
        .deflate(true)
        .build()
        .expect("construction du client HTTP")
}
