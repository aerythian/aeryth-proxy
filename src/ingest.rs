//! Sends usage metrics to the ingest server. Single responsibility: deliver events WITHOUT
//! ever blocking the response path.
//!
//! **Producer-consumer pattern.** The handler (producer) drops events into a BOUNDED
//! queue; a dedicated worker (consumer) delivers them to the server. Under load, memory
//! and task count stay bounded (as opposed to a `spawn` per event), and a full queue
//! simply drops the metric (fail-open) instead of growing without limit.

use crate::config::Config;
use crate::event::UsageEvent;
use std::time::Duration;
use tokio::sync::mpsc;

/// Max duration for a single delivery: we don't hang around, the metric isn't critical.
const TIMEOUT: Duration = Duration::from_secs(5);
/// Queue capacity: beyond this, metrics are dropped (backpressure, fail-open).
const QUEUE_CAPACITY: usize = 1024;

pub struct Ingest {
    tx: mpsc::Sender<UsageEvent>,
}

impl Ingest {
    /// `None` if ingestion isn't configured: the relay then just logs instead.
    /// Spawns the consumer worker as a background task.
    pub fn from_config(client: reqwest::Client, config: &Config) -> Option<Self> {
        let url = config.ingest_url.clone()?;
        let secret = config.ingest_key.clone().unwrap_or_default();
        let (tx, rx) = mpsc::channel::<UsageEvent>(QUEUE_CAPACITY);
        tokio::spawn(worker(client, url, secret, rx));
        Some(Self { tx })
    }

    /// Producer: drops the event into the queue without blocking. Full queue or dead
    /// worker → the metric is dropped (never any impact on the response to the client).
    pub fn send(&self, event: UsageEvent) {
        if let Err(err) = self.tx.try_send(event) {
            tracing::warn!("ingest queue full — dropping metric ({err})");
        }
    }
}

/// Consumer: drains the queue and delivers to the server, one metric at a time.
/// (For higher throughput: switch to a small worker pool — a straightforward extension.)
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

/// The actual delivery, isolated for testability. `true` if the server accepted it.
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
            tracing::warn!(status = %r.status(), "ingest rejected by server (dropping)");
            false
        }
        Err(e) => {
            tracing::warn!(error = %e, "ingest failed (dropping, fail-open)");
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

    /// Spins up a fake ingest server that records the last event it received.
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
    async fn deliver_sends_event_to_correct_endpoint() {
        let (base, captured) = spawn_capturing_server().await;
        let client = reqwest::Client::new();
        let url = format!("{base}/v1/w/ws_42/key_7/events");

        let ok = deliver(&client, &url, "secret123", &sample_event()).await;

        assert!(ok, "server should accept the request");
        let (ws, key, auth, body) = captured.lock().unwrap().clone().expect("event received");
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
    async fn queue_delivers_event_via_worker() {
        let (base, captured) = spawn_capturing_server().await;
        let config = Config {
            port: 0,
            upstream: String::new(),
            ingest_url: Some(format!("{base}/v1/w/ws_1/key_1/events")),
            ingest_key: Some("sek".into()),
        };
        let ingest = Ingest::from_config(reqwest::Client::new(), &config)
            .expect("ingest should be configured");

        ingest.send(sample_event()); // producer: does not block

        // the worker consumes and delivers in the background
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
            .expect("worker should deliver the event");
        assert_eq!(auth, "Bearer sek");
        assert_eq!(body.get("tokensOut").and_then(Value::as_u64), Some(15));
    }
}
