//! Parser for the Google Gemini format (Generative Language API). Reads token counts from the
//! response, whether streamed as SSE (`alt=sse`), streamed as a JSON array (response is an array
//! of chunks), or non-streamed (single JSON object), without ever blocking the client.

use super::{Usage, UsageParser};
use serde_json::Value;

/// Read buffer cap (memory safeguard; the `usageMetadata` block we actually need is tiny).
const MAX_BUFFER: usize = 16 * 1024 * 1024;
/// UTF-8 BOM — skipped at the start of the stream so it doesn't throw off format detection.
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

#[derive(Default, PartialEq)]
enum Mode {
    #[default]
    Unknown,
    /// SSE stream: `data: {chunk}` lines separated by blank lines (`alt=sse`).
    Sse,
    /// Single JSON object at the root (non-streamed `generateContent`).
    Raw,
    /// JSON array of chunks (streaming without `alt=sse`: `[ {chunk}, {chunk}, … ]`).
    JsonArray,
}

#[derive(Default)]
pub struct GeminiParser {
    /// Pending bytes: stitches SSE lines that were split across two chunks (and, in Raw/JsonArray
    /// mode, holds the entire body, which is only parsed at the end).
    buffer: Vec<u8>,
    mode: Mode,
    model: Option<String>,
    /// `promptTokenCount`: total input (already includes `cachedContentTokenCount`).
    prompt_tokens: Option<u64>,
    /// `candidatesTokenCount`: "visible" output (excludes reasoning).
    candidates_tokens: Option<u64>,
    /// `thoughtsTokenCount`: reasoning tokens, billed as output (often absent).
    thoughts_tokens: Option<u64>,
    /// `cachedContentTokenCount`: subset of the input served from cache (often absent).
    cached_tokens: Option<u64>,
}

impl GeminiParser {
    /// The format is identified from the first meaningful byte: `{` = non-streamed JSON,
    /// `[` = JSON array, anything else = SSE.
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

    /// SSE: process complete lines, keeping the partial remainder in the buffer.
    fn process_sse_lines(&mut self) {
        while let Some(pos) = self.buffer.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=pos).collect();
            let text = std::str::from_utf8(&line).unwrap_or("").trim();
            // Gemini only emits `data:` lines (no `event:`/`id:`).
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

    /// Applies a chunk (a `GenerateContentResponse` object). `usageMetadata` sits at the ROOT and
    /// carries cumulative TOTALS; it's only emitted on the last chunk when streaming. We therefore
    /// keep the LAST value seen — we never sum across chunks.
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

    /// Builds the normalized measurement from the accumulated counters.
    /// `tokens_out` = `candidatesTokenCount` + `thoughtsTokenCount` (reasoning billed as output).
    /// `cachedContentTokenCount` is ALREADY included in `promptTokenCount` (and thus `tokens_in`).
    fn build_usage(&self) -> Option<Usage> {
        if self.prompt_tokens.is_none()
            && self.candidates_tokens.is_none()
            && self.thoughts_tokens.is_none()
        {
            return None;
        }
        // Output = candidates + reasoning. We only add them together if at least one is present,
        // so we don't turn an "unknown" into a `Some(0)`.
        let tokens_out = match (self.candidates_tokens, self.thoughts_tokens) {
            (None, None) => None,
            // saturating_add: a hostile upstream could return counters close to u64::MAX; we
            // saturate instead of panicking (debug) or silently wrapping (release).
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

    /// Non-streamed: a single JSON object spanning the whole buffer.
    fn parse_raw(&self) -> Option<Usage> {
        let bytes = self.buffer.strip_prefix(BOM).unwrap_or(&self.buffer);
        let json: Value = serde_json::from_slice(bytes).ok()?;
        let mut tmp = GeminiParser::default();
        tmp.apply_chunk(&json);
        tmp.build_usage()
    }

    /// Streaming without `alt=sse`: the entire body is a JSON array of chunks. We parse it once
    /// the response is complete and keep the LAST `usageMetadata` (cumulative totals).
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
        // Memory safeguard: an abnormally large response (compromised upstream, or an SSE
        // "line" with no `\n`) must not grow the buffer without bound.
        if self.buffer.len() >= MAX_BUFFER {
            return;
        }
        self.buffer.extend_from_slice(chunk);
        self.detect_mode();
        if self.mode == Mode::Sse {
            self.process_sse_lines();
        }
        // In Raw/JsonArray mode we leave everything in the buffer and parse at the end, in usage().
    }

    fn usage(&self) -> Option<Usage> {
        match self.mode {
            Mode::Raw => self.parse_raw(),
            Mode::JsonArray => self.parse_json_array(),
            // In SSE mode the counters have already been accumulated chunk by chunk.
            Mode::Sse | Mode::Unknown => self.build_usage(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Gemini SSE stream (`alt=sse`): `data:` lines separated by blank lines, no `event:`.
    // `usageMetadata` only appears on the last chunk (finishReason=STOP) and carries the totals.
    const SSE: &str = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Salut\"}],\"role\":\"model\"}}],\"modelVersion\":\"gemini-2.5-flash\"}\n\
\n\
data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" !\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":12,\"candidatesTokenCount\":8,\"totalTokenCount\":25,\"thoughtsTokenCount\":5,\"cachedContentTokenCount\":4},\"modelVersion\":\"gemini-2.5-flash\"}\n\
\n";

    #[test]
    fn full_sse_stream() {
        let mut p = GeminiParser::default();
        p.feed(SSE.as_bytes());
        let u = p.usage().expect("a measurement");
        assert_eq!(u.provider.as_deref(), Some("gemini"));
        assert_eq!(u.model.as_deref(), Some("gemini-2.5-flash"));
        assert_eq!(u.tokens_in, Some(12)); // promptTokenCount (cache already included)
        assert_eq!(u.tokens_out, Some(13)); // candidates(8) + thoughts(5)
        assert_eq!(u.cache_read, Some(4)); // cachedContentTokenCount
        assert_eq!(u.cache_creation, None);
    }

    #[test]
    fn sse_split_across_two_chunks() {
        // Split the stream in two halfway through (often mid-line).
        let bytes = SSE.as_bytes();
        let mid = bytes.len() / 2;
        let mut p = GeminiParser::default();
        p.feed(&bytes[..mid]);
        p.feed(&bytes[mid..]);
        let u = p.usage().expect("a measurement");
        assert_eq!(u.tokens_in, Some(12));
        assert_eq!(u.tokens_out, Some(13));
        assert_eq!(u.cache_read, Some(4));
    }

    #[test]
    fn non_streamed_json() {
        // Non-streamed response: a single object, usageMetadata at the root. Here without cache
        // or reasoning (fields absent) -> cache_read = None, tokens_out = candidates only.
        let body = "{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Salut !\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":12,\"candidatesTokenCount\":8,\"totalTokenCount\":20},\"modelVersion\":\"gemini-2.5-pro\"}";
        let mut p = GeminiParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("a measurement");
        assert_eq!(u.tokens_in, Some(12));
        assert_eq!(u.tokens_out, Some(8));
        assert_eq!(u.cache_read, None);
        assert_eq!(u.model.as_deref(), Some("gemini-2.5-pro"));
    }

    #[test]
    fn json_array_stream() {
        // Streaming without alt=sse: the body is a JSON array of chunks. usageMetadata is only
        // present on the last one -> we keep its totals (we don't sum the chunks).
        let body = "[\n\
{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Sa\"}],\"role\":\"model\"}}],\"modelVersion\":\"gemini-2.5-flash\"},\n\
{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lut\"}],\"role\":\"model\"},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":7,\"candidatesTokenCount\":4,\"totalTokenCount\":11},\"modelVersion\":\"gemini-2.5-flash\"}\n\
]";
        let mut p = GeminiParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("a measurement");
        assert_eq!(u.tokens_in, Some(7));
        assert_eq!(u.tokens_out, Some(4));
        assert_eq!(u.model.as_deref(), Some("gemini-2.5-flash"));
    }

    #[test]
    fn no_usage_returns_none() {
        let mut p = GeminiParser::default();
        // A text chunk with no usageMetadata (the case for intermediate chunks while streaming).
        p.feed(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Salut\"}]}}]}\n\n");
        assert!(
            p.usage().is_none(),
            "no usageMetadata in the response -> no measurement"
        );
    }

    #[test]
    fn leading_whitespace_json_is_detected_as_raw() {
        let mut p = GeminiParser::default();
        p.feed(b"  \n {\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2},\"modelVersion\":\"m\"}");
        let u = p.usage().expect("measurement");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }

    #[test]
    fn json_with_bom_is_read_as_raw() {
        let mut p = GeminiParser::default();
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            b"{\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2},\"modelVersion\":\"m\"}",
        );
        p.feed(&bytes);
        let u = p.usage().expect("measurement despite the BOM");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }

    #[test]
    fn cache_is_already_counted_in_input() {
        // cachedContentTokenCount is a SUBSET of promptTokenCount: we report it as-is in
        // cache_read without subtracting it from tokens_in.
        let body = "{\"usageMetadata\":{\"promptTokenCount\":100,\"candidatesTokenCount\":20,\"cachedContentTokenCount\":80},\"modelVersion\":\"gemini-2.5-flash\"}";
        let mut p = GeminiParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("measurement");
        assert_eq!(u.tokens_in, Some(100));
        assert_eq!(u.cache_read, Some(80));
        assert_eq!(u.tokens_out, Some(20));
    }

    #[test]
    fn last_usage_wins_in_sse() {
        // Two consecutive usageMetadata blocks (cumulative totals): we keep the LAST one, we
        // don't sum them.
        let mut p = GeminiParser::default();
        p.feed(b"data: {\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":3},\"modelVersion\":\"m\"}\n\n");
        p.feed(b"data: {\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":9},\"modelVersion\":\"m\"}\n\n");
        let u = p.usage().expect("measurement");
        assert_eq!(u.tokens_in, Some(5));
        assert_eq!(u.tokens_out, Some(9)); // last value, not 3+9
    }
}
