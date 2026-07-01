//! La mesure envoyée au serveur. Valeur pure, calquée sur le contrat (`INGESTION_CONTRACT.md`).
//! Les champs JSON suivent le contrat (camelCase via serde rename).

use crate::usage::Usage;
use serde::Serialize;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize)]
pub struct UsageEvent {
    /// Date de la mesure, en millisecondes depuis epoch.
    pub ts: u64,
    pub host: String,
    #[serde(rename = "toolStatus")]
    pub tool_status: String, // "approved" | "shadow" | "unknown"
    pub provider: Option<String>,
    pub model: Option<String>,
    #[serde(rename = "tokensIn")]
    pub tokens_in: Option<u64>,
    #[serde(rename = "tokensOut")]
    pub tokens_out: Option<u64>,
    #[serde(rename = "cacheCreation")]
    pub cache_creation: Option<u64>,
    #[serde(rename = "cacheRead")]
    pub cache_read: Option<u64>,
    #[serde(rename = "latencyMs")]
    pub latency_ms: Option<u64>,
    #[serde(rename = "appSource")]
    pub app_source: Option<String>,
}

impl UsageEvent {
    /// Construit l'event à partir d'une mesure brute + le contexte de la requête.
    /// En OSS, `toolStatus` est toujours "unknown" (pas de classification approuvé/shadow).
    pub fn from_usage(
        usage: Usage,
        host: String,
        app_source: Option<String>,
        latency_ms: u64,
    ) -> Self {
        Self {
            ts: now_millis(),
            host,
            tool_status: "unknown".to_string(),
            provider: usage.provider,
            model: usage.model,
            tokens_in: usage.tokens_in,
            tokens_out: usage.tokens_out,
            cache_creation: usage.cache_creation,
            cache_read: usage.cache_read,
            latency_ms: Some(latency_ms),
            app_source,
        }
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
