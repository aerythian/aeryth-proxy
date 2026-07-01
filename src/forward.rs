//! Appel à la vraie IA. Responsabilité unique : l'entrée/sortie amont.
//! Il ne lit pas la conso et ne choisit pas le fournisseur (on lui donne l'URL).

use crate::error::RelayError;
use axum::extract::Request;
use axum::http::header::{ACCEPT_ENCODING, CONTENT_LENGTH, HOST, TRANSFER_ENCODING};
use bytes::Bytes;
use reqwest::Client;

/// Plafond du corps de requête lu en mémoire (anti-OOM). 8 Mo : large pour des prompts réels,
/// tout en bornant la mémoire qu'un client local peut faire allouer par requête.
const MAX_BODY: usize = 8 * 1024 * 1024;

pub async fn send(
    client: &Client,
    req: Request,
    url: &str,
) -> Result<reqwest::Response, RelayError> {
    let (parts, body) = req.into_parts();
    let body: Bytes = axum::body::to_bytes(body, MAX_BODY).await?;

    // On recopie les en-têtes du client, en retirant ceux qui ne doivent pas être
    // relayés (reqwest/Host se recalculent à partir de l'URL et du corps).
    let mut headers = parts.headers;
    headers.remove(HOST);
    headers.remove(CONTENT_LENGTH);
    headers.remove(TRANSFER_ENCODING);
    // On retire l'accept-encoding du client : reqwest gère alors lui-même la négociation
    // (features gzip/brotli/deflate) et DÉCOMPRESSE la réponse de façon transparente. Le lecteur
    // de conso lit donc du clair même si l'amont compresse, et reqwest retire content-encoding/
    // -length des en-têtes pour que la réponse renvoyée au client reste cohérente.
    headers.remove(ACCEPT_ENCODING);

    let resp = client
        .request(parts.method, url)
        .headers(headers)
        .body(body)
        .send()
        .await?;

    Ok(resp)
}
