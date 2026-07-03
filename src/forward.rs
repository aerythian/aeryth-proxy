//! Calls out to the actual AI provider. Single responsibility: upstream I/O.
//! It does not read consumption data and does not choose the provider (the URL is given to it).

use crate::error::RelayError;
use axum::extract::Request;
use axum::http::header::{ACCEPT_ENCODING, CONTENT_LENGTH, HOST, TRANSFER_ENCODING};
use bytes::Bytes;
use reqwest::Client;

/// Cap on the request body read into memory (anti-OOM). 8 MB: generous for real prompts,
/// while still bounding how much memory a local client can force to be allocated per request.
const MAX_BODY: usize = 8 * 1024 * 1024;

pub async fn send(
    client: &Client,
    req: Request,
    url: &str,
) -> Result<reqwest::Response, RelayError> {
    let (parts, body) = req.into_parts();
    let body: Bytes = axum::body::to_bytes(body, MAX_BODY).await?;

    // Copy over the client's headers, stripping the ones that must not be
    // forwarded (reqwest/Host are recomputed from the URL and the body).
    let mut headers = parts.headers;
    headers.remove(HOST);
    headers.remove(CONTENT_LENGTH);
    headers.remove(TRANSFER_ENCODING);
    // Strip the client's accept-encoding: reqwest then handles negotiation itself
    // (gzip/brotli/deflate features) and transparently DECOMPRESSES the response. The
    // consumption reader thus always sees plaintext even when upstream compresses, and reqwest
    // strips the content-encoding/-length headers so the response returned to the client stays consistent.
    headers.remove(ACCEPT_ENCODING);

    let resp = client
        .request(parts.method, url)
        .headers(headers)
        .body(body)
        .send()
        .await?;

    Ok(resp)
}
