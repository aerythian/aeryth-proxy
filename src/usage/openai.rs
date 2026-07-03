//! Parser for the `OpenAI` format. Covers both APIs that expose token usage —
//! Chat Completions (`/v1/chat/completions`) and Responses (`/v1/responses`) — in both
//! streaming (SSE) and non-streaming (JSON) modes, without ever blocking the client.
//!
//! Both APIs express the same concepts under different names:
//! - Chat Completions: `prompt_tokens` / `completion_tokens`,
//!   cache under `prompt_tokens_details.cached_tokens`.
//! - Responses: `input_tokens` / `output_tokens`,
//!   cache under `input_tokens_details.cached_tokens`.
//!
//! A single parser instance serves either one (depending on the route called): we read
//! both sets of field names and normalize into the [`Usage`] struct. Note that
//! `cached_tokens` is **already counted** in the input total (`prompt_tokens`/`input_tokens`)
//! — we don't add it on top.

use super::{Usage, UsageParser};
use serde_json::Value;

/// Cap on the read buffer (memory safeguard; the actual `usage` block is tiny).
const MAX_BUFFER: usize = 16 * 1024 * 1024;
/// UTF-8 BOM — skipped at the start of the stream so it doesn't throw off format detection.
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
    /// Pending bytes: reassembles SSE lines split across chunk boundaries.
    buffer: Vec<u8>,
    mode: Mode,
    model: Option<String>,
    tokens_in: Option<u64>,
    tokens_out: Option<u64>,
    cache_read: Option<u64>,
}

impl OpenAiParser {
    /// The format is identified from the first meaningful byte: `{` = non-stream JSON, else SSE.
    fn detect_mode(&mut self) {
        if self.mode != Mode::Unknown {
            return;
        }
        // Skip a possible leading UTF-8 BOM (otherwise JSON would be misclassified as SSE).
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

    /// SSE: process complete lines, keeping any partial trailing line in the buffer.
    fn process_sse_lines(&mut self) {
        while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            let text = std::str::from_utf8(&line).unwrap_or("").trim();
            if let Some(rest) = text.strip_prefix("data:") {
                let rest = rest.trim();
                // End-of-stream sentinel (Chat Completions): skip it, it isn't JSON.
                if rest.is_empty() || rest == "[DONE]" {
                    continue;
                }
                if let Ok(json) = serde_json::from_str::<Value>(rest) {
                    self.apply_sse_event(&json);
                }
            }
        }
    }

    /// Applies an SSE event, regardless of which API produced it.
    ///
    /// - Chat Completions: every content chunk carries `usage: null`; the usage block only
    ///   appears on an extra final chunk (empty `choices`), and only if the client requested
    ///   `stream_options.include_usage = true`.
    /// - Responses: usage is only read from the terminal `response.completed` event
    ///   (and its `response.failed` / `response.incomplete` variants), under `response.usage`;
    ///   deltas are **never** summed.
    ///
    /// In both cases, events without a usable `usage` block are skipped.
    fn apply_sse_event(&mut self, json: &Value) {
        // Responses: usage lives under `response`, on the typed terminal event.
        if let Some(resp) = json.get("response") {
            self.apply_payload(resp);
            return;
        }
        // Chat Completions: the `usage` block sits at the chunk's top level (null elsewhere).
        self.apply_payload(json);
    }

    /// Reads model + usage from an object (a Chat chunk, a Responses `response`, or non-stream JSON).
    /// Accepts either field naming convention and only overwrites a known value with a non-null one.
    fn apply_payload(&mut self, obj: &Value) {
        if let Some(m) = obj.get("model").and_then(Value::as_str) {
            self.model = Some(m.to_string());
        }
        let Some(usage) = obj.get("usage").filter(|u| !u.is_null()) else {
            return;
        };
        // Input: `prompt_tokens` (Chat) or `input_tokens` (Responses).
        if let Some(v) = first_u64(usage, &["prompt_tokens", "input_tokens"]) {
            self.tokens_in = Some(v);
        }
        // Output: `completion_tokens` (Chat) or `output_tokens` (Responses).
        if let Some(v) = first_u64(usage, &["completion_tokens", "output_tokens"]) {
            self.tokens_out = Some(v);
        }
        if let Some(v) = cached_tokens(usage) {
            self.cache_read = Some(v);
        }
    }

    /// Non-stream: a single JSON object across the whole buffer (Chat or Responses).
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
            // OpenAI has no equivalent to Anthropic's "cache creation" concept.
            cache_creation: None,
            cache_read: cached_tokens(usage),
        })
    }
}

/// First of the given keys that's present, read as a `u64` (handles both names for the same concept).
fn first_u64(obj: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_u64))
}

/// Tokens served from cache: `cached_tokens` under `prompt_tokens_details` (Chat)
/// or `input_tokens_details` (Responses). Already included in the input total — informational only.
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
        // Memory safeguard: an abnormally large response (a misbehaving upstream, or an SSE
        // "line" with no `\n`) must not grow the buffer without bound.
        if self.buffer.len() >= MAX_BUFFER {
            return;
        }
        self.buffer.extend_from_slice(chunk);
        self.detect_mode();
        if self.mode == Mode::Sse {
            self.process_sse_lines();
        }
        // In Raw mode, everything stays in the buffer and is parsed later, in usage().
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

    // Streaming Chat Completions: content chunks with usage=null, followed by a final chunk
    // (empty choices) that carries the usage block — only seen with stream_options.include_usage.
    const CHAT_SSE: &str = "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o-mini\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Salut\"},\"finish_reason\":null}],\"usage\":null}\n\
\n\
data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o-mini\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":null}\n\
\n\
data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o-mini\",\"choices\":[],\"usage\":{\"prompt_tokens\":18,\"completion_tokens\":9,\"total_tokens\":27,\"prompt_tokens_details\":{\"cached_tokens\":12},\"completion_tokens_details\":{\"reasoning_tokens\":0}}}\n\
\n\
data: [DONE]\n\
\n";

    // Streaming Responses: only the terminal response.completed event is read, under response.usage.
    const RESPONSES_SSE: &str = "event: response.output_text.delta\n\
data: {\"type\":\"response.output_text.delta\",\"delta\":\"Salut\"}\n\
\n\
event: response.completed\n\
data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"object\":\"response\",\"model\":\"gpt-4.1-mini\",\"usage\":{\"input_tokens\":31,\"input_tokens_details\":{\"cached_tokens\":8},\"output_tokens\":14,\"output_tokens_details\":{\"reasoning_tokens\":5},\"total_tokens\":45}}}\n\
\n";

    #[test]
    fn chat_sse_reads_final_chunk() {
        let mut p = OpenAiParser::default();
        p.feed(CHAT_SSE.as_bytes());
        let u = p.usage().expect("a measurement");
        assert_eq!(u.provider.as_deref(), Some("openai"));
        assert_eq!(u.model.as_deref(), Some("gpt-4o-mini"));
        assert_eq!(u.tokens_in, Some(18));
        assert_eq!(u.tokens_out, Some(9));
        assert_eq!(u.cache_read, Some(12)); // already included in the 18 input tokens
        assert_eq!(u.cache_creation, None); // OpenAI has no such concept
    }

    #[test]
    fn chat_sse_split_in_two() {
        // Split the stream right down the middle (often mid-line).
        let bytes = CHAT_SSE.as_bytes();
        let mid = bytes.len() / 2;
        let mut p = OpenAiParser::default();
        p.feed(&bytes[..mid]);
        p.feed(&bytes[mid..]);
        let u = p.usage().expect("a measurement");
        assert_eq!(u.tokens_in, Some(18));
        assert_eq!(u.tokens_out, Some(9));
        assert_eq!(u.cache_read, Some(12));
    }

    #[test]
    fn responses_sse_reads_terminal_event() {
        let mut p = OpenAiParser::default();
        p.feed(RESPONSES_SSE.as_bytes());
        let u = p.usage().expect("a measurement");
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
        let u = p.usage().expect("a measurement");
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
        let u = p.usage().expect("a measurement");
        assert_eq!(u.model.as_deref(), Some("gpt-4.1"));
        assert_eq!(u.tokens_in, Some(50));
        assert_eq!(u.tokens_out, Some(20));
        assert_eq!(u.cache_read, Some(0));
    }

    #[test]
    fn chat_sse_without_usage_chunk_returns_none() {
        // include_usage not requested -> no chunk carries usage: no measurement.
        let mut p = OpenAiParser::default();
        p.feed(b"data: {\"object\":\"chat.completion.chunk\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hi\"}}],\"usage\":null}\n\n");
        p.feed(b"data: [DONE]\n\n");
        assert!(
            p.usage().is_none(),
            "no usage block means no measurement (and [DONE] doesn't break anything)"
        );
    }

    #[test]
    fn responses_ignores_deltas() {
        // Only response.completed counts: an intermediate delta must not populate anything.
        let mut p = OpenAiParser::default();
        p.feed(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"abc\"}\n\n");
        assert!(p.usage().is_none(), "a delta alone yields no measurement");
    }

    #[test]
    fn json_with_bom_is_read_as_raw() {
        let mut p = OpenAiParser::default();
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            b"{\"object\":\"chat.completion\",\"model\":\"gpt-4o\",\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}",
        );
        p.feed(&bytes);
        let u = p.usage().expect("a measurement despite the BOM");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }
}
