//! Les erreurs du relais. Invariant : on ne plante jamais le serveur (fail-open).
//! Une erreur interne devient une réponse propre ; le serveur, lui, continue de tourner.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

#[derive(thiserror::Error, Debug)]
pub enum RelayError {
    #[error("amont injoignable : {0}")]
    Upstream(#[from] reqwest::Error),
    #[error("corps de requête illisible : {0}")]
    Body(#[from] axum::Error),
    #[error("requête non routable (aucun fournisseur connu) : {0}")]
    Unroutable(String),
}

impl IntoResponse for RelayError {
    fn into_response(self) -> Response {
        tracing::warn!("erreur relais : {self}");
        // Amont injoignable / corps illisible = 502 ; requête non reconnue = 404 (on n'a pas
        // d'amont à qui parler, on ne forwarde donc rien).
        let status = match &self {
            RelayError::Unroutable(_) => StatusCode::NOT_FOUND,
            RelayError::Upstream(_) | RelayError::Body(_) => StatusCode::BAD_GATEWAY,
        };
        (status, format!("relais : {self}")).into_response()
    }
}
