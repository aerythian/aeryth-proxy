//! Test d'intégration du chemin complet : une requête traverse le relais (vers un faux
//! upstream), la réponse passe intacte au client, et la mesure est lue puis livrée à
//! l'ingestion (faux serveur) via la file + worker. Aucun réseau externe, aucune clé.

use aery_proxy::config::Config;
use aery_proxy::{build_router, AppState};
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::Value;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

const SSE: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":42,\"cache_read_input_tokens\":10,\"output_tokens\":1}}}\n\
\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":17}}\n\
\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\
\n";

type Captured = Arc<Mutex<Option<Value>>>;

/// Faux upstream qui renvoie un flux SSE Anthropic avec usage.
async fn spawn_sse_upstream() -> String {
    async fn sse() -> Response {
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(SSE))
            .unwrap()
    }
    let app = Router::new().fallback(sse);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

/// Faux serveur d'ingestion qui capture le dernier event reçu.
async fn spawn_capturing_ingest() -> (String, Captured) {
    let captured: Captured = Arc::new(Mutex::new(None));
    let app = Router::new()
        .route(
            "/v1/w/:ws/:key/events",
            post(
                |State(st): State<Captured>, Json(body): Json<Value>| async move {
                    *st.lock().unwrap() = Some(body);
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

/// Compresse en gzip (pour simuler un amont/CDN qui renvoie `content-encoding: gzip`).
fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = GzEncoder::new(Vec::new(), Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Faux upstream qui renvoie le même SSE mais **compressé en gzip**.
async fn spawn_gzip_sse_upstream() -> String {
    async fn sse() -> Response {
        Response::builder()
            .header("content-type", "text/event-stream")
            .header("content-encoding", "gzip")
            .body(Body::from(gzip(SSE.as_bytes())))
            .unwrap()
    }
    let app = Router::new().fallback(sse);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn la_requete_traverse_le_relais_et_la_mesure_est_livree() {
    let upstream = spawn_sse_upstream().await;
    let (ingest_base, captured) = spawn_capturing_ingest().await;

    let config = Config {
        port: 0,
        upstream,
        ingest_url: Some(format!("{ingest_base}/v1/w/ws/key/events")),
        ingest_key: Some("sek".into()),
    };
    let app = build_router(AppState::from_config(config));

    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"model":"claude-sonnet-4-6","messages":[]}"#))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // La réponse passe intacte (le client voit le SSE de l'upstream).
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        String::from_utf8_lossy(&bytes).contains("message_start"),
        "le SSE doit être relayé intact au client"
    );

    // La mesure a été lue et livrée à l'ingestion (file → worker → POST).
    let mut got = None;
    for _ in 0..50 {
        if let Some(b) = captured.lock().unwrap().clone() {
            got = Some(b);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let body = got.expect("l'event doit arriver à l'ingestion");
    assert_eq!(body.get("tokensIn").and_then(Value::as_u64), Some(42));
    assert_eq!(body.get("tokensOut").and_then(Value::as_u64), Some(17));
    assert_eq!(body.get("cacheRead").and_then(Value::as_u64), Some(10));
    assert_eq!(
        body.get("model").and_then(Value::as_str),
        Some("claude-sonnet-4-6")
    );
    assert_eq!(
        body.get("provider").and_then(Value::as_str),
        Some("anthropic")
    );
}

#[tokio::test]
async fn une_reponse_compressee_est_decompressee_et_mesuree() {
    let upstream = spawn_gzip_sse_upstream().await;
    let (ingest_base, captured) = spawn_capturing_ingest().await;

    let config = Config {
        port: 0,
        upstream,
        ingest_url: Some(format!("{ingest_base}/v1/w/ws/key/events")),
        ingest_key: Some("sek".into()),
    };
    let app = build_router(AppState::from_config(config));

    let req = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"model":"claude-sonnet-4-6","messages":[]}"#))
        .unwrap();

    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Le client reçoit le SSE DÉCOMPRESSÉ (reqwest a décodé le gzip de l'amont).
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        String::from_utf8_lossy(&bytes).contains("message_start"),
        "le client doit recevoir du SSE en clair, pas du gzip"
    );

    // La mesure a bien été lue (le parser a vu du clair, pas des octets gzip).
    let mut got = None;
    for _ in 0..50 {
        if let Some(b) = captured.lock().unwrap().clone() {
            got = Some(b);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let body = got.expect("l'event doit arriver malgré la compression");
    assert_eq!(body.get("tokensIn").and_then(Value::as_u64), Some(42));
    assert_eq!(body.get("tokensOut").and_then(Value::as_u64), Some(17));
}
