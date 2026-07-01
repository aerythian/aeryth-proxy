//! Lecteur du format Google Gemini (API Generative Language). Lit les tokens dans la réponse,
//! en flux (SSE `alt=sse`), en flux tableau JSON (réponse = tableau de chunks), et en non-stream
//! (objet JSON unique), sans jamais bloquer le client.

use super::{Usage, UsageParser};
use serde_json::Value;

/// Plafond du buffer de lecture (garde-fou mémoire ; le bloc `usageMetadata` utile est minuscule).
const MAX_BUFFER: usize = 16 * 1024 * 1024;
/// BOM UTF-8 — à ignorer en tête de flux pour ne pas fausser la détection de format.
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Default, PartialEq)]
enum Mode {
    #[default]
    Unknown,
    /// Flux SSE : lignes `data: {chunk}` séparées par des lignes vides (`alt=sse`).
    Sse,
    /// Objet JSON unique à la racine (non-stream `generateContent`).
    Raw,
    /// Tableau JSON de chunks (streaming sans `alt=sse` : `[ {chunk}, {chunk}, … ]`).
    JsonArray,
}

#[derive(Default)]
pub struct GeminiParser {
    /// Octets en attente : recolle les lignes SSE coupées entre deux morceaux (et garde le
    /// corps entier en Raw/JsonArray, parsé seulement à la fin).
    buffer: Vec<u8>,
    mode: Mode,
    model: Option<String>,
    /// `promptTokenCount` : entrée totale (inclut déjà `cachedContentTokenCount`).
    prompt_tokens: Option<u64>,
    /// `candidatesTokenCount` : sortie « visible » (hors raisonnement).
    candidates_tokens: Option<u64>,
    /// `thoughtsTokenCount` : tokens de raisonnement, facturés en sortie (souvent absent).
    thoughts_tokens: Option<u64>,
    /// `cachedContentTokenCount` : sous-ensemble de l'entrée servi par le cache (souvent absent).
    cached_tokens: Option<u64>,
}

impl GeminiParser {
    /// On reconnaît le format au 1er octet utile : `{` = JSON non-stream, `[` = tableau JSON,
    /// sinon = SSE.
    fn detect_mode(&mut self) {
        if self.mode != Mode::Unknown {
            return;
        }
        // Ignorer un éventuel BOM UTF-8 en tête (sinon un JSON serait classé SSE à tort).
        let bytes: &[u8] = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        for &b in bytes {
            match b {
                b' ' | b'\r' | b'\n' | b'\t' => {}
                b'{' => {
                    self.mode = Mode::Raw;
                    return;
                }
                b'[' => {
                    self.mode = Mode::JsonArray;
                    return;
                }
                _ => {
                    self.mode = Mode::Sse;
                    return;
                }
            }
        }
    }

    /// SSE : traiter les lignes complètes, garder le reliquat partiel dans le buffer.
    fn process_sse_lines(&mut self) {
        while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            let text = std::str::from_utf8(&line).unwrap_or("").trim();
            // Gemini n'émet que des lignes `data:` (pas de `event:`/`id:`).
            if let Some(rest) = text.strip_prefix("data:") {
                let rest = rest.trim();
                if rest.is_empty() || rest == "[DONE]" {
                    continue;
                }
                if let Ok(json) = serde_json::from_str::<Value>(rest) {
                    self.apply_chunk(&json);
                }
            }
        }
    }

    /// Applique un chunk (objet `GenerateContentResponse`). `usageMetadata` est à la RACINE et
    /// porte les TOTAUX cumulés ; émis seulement sur le dernier chunk en streaming. On garde donc
    /// la DERNIÈRE valeur vue — on ne somme jamais.
    fn apply_chunk(&mut self, json: &Value) {
        if let Some(m) = json.get("modelVersion").and_then(Value::as_str) {
            self.model = Some(m.to_string());
        }
        if let Some(u) = json.get("usageMetadata") {
            if let Some(v) = u.get("promptTokenCount").and_then(Value::as_u64) {
                self.prompt_tokens = Some(v);
            }
            if let Some(v) = u.get("candidatesTokenCount").and_then(Value::as_u64) {
                self.candidates_tokens = Some(v);
            }
            if let Some(v) = u.get("thoughtsTokenCount").and_then(Value::as_u64) {
                self.thoughts_tokens = Some(v);
            }
            if let Some(v) = u.get("cachedContentTokenCount").and_then(Value::as_u64) {
                self.cached_tokens = Some(v);
            }
        }
    }

    /// Construit la mesure normalisée à partir des compteurs accumulés.
    /// `tokens_out` = `candidatesTokenCount` + `thoughtsTokenCount` (raisonnement facturé en sortie).
    /// `cachedContentTokenCount` est DÉJÀ compris dans `promptTokenCount` (donc `tokens_in`).
    fn build_usage(&self) -> Option<Usage> {
        if self.prompt_tokens.is_none()
            && self.candidates_tokens.is_none()
            && self.thoughts_tokens.is_none()
        {
            return None;
        }
        // Sortie = candidats + raisonnement. On n'additionne que si au moins un des deux existe,
        // pour ne pas transformer un « inconnu » en `Some(0)`.
        let tokens_out = match (self.candidates_tokens, self.thoughts_tokens) {
            (None, None) => None,
            // saturating_add : un amont hostile peut renvoyer des compteurs proches de u64::MAX ;
            // on sature plutôt que paniquer (debug) ou wrapper en silence (release).
            (a, b) => Some(a.unwrap_or(0).saturating_add(b.unwrap_or(0))),
        };
        Some(Usage {
            provider: Some("gemini".to_string()),
            model: self.model.clone(),
            tokens_in: self.prompt_tokens,
            tokens_out,
            cache_creation: None,
            cache_read: self.cached_tokens,
        })
    }

    /// Non-stream : un seul objet JSON dans tout le buffer.
    fn parse_raw(&self) -> Option<Usage> {
        let bytes = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        let json: Value = serde_json::from_slice(bytes).ok()?;
        let mut tmp = GeminiParser::default();
        tmp.apply_chunk(&json);
        tmp.build_usage()
    }

    /// Streaming sans `alt=sse` : le corps entier est un tableau JSON de chunks. On le parse en
    /// fin de réponse et on retient le DERNIER `usageMetadata` (totaux cumulés).
    fn parse_json_array(&self) -> Option<Usage> {
        let bytes = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        let json: Value = serde_json::from_slice(bytes).ok()?;
        let chunks = json.as_array()?;
        let mut tmp = GeminiParser::default();
        for chunk in chunks {
            tmp.apply_chunk(chunk);
        }
        tmp.build_usage()
    }
}

impl UsageParser for GeminiParser {
    fn feed(&mut self, chunk: &[u8]) {
        // Garde-fou mémoire : une réponse anormalement grosse (amont compromis, ou une « ligne »
        // SSE sans `\n`) ne doit pas faire croître le buffer sans borne.
        if self.buffer.len() >= MAX_BUFFER {
            return;
        }
        self.buffer.extend_from_slice(chunk);
        self.detect_mode();
        if self.mode == Mode::Sse {
            self.process_sse_lines();
        }
        // En Raw/JsonArray, on laisse tout dans le buffer : on parse à la fin, dans usage().
    }

    fn usage(&self) -> Option<Usage> {
        match self.mode {
            Mode::Raw => self.parse_raw(),
            Mode::JsonArray => self.parse_json_array(),
            // En SSE, les compteurs sont déjà accumulés au fil des chunks.
            Mode::Sse | Mode::Unknown => self.build_usage(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Flux SSE Gemini (`alt=sse`) : lignes `data:` séparées par des lignes vides, pas de `event:`.
    // `usageMetadata` n'apparaît que sur le dernier chunk (finishReason=STOP) et porte les totaux.
    const SSE: &str = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Salut\"}],\"role\":\"model\"}}],\"modelVersion\":\"gemini-2.5-flash\"}\n\
\n\
data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" !\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":12,\"candidatesTokenCount\":8,\"totalTokenCount\":25,\"thoughtsTokenCount\":5,\"cachedContentTokenCount\":4},\"modelVersion\":\"gemini-2.5-flash\"}\n\
\n";

    #[test]
    fn sse_complet() {
        let mut p = GeminiParser::default();
        p.feed(SSE.as_bytes());
        let u = p.usage().expect("une mesure");
        assert_eq!(u.provider.as_deref(), Some("gemini"));
        assert_eq!(u.model.as_deref(), Some("gemini-2.5-flash"));
        assert_eq!(u.tokens_in, Some(12)); // promptTokenCount (cache déjà inclus)
        assert_eq!(u.tokens_out, Some(13)); // candidates(8) + thoughts(5)
        assert_eq!(u.cache_read, Some(4)); // cachedContentTokenCount
        assert_eq!(u.cache_creation, None);
    }

    #[test]
    fn sse_coupe_entre_deux_morceaux() {
        // On coupe le flux en deux au milieu (souvent au milieu d'une ligne).
        let bytes = SSE.as_bytes();
        let mid = bytes.len() / 2;
        let mut p = GeminiParser::default();
        p.feed(&bytes[..mid]);
        p.feed(&bytes[mid..]);
        let u = p.usage().expect("une mesure");
        assert_eq!(u.tokens_in, Some(12));
        assert_eq!(u.tokens_out, Some(13));
        assert_eq!(u.cache_read, Some(4));
    }

    #[test]
    fn non_stream_json() {
        // Réponse non-stream : un seul objet, usageMetadata à la racine. Ici sans cache ni
        // raisonnement (champs absents) → cache_read = None, tokens_out = candidates seul.
        let body = "{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Salut !\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":12,\"candidatesTokenCount\":8,\"totalTokenCount\":20},\"modelVersion\":\"gemini-2.5-pro\"}";
        let mut p = GeminiParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("une mesure");
        assert_eq!(u.tokens_in, Some(12));
        assert_eq!(u.tokens_out, Some(8));
        assert_eq!(u.cache_read, None);
        assert_eq!(u.model.as_deref(), Some("gemini-2.5-pro"));
    }

    #[test]
    fn flux_tableau_json() {
        // Streaming sans alt=sse : le corps est un tableau JSON de chunks. usageMetadata n'est
        // présent que sur le dernier → on garde ses totaux (on ne somme pas les chunks).
        let body = "[\n\
{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Sa\"}],\"role\":\"model\"}}],\"modelVersion\":\"gemini-2.5-flash\"},\n\
{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lut\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":7,\"candidatesTokenCount\":4,\"totalTokenCount\":11},\"modelVersion\":\"gemini-2.5-flash\"}\n\
]";
        let mut p = GeminiParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("une mesure");
        assert_eq!(u.tokens_in, Some(7));
        assert_eq!(u.tokens_out, Some(4));
        assert_eq!(u.model.as_deref(), Some("gemini-2.5-flash"));
    }

    #[test]
    fn pas_d_usage_rend_none() {
        let mut p = GeminiParser::default();
        // Un chunk de texte sans usageMetadata (cas des chunks intermédiaires en streaming).
        p.feed(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Salut\"}]}}]}\n\n");
        assert!(
            p.usage().is_none(),
            "pas d'usageMetadata dans la réponse → pas de mesure"
        );
    }

    #[test]
    fn json_avec_espaces_en_tete_est_raw() {
        let mut p = GeminiParser::default();
        p.feed(b"  \n {\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2},\"modelVersion\":\"m\"}");
        let u = p.usage().expect("mesure");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }

    #[test]
    fn json_avec_bom_est_lu_en_raw() {
        let mut p = GeminiParser::default();
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            b"{\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2},\"modelVersion\":\"m\"}",
        );
        p.feed(&bytes);
        let u = p.usage().expect("mesure malgré le BOM");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }

    #[test]
    fn cache_deja_compte_dans_l_entree() {
        // cachedContentTokenCount est un SOUS-ENSEMBLE de promptTokenCount : on le reporte tel
        // quel dans cache_read sans le retrancher de tokens_in.
        let body = "{\"usageMetadata\":{\"promptTokenCount\":100,\"candidatesTokenCount\":20,\"cachedContentTokenCount\":80},\"modelVersion\":\"gemini-2.5-flash\"}";
        let mut p = GeminiParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("mesure");
        assert_eq!(u.tokens_in, Some(100));
        assert_eq!(u.cache_read, Some(80));
        assert_eq!(u.tokens_out, Some(20));
    }

    #[test]
    fn dernier_usage_l_emporte_en_sse() {
        // Deux usageMetadata successifs (totaux cumulés) : on garde le DERNIER, on ne somme pas.
        let mut p = GeminiParser::default();
        p.feed(b"data: {\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":3},\"modelVersion\":\"m\"}\n\n");
        p.feed(b"data: {\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":9},\"modelVersion\":\"m\"}\n\n");
        let u = p.usage().expect("mesure");
        assert_eq!(u.tokens_in, Some(5));
        assert_eq!(u.tokens_out, Some(9)); // dernière valeur, pas 3+9
    }
}
