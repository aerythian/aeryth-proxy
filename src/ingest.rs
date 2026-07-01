//! Envoi des mesures au serveur. Responsabilité unique : livrer les events SANS jamais
//! bloquer le chemin de la réponse.
//!
//! **Pattern producteur-consommateur.** Le handler (producteur) dépose les events dans une
//! file BORNÉE ; un worker dédié (consommateur) les livre au serveur. Sous charge, la mémoire
//! et le nombre de tâches restent bornés (≠ un `spawn` par event), et une file pleine fait
//! simplement tomber la mesure (fail-open) au lieu de gonfler indéfiniment.

use crate::config::Config;
use crate::event::UsageEvent;
use std::time::Duration;
use tokio::sync::mpsc;

/// Délai max d'un envoi : on ne s'éternise pas, la mesure n'est pas critique.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Capacité de la file : au-delà, on abandonne les mesures (backpressure, fail-open).
const QUEUE_CAPACITY: usize = 1024;

pub struct Ingest {
    tx: mpsc::Sender<UsageEvent>,
}

impl Ingest {
    /// `None` si l'envoi n'est pas configuré : le relais se contente alors de logger.
    /// Démarre le worker consommateur en tâche de fond.
    pub fn from_config(client: reqwest::Client, config: &Config) -> Option<Self> {
        let url = config.ingest_url.clone()?;
        let secret = config.ingest_key.clone().unwrap_or_default();
        let (tx, rx) = mpsc::channel::<UsageEvent>(QUEUE_CAPACITY);
        tokio::spawn(worker(client, url, secret, rx));
        Some(Self { tx })
    }

    /// Producteur : dépose l'event dans la file sans bloquer. File pleine ou worker mort
    /// → on abandonne la mesure (jamais d'impact sur la réponse au client).
    pub fn send(&self, event: UsageEvent) {
        if let Err(err) = self.tx.try_send(event) {
            tracing::warn!("file d'ingestion saturée — mesure abandonnée ({err})");
        }
    }
}

/// Consommateur : draine la file et livre au serveur, une mesure à la fois.
/// (Pour plus de débit : passer à un petit pool de workers — extension simple.)
async fn worker(
    client: reqwest::Client,
    url: String,
    secret: String,
    mut rx: mpsc::Receiver<UsageEvent>,
) {
    while let Some(event) = rx.recv().await {
        deliver(&client, &url, &secret, &event).await;
    }
}

/// L'envoi réel, isolé pour être testable. `true` si le serveur a accepté.
async fn deliver(client: &reqwest::Client, url: &str, secret: &str, event: &UsageEvent) -> bool {
    let res = client
        .post(url)
        .bearer_auth(secret)
        .timeout(TIMEOUT)
        .json(event)
        .send()
        .await;
    match res {
        Ok(r) if r.status().is_success() => true,
        Ok(r) => {
            tracing::warn!(status = %r.status(), "ingest refusé par le serveur (on abandonne)");
            false
        }
        Err(e) => {
            tracing::warn!(error = %e, "ingest échoué (on abandonne, fail-open)");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::Usage;
    use axum::extract::{Path, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    type Captured = Arc<Mutex<Option<(String, String, String, Value)>>>;

    /// Démarre un faux serveur d'ingestion qui enregistre le dernier event reçu.
    async fn spawn_capturing_server() -> (String, Captured) {
        let captured: Captured = Arc::new(Mutex::new(None));
        let app = Router::new()
            .route(
                "/v1/w/:ws/:key/events",
                post(
                    |Path((ws, key)): Path<(String, String)>,
                     headers: HeaderMap,
                     State(st): State<Captured>,
                     Json(body): Json<Value>| async move {
                        let auth = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        *st.lock().unwrap() = Some((ws, key, auth, body));
                        StatusCode::OK
                    },
                ),
            )
            .with_state(captured.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (format!("http://{addr}"), captured)
    }

    fn sample_event() -> UsageEvent {
        let usage = Usage {
            provider: Some("anthropic".into()),
            model: Some("claude-3-5-sonnet".into()),
            tokens_in: Some(25),
            tokens_out: Some(15),
            cache_creation: Some(0),
            cache_read: Some(4),
        };
        UsageEvent::from_usage(
            usage,
            "api.anthropic.com".into(),
            Some("ClaudeCode".into()),
            42,
        )
    }

    #[tokio::test]
    async fn deliver_envoie_l_event_au_bon_endroit() {
        let (base, captured) = spawn_capturing_server().await;
        let client = reqwest::Client::new();
        let url = format!("{base}/v1/w/ws_42/key_7/events");

        let ok = deliver(&client, &url, "secret123", &sample_event()).await;

        assert!(ok, "le serveur doit accepter");
        let (ws, key, auth, body) = captured.lock().unwrap().clone().expect("event reçu");
        assert_eq!(ws, "ws_42");
        assert_eq!(key, "key_7");
        assert_eq!(auth, "Bearer secret123");
        assert_eq!(body.get("tokensIn").and_then(Value::as_u64), Some(25));
        assert_eq!(body.get("cacheRead").and_then(Value::as_u64), Some(4));
        assert_eq!(
            body.get("provider").and_then(Value::as_str),
            Some("anthropic")
        );
        assert_eq!(
            body.get("toolStatus").and_then(Value::as_str),
            Some("unknown")
        );
    }

    #[tokio::test]
    async fn la_file_livre_l_event_via_le_worker() {
        let (base, captured) = spawn_capturing_server().await;
        let config = Config {
            port: 0,
            upstream: String::new(),
            ingest_url: Some(format!("{base}/v1/w/ws_1/key_1/events")),
            ingest_key: Some("sek".into()),
        };
        let ingest =
            Ingest::from_config(reqwest::Client::new(), &config).expect("ingest configuré");

        ingest.send(sample_event()); // producteur : ne bloque pas

        // le worker consomme et livre en tâche de fond
        for _ in 0..50 {
            if captured.lock().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let (_, _, auth, body) = captured
            .lock()
            .unwrap()
            .clone()
            .expect("le worker doit livrer");
        assert_eq!(auth, "Bearer sek");
        assert_eq!(body.get("tokensOut").and_then(Value::as_u64), Some(15));
    }
}
