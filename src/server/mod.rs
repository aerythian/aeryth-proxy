//! Le serveur HTTP. Responsabilité unique : tenir le port, router vers le handler, et s'arrêter
//! proprement. La construction du routeur est séparée de l'écoute (`build_router`) pour être
//! testable hors-réseau (cf. `tests/`).

pub mod handler;

use crate::AppState;
use axum::Router;

/// Construit le routeur de l'application, sans ouvrir de socket. Utilisé par `run` et les tests.
pub fn build_router(state: AppState) -> Router {
    // `fallback` : toute requête, quel que soit le chemin, passe par le handler.
    Router::new().fallback(handler::handle).with_state(state)
}

/// Démarre l'écoute et sert jusqu'au signal d'arrêt (Ctrl+C), puis rend la main proprement.
pub async fn run(state: AppState) -> anyhow::Result<()> {
    let addr = format!("127.0.0.1:{}", state.config.port);
    let upstream = state.config.upstream.clone();
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("relais à l'écoute sur http://{addr}  →  {upstream}");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    tracing::info!("arrêt propre du relais");
    Ok(())
}

/// Attend Ctrl+C pour déclencher l'arrêt gracieux (les requêtes en cours se terminent).
async fn shutdown_signal() {
    if tokio::signal::ctrl_c().await.is_ok() {
        tracing::info!("Ctrl+C reçu — arrêt en cours");
    }
}
