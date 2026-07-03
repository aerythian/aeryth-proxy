//! The orchestrator. Single responsibility: chain together the steps of ONE request.
//! It doesn't parse anything, doesn't compute anything. ROUTING is delegated to the catalog
//! (Strategy + Registry), usage parsing to the provider's parser (Factory Method), and
//! delivery to the ingest client.

use crate::error::RelayError;
use crate::AppState;
use axum::extract::{Request, State};
use axum::http::header::{HOST, USER_AGENT};
use axum::http::HeaderName;
use axum::response::Response;

pub async fn handle(State(state): State<AppState>, req: Request) -> Result<Response, RelayError> {
    let start = std::time::Instant::now();

    // Measurement context — must be read BEFORE the request body is consumed.
    let app_source = header_str(&req, USER_AGENT);
    let host = header_str(&req, HOST).unwrap_or_default();
    let path = req
        .uri()
        .path_and_query()
        .map_or("/", axum::http::uri::PathAndQuery::as_str)
        .to_string();

    // 1. Route: which provider handles this request? (catalog = Registry of Strategies)
    // No match → REJECT (never blindly forward a key to an unknown upstream).
    let Some(provider) = state.catalog.route(&host, &path) else {
        return Err(RelayError::Unroutable(format!("{host}{path}")));
    };
    let provider_id = provider.id();
    let url = provider.upstream_url(&path);
    let upstream_host = host_of(provider.upstream_base());
    let parser = provider.new_parser(); // the usage parser specific to this provider

    // 2. Forward to the actual AI provider and get the response as a stream.
    let upstream = crate::forward::send(&state.client, req, &url).await?;
    // Latency = request → upstream response received (the AI's think time), captured HERE and
    // not at the end of the stream: otherwise we'd be measuring total generation time
    // (proportional to output size).
    let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

    // 3. At the end of the stream: log the measurement, and send it to the server if configured.
    let ingest = state.ingest.clone();
    let on_usage: Box<dyn FnOnce(crate::usage::Usage) + Send> = Box::new(move |u| {
        tracing::info!(
            provider = provider_id,
            model = u.model.as_deref().unwrap_or("?"),
            tokens_in = u.tokens_in.unwrap_or(0),
            tokens_out = u.tokens_out.unwrap_or(0),
            cache_read = u.cache_read.unwrap_or(0),
            "usage measured"
        );
        if let Some(ing) = ingest {
            let event =
                crate::event::UsageEvent::from_usage(u, upstream_host, app_source, latency_ms);
            ing.send(event);
        }
    });

    // 4. Return the response to the client while reading usage off the stream as it passes.
    Ok(crate::tee::relay_stream(upstream, parser, on_usage))
}

/// Reads a header as a `String` (None if absent or non-ASCII).
fn header_str(req: &Request, name: HeaderName) -> Option<String> {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// Extracts the host from a URL (e.g. "<https://api.anthropic.com>" → "api.anthropic.com").
fn host_of(url: &str) -> String {
    url.trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .to_string()
}
