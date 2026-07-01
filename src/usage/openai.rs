//! Lecteur du format `OpenAI`. Couvre les deux API qui exposent la conso de tokens —
//! Chat Completions (`/v1/chat/completions`) et Responses (`/v1/responses`) — aussi bien
//! en flux (SSE) qu'en non-stream (JSON), sans jamais bloquer le client.
//!
//! Les deux API portent les mêmes notions sous des noms différents :
//! - Chat Completions : `prompt_tokens` / `completion_tokens`,
//!   cache dans `prompt_tokens_details.cached_tokens`.
//! - Responses : `input_tokens` / `output_tokens`,
//!   cache dans `input_tokens_details.cached_tokens`.
//!
//! Un même lecteur sert l'une OU l'autre (selon la route appelée) : on lit donc les deux
//! jeux de noms et on normalise vers la struct [`Usage`]. À noter : `cached_tokens` est
//! **déjà compté** dans l'entrée (`prompt_tokens`/`input_tokens`) — on ne l'additionne pas.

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
pub struct OpenAiParser {
    /// Octets en attente : recolle les lignes SSE coupées entre deux morceaux.
    buffer: Vec<u8>,
    mode: Mode,
    model: Option<String>,
    tokens_in: Option<u64>,
    tokens_out: Option<u64>,
    cache_read: Option<u64>,
}

impl OpenAiParser {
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
                // Sentinel de fin (Chat Completions) : à ignorer, ce n'est pas du JSON.
                if rest.is_empty() || rest == "[DONE]" {
                    continue;
                }
                if let Ok(json) = serde_json::from_str::<Value>(rest) {
                    self.apply_sse_event(&json);
                }
            }
        }
    }

    /// Applique un évènement SSE, quelle que soit l'API.
    ///
    /// - Chat Completions : chaque chunk de contenu porte `usage: null` ; le bloc n'apparaît
    ///   que sur un chunk final supplémentaire (`choices` vide), et uniquement si le client a
    ///   demandé `stream_options.include_usage = true`.
    /// - Responses : on ne lit la conso que sur l'évènement terminal `response.completed`
    ///   (et ses variantes `response.failed` / `response.incomplete`), à `response.usage` ;
    ///   on n'additionne **jamais** les deltas.
    ///
    /// Dans les deux cas on saute les évènements sans bloc `usage` exploitable.
    fn apply_sse_event(&mut self, json: &Value) {
        // Responses : la conso vit sous `response`, sur l'évènement terminal typé.
        if let Some(resp) = json.get("response") {
            self.apply_payload(resp);
            return;
        }
        // Chat Completions : le bloc `usage` est au niveau du chunk (null sur les autres).
        self.apply_payload(json);
    }

    /// Lit modèle + conso depuis un objet (chunk Chat, `response` Responses, ou JSON non-stream).
    /// Tolère les deux jeux de noms et n'écrase une valeur connue que par une autre non-nulle.
    fn apply_payload(&mut self, obj: &Value) {
        if let Some(m) = obj.get("model").and_then(Value::as_str) {
            self.model = Some(m.to_string());
        }
        let Some(usage) = obj.get("usage").filter(|u| !u.is_null()) else {
            return;
        };
        // Entrée : `prompt_tokens` (Chat) ou `input_tokens` (Responses).
        if let Some(v) = first_u64(usage, &["prompt_tokens", "input_tokens"]) {
            self.tokens_in = Some(v);
        }
        // Sortie : `completion_tokens` (Chat) ou `output_tokens` (Responses).
        if let Some(v) = first_u64(usage, &["completion_tokens", "output_tokens"]) {
            self.tokens_out = Some(v);
        }
        if let Some(v) = cached_tokens(usage) {
            self.cache_read = Some(v);
        }
    }

    /// Non-stream : un seul objet JSON dans tout le buffer (Chat ou Responses).
    fn parse_raw(&self) -> Option<Usage> {
        let bytes = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        let json: Value = serde_json::from_slice(bytes).ok()?;
        let usage = json.get("usage").filter(|u| !u.is_null())?;
        Some(Usage {
            provider: Some("openai".to_string()),
            model: json
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string),
            tokens_in: first_u64(usage, &["prompt_tokens", "input_tokens"]),
            tokens_out: first_u64(usage, &["completion_tokens", "output_tokens"]),
            // OpenAI n'a pas la notion de « cache creation » d'Anthropic.
            cache_creation: None,
            cache_read: cached_tokens(usage),
        })
    }
}

/// Premier des champs présents, lu en `u64` (gère les deux noms d'une même notion).
fn first_u64(obj: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_u64))
}

/// Tokens servis par le cache : `cached_tokens` sous `prompt_tokens_details` (Chat)
/// ou `input_tokens_details` (Responses). Déjà inclus dans l'entrée — informatif.
fn cached_tokens(usage: &Value) -> Option<u64> {
    for parent in ["prompt_tokens_details", "input_tokens_details"] {
        if let Some(v) = usage
            .get(parent)
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64)
        {
            return Some(v);
        }
    }
    None
}

impl UsageParser for OpenAiParser {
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
        if self.tokens_in.is_none() && self.tokens_out.is_none() {
            return None;
        }
        Some(Usage {
            provider: Some("openai".to_string()),
            model: self.model.clone(),
            tokens_in: self.tokens_in,
            tokens_out: self.tokens_out,
            cache_creation: None,
            cache_read: self.cache_read,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Chat Completions en flux : chunks de contenu avec usage=null, puis un chunk final
    // (choices vide) qui porte le bloc usage — vu seulement avec stream_options.include_usage.
    const CHAT_SSE: &str = "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o-mini\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Salut\"},\"finish_reason\":null}],\"usage\":null}\n\
\n\
data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o-mini\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":null}\n\
\n\
data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o-mini\",\"choices\":[],\"usage\":{\"prompt_tokens\":18,\"completion_tokens\":9,\"total_tokens\":27,\"prompt_tokens_details\":{\"cached_tokens\":12},\"completion_tokens_details\":{\"reasoning_tokens\":0}}}\n\
\n\
data: [DONE]\n\
\n";

    // Responses en flux : on ne lit que l'évènement terminal response.completed, à response.usage.
    const RESPONSES_SSE: &str = "event: response.output_text.delta\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"Salut\"}\n\
\n\
event: response.completed\n\
data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"object\":\"response\",\"model\":\"gpt-4.1-mini\",\"usage\":{\"input_tokens\":31,\"input_tokens_details\":{\"cached_tokens\":8},\"output_tokens\":14,\"output_tokens_details\":{\"reasoning_tokens\":5},\"total_tokens\":45}}}\n\
\n";

    #[test]
    fn chat_sse_lit_le_chunk_final() {
        let mut p = OpenAiParser::default();
        p.feed(CHAT_SSE.as_bytes());
        let u = p.usage().expect("une mesure");
        assert_eq!(u.provider.as_deref(), Some("openai"));
        assert_eq!(u.model.as_deref(), Some("gpt-4o-mini"));
        assert_eq!(u.tokens_in, Some(18));
        assert_eq!(u.tokens_out, Some(9));
        assert_eq!(u.cache_read, Some(12)); // déjà inclus dans les 18 d'entrée
        assert_eq!(u.cache_creation, None); // notion absente chez OpenAI
    }

    #[test]
    fn chat_sse_coupe_en_deux() {
        // On coupe le flux en plein milieu (souvent au milieu d'une ligne).
        let bytes = CHAT_SSE.as_bytes();
        let mid = bytes.len() / 2;
        let mut p = OpenAiParser::default();
        p.feed(&bytes[..mid]);
        p.feed(&bytes[mid..]);
        let u = p.usage().expect("une mesure");
        assert_eq!(u.tokens_in, Some(18));
        assert_eq!(u.tokens_out, Some(9));
        assert_eq!(u.cache_read, Some(12));
    }

    #[test]
    fn responses_sse_lit_l_evenement_terminal() {
        let mut p = OpenAiParser::default();
        p.feed(RESPONSES_SSE.as_bytes());
        let u = p.usage().expect("une mesure");
        assert_eq!(u.model.as_deref(), Some("gpt-4.1-mini"));
        assert_eq!(u.tokens_in, Some(31));
        assert_eq!(u.tokens_out, Some(14));
        assert_eq!(u.cache_read, Some(8));
        assert_eq!(u.cache_creation, None);
    }

    #[test]
    fn chat_non_stream() {
        let body = "{\"id\":\"chatcmpl-2\",\"object\":\"chat.completion\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"message\":{\"role\":\"assistant\",\"content\":\"Salut\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":42,\"completion_tokens\":16,\"total_tokens\":58,\"prompt_tokens_details\":{\"cached_tokens\":40}}}";
        let mut p = OpenAiParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("une mesure");
        assert_eq!(u.model.as_deref(), Some("gpt-4o"));
        assert_eq!(u.tokens_in, Some(42));
        assert_eq!(u.tokens_out, Some(16));
        assert_eq!(u.cache_read, Some(40));
        assert_eq!(u.cache_creation, None);
    }

    #[test]
    fn responses_non_stream() {
        let body = "{\"id\":\"resp_2\",\"object\":\"response\",\"model\":\"gpt-4.1\",\"usage\":{\"input_tokens\":50,\"input_tokens_details\":{\"cached_tokens\":0},\"output_tokens\":20,\"output_tokens_details\":{\"reasoning_tokens\":12},\"total_tokens\":70}}";
        let mut p = OpenAiParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("une mesure");
        assert_eq!(u.model.as_deref(), Some("gpt-4.1"));
        assert_eq!(u.tokens_in, Some(50));
        assert_eq!(u.tokens_out, Some(20));
        assert_eq!(u.cache_read, Some(0));
    }

    #[test]
    fn chat_sse_sans_chunk_usage_rend_none() {
        // include_usage non demandé → aucun chunk ne porte usage : pas de mesure.
        let mut p = OpenAiParser::default();
        p.feed(b"data: {\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hi\"}}],\"usage\":null}\n\n");
        p.feed(b"data: [DONE]\n\n");
        assert!(
            p.usage().is_none(),
            "sans bloc usage, pas de mesure (et le [DONE] ne casse rien)"
        );
    }

    #[test]
    fn responses_ignore_les_deltas() {
        // Seul response.completed compte : un delta intermédiaire ne doit rien renseigner.
        let mut p = OpenAiParser::default();
        p.feed(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"abc\"}\n\n");
        assert!(p.usage().is_none(), "un delta seul ne donne pas de mesure");
    }

    #[test]
    fn json_avec_bom_est_lu_en_raw() {
        let mut p = OpenAiParser::default();
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            b"{\"object\":\"chat.completion\",\"model\":\"gpt-4o\",\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}",
        );
        p.feed(&bytes);
        let u = p.usage().expect("mesure malgré le BOM");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }
}
