//! The HTTP server. Single responsibility: own the port, route to the handler, and shut down
//! cleanly. Router construction is kept separate from listening (`build_router`) so it can be
//! tested without touching the network (see `tests/`).

pub mod handler;

use crate::AppState;
use axum::Router;

/// Builds the application router without opening a socket. Used by `run` and by the tests.
pub fn build_router(state: AppState) -> Router {
    // `fallback`: every request, regardless of path, goes through the handler.
    Router::new().fallback(handler::handle).with_state(state)
}

/// Starts listening and serves until the shutdown signal (Ctrl+C), then returns cleanly.
pub async fn run(state: AppState) -> anyhow::Result<()> {
    let addr = format!("127.0.0.1:{}", state.config.port);
    let upstream = state.config.upstream.clone();
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("relay listening on http://{addr}  →  {upstream}");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    tracing::info!("relay shut down cleanly");
    Ok(())
}

/// Waits for Ctrl+C to trigger graceful shutdown (in-flight requests are allowed to finish).
async fn shutdown_signal() {
    if tokio::signal::ctrl_c().await.is_ok() {
        tracing::info!("Ctrl+C received — shutting down");
    }
}
