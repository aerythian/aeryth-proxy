//! L'orchestrateur. Responsabilité unique : enchaîner les étapes d'UNE requête.
//! Il ne parse rien, ne calcule rien. Le ROUTAGE est délégué au catalogue (Strategy + Registry),
//! la lecture de conso au lecteur du fournisseur (Factory Method), l'envoi à l'ingest.

use crate::error::RelayError;
use crate::AppState;
use axum::extract::{Request, State};
use axum::http::header::{HOST, USER_AGENT};
use axum::http::HeaderName;
use axum::response::Response;

pub async fn handle(State(state): State<AppState>, req: Request) -> Result<Response, RelayError> {
    let start = std::time::Instant::now();

    // Contexte de la mesure — à lire AVANT de consommer la requête.
    let app_source = header_str(&req, USER_AGENT);
    let host = header_str(&req, HOST).unwrap_or_default();
    let path = req
        .uri()
        .path_and_query()
        .map_or("/", axum::http::uri::PathAndQuery::as_str)
        .to_string();

    // 1. Router : quel fournisseur pour cette requête ? (catalogue = Registry de Strategies)
    // Aucun match → on REJETTE (jamais de forward aveugle d'une clé vers un amont inconnu).
    let Some(provider) = state.catalog.route(&host, &path) else {
        return Err(RelayError::Unroutable(format!("{host}{path}")));
    };
    let provider_id = provider.id();
    let url = provider.upstream_url(&path);
    let upstream_host = host_of(provider.upstream_base());
    let parser = provider.new_parser(); // le lecteur de conso propre au fournisseur

    // 2. Transmettre à la vraie IA et récupérer la réponse en flux.
    let upstream = crate::forward::send(&state.client, req, &url).await?;
    // Latence = requête → réponse de l'amont reçue (le temps de l'IA), capturée ICI et non à la
    // fin du flux : sinon on mesurerait la durée totale de génération (∝ taille de la sortie).
    let latency_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);

    // 3. À la fin du flux : logger la mesure, et l'envoyer au serveur si c'est configuré.
    let ingest = state.ingest.clone();
    let on_usage: Box<dyn FnOnce(crate::usage::Usage) + Send> = Box::new(move |u| {
        tracing::info!(
            provider = provider_id,
            model = u.model.as_deref().unwrap_or("?"),
            tokens_in = u.tokens_in.unwrap_or(0),
            tokens_out = u.tokens_out.unwrap_or(0),
            cache_read = u.cache_read.unwrap_or(0),
            "conso mesurée"
        );
        if let Some(ing) = ingest {
            let event =
                crate::event::UsageEvent::from_usage(u, upstream_host, app_source, latency_ms);
            ing.send(event);
        }
    });

    // 4. Renvoyer la réponse au client en lisant la conso au passage.
    Ok(crate::tee::relay_stream(upstream, parser, on_usage))
}

/// Lit un en-tête en `String` (None si absent ou non-ASCII).
fn header_str(req: &Request, name: HeaderName) -> Option<String> {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// Extrait l'hôte d'une URL (ex. "<https://api.anthropic.com>" → "api.anthropic.com").
fn host_of(url: &str) -> String {
    url.trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .to_string()
}
