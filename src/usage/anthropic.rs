//! Lecteur du format Anthropic (Claude). Lit les tokens dans la réponse, aussi bien
//! en flux (SSE) qu'en non-stream (JSON), sans jamais bloquer le client.

use super::{Usage, UsageParser};
use serde_json::Value;

/// Plafond du buffer de lecture (garde-fou mémoire ; le bloc `usage` utile est minuscule).
const MAX_BUFFER: usize = 16 * 1024 * 1024;
/// BOM UTF-8 — à ignorer en tête de flux pour ne pas fausser la détection de format.
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Default, PartialEq)]
enum Mode {
    #[default]
    Unknown,
    Sse,
    Raw,
}

#[derive(Default)]
pub struct AnthropicParser {
    /// Octets en attente : recolle les lignes SSE coupées entre deux morceaux.
    buffer: Vec<u8>,
    mode: Mode,
    model: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation: Option<u64>,
    cache_read: Option<u64>,
}

impl AnthropicParser {
    /// On reconnaît le format au 1er octet utile : `{` = JSON non-stream, sinon = SSE.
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
            if let Some(rest) = text.strip_prefix("data:") {
                let rest = rest.trim();
                if rest.is_empty() || rest == "[DONE]" {
                    continue;
                }
                if let Ok(json) = serde_json::from_str::<Value>(rest) {
                    self.apply_sse_event(&json);
                }
            }
        }
    }

    fn apply_sse_event(&mut self, json: &Value) {
        match json.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(msg) = json.get("message") {
                    if let Some(m) = msg.get("model").and_then(Value::as_str) {
                        self.model = Some(m.to_string());
                    }
                    if let Some(u) = msg.get("usage") {
                        self.input_tokens = u.get("input_tokens").and_then(Value::as_u64);
                        self.cache_creation =
                            u.get("cache_creation_input_tokens").and_then(Value::as_u64);
                        self.cache_read = u.get("cache_read_input_tokens").and_then(Value::as_u64);
                        self.output_tokens = u.get("output_tokens").and_then(Value::as_u64);
                    }
                }
            }
            // Les compteurs de message_delta sont cumulatifs → on garde la dernière valeur vue.
            // Anthropic peut affiner la sortie ET le cache au fil des delta : on lit les deux.
            Some("message_delta") => {
                if let Some(u) = json.get("usage") {
                    if let Some(o) = u.get("output_tokens").and_then(Value::as_u64) {
                        self.output_tokens = Some(o);
                    }
                    if let Some(c) = u.get("cache_creation_input_tokens").and_then(Value::as_u64) {
                        self.cache_creation = Some(c);
                    }
                    if let Some(c) = u.get("cache_read_input_tokens").and_then(Value::as_u64) {
                        self.cache_read = Some(c);
                    }
                }
            }
            _ => {}
        }
    }

    /// Non-stream : un seul objet JSON dans tout le buffer.
    fn parse_raw(&self) -> Option<Usage> {
        let bytes = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        let json: Value = serde_json::from_slice(bytes).ok()?;
        let u = json.get("usage")?;
        Some(Usage {
            provider: Some("anthropic".to_string()),
            model: json
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string),
            tokens_in: u.get("input_tokens").and_then(Value::as_u64),
            tokens_out: u.get("output_tokens").and_then(Value::as_u64),
            cache_creation: u.get("cache_creation_input_tokens").and_then(Value::as_u64),
            cache_read: u.get("cache_read_input_tokens").and_then(Value::as_u64),
        })
    }
}

impl UsageParser for AnthropicParser {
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
        // En Raw, on laisse tout dans le buffer : on parse à la fin, dans usage().
    }

    fn usage(&self) -> Option<Usage> {
        if self.mode == Mode::Raw {
            return self.parse_raw();
        }
        if self.input_tokens.is_none() && self.output_tokens.is_none() {
            return None;
        }
        Some(Usage {
            provider: Some("anthropic".to_string()),
            model: self.model.clone(),
            tokens_in: self.input_tokens,
            tokens_out: self.output_tokens,
            cache_creation: self.cache_creation,
            cache_read: self.cache_read,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SSE: &str = "event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-3-5-sonnet-20241022\",\"content\":[],\"usage\":{\"input_tokens\":25,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":4,\"output_tokens\":1}}}\n\
\n\
event: content_block_delta\n\
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\
\n\
event: message_delta\n\
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":15}}\n\
\n\
event: message_stop\n\
data: {\"type\":\"message_stop\"}\n\
\n";

    #[test]
    fn sse_complete() {
        let mut p = AnthropicParser::default();
        p.feed(SSE.as_bytes());
        let u = p.usage().expect("une mesure");
        assert_eq!(u.provider.as_deref(), Some("anthropic"));
        assert_eq!(u.model.as_deref(), Some("claude-3-5-sonnet-20241022"));
        assert_eq!(u.tokens_in, Some(25));
        assert_eq!(u.tokens_out, Some(15)); // valeur de message_delta, pas le 1 initial
        assert_eq!(u.cache_read, Some(4));
    }

    #[test]
    fn sse_split_across_chunks() {
        // On coupe le flux en deux au milieu (souvent au milieu d'une ligne).
        let bytes = SSE.as_bytes();
        let mid = bytes.len() / 2;
        let mut p = AnthropicParser::default();
        p.feed(&bytes[..mid]);
        p.feed(&bytes[mid..]);
        let u = p.usage().expect("une mesure");
        assert_eq!(u.tokens_in, Some(25));
        assert_eq!(u.tokens_out, Some(15));
    }

    #[test]
    fn non_stream_json() {
        let body = "{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-3-5-sonnet-20241022\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}],\"usage\":{\"input_tokens\":25,\"output_tokens\":15}}";
        let mut p = AnthropicParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("une mesure");
        assert_eq!(u.tokens_in, Some(25));
        assert_eq!(u.tokens_out, Some(15));
        assert_eq!(u.model.as_deref(), Some("claude-3-5-sonnet-20241022"));
    }

    #[test]
    fn no_usage_returns_none() {
        let mut p = AnthropicParser::default();
        p.feed(b"event: ping\ndata: {\"type\":\"ping\"}\n\n");
        assert!(
            p.usage().is_none(),
            "pas d'usage dans la réponse → pas de mesure"
        );
    }

    #[test]
    fn handles_done_marker() {
        let mut p = AnthropicParser::default();
        p.feed(b"event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n\n");
        p.feed(b"data: [DONE]\n\n"); // le marqueur de fin ne doit pas casser la lecture
        assert_eq!(p.usage().expect("mesure").tokens_out, Some(7));
    }

    #[test]
    fn json_with_leading_whitespace_is_raw() {
        let mut p = AnthropicParser::default();
        p.feed(b"  \n {\"type\":\"message\",\"model\":\"m\",\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}");
        let u = p.usage().expect("mesure");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }

    #[test]
    fn json_avec_bom_est_lu_en_raw() {
        let mut p = AnthropicParser::default();
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            b"{\"type\":\"message\",\"model\":\"m\",\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}",
        );
        p.feed(&bytes);
        let u = p.usage().expect("mesure malgré le BOM");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }

    #[test]
    fn cache_lu_dans_le_message_delta() {
        let mut p = AnthropicParser::default();
        p.feed(b"data: {\"type\":\"message_start\",\"message\":{\"model\":\"m\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n");
        p.feed(b"data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":9,\"cache_read_input_tokens\":7}}\n\n");
        let u = p.usage().expect("mesure");
        assert_eq!(u.tokens_out, Some(9));
        assert_eq!(u.cache_read, Some(7));
    }
}
