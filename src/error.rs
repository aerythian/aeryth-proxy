//! Relay error types. Invariant: the server never crashes (fail-open).
//! An internal error is turned into a clean response; the server itself keeps running.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

#[derive(thiserror::Error, Debug)]
pub enum RelayError {
    #[error("upstream unreachable: {0}")]
    Upstream(#[from] reqwest::Error),
    #[error("unreadable request body: {0}")]
    Body(#[from] axum::Error),
    #[error("request could not be routed (no known provider): {0}")]
    Unroutable(String),
}

impl IntoResponse for RelayError {
    fn into_response(self) -> Response {
        tracing::warn!("relay error: {self}");
        // Unreachable upstream / unreadable body = 502; unrecognized request = 404 (there's no
        // upstream to talk to, so nothing gets forwarded).
        let status = match &self {
            RelayError::Unroutable(_) => StatusCode::NOT_FOUND,
            RelayError::Upstream(_) | RelayError::Body(_) => StatusCode::BAD_GATEWAY,
        };
        (status, format!("relay: {self}")).into_response()
    }
}
