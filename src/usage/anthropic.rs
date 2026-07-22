//! Parser for the Anthropic (Claude) response format. Reads token usage from the
//! response, whether streamed (SSE) or non-streamed (JSON), without ever blocking the client.

use super::framing::{BodyReader, Shape};
use super::{Usage, UsageParser};
use serde_json::Value;

#[derive(Default)]
pub struct AnthropicParser {
    /// Buffers the body and hands back complete JSON payloads (see `usage::framing`).
    reader: BodyReader,
    model: Option<String>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation: Option<u64>,
    cache_read: Option<u64>,
}

impl AnthropicParser {
    fn apply_sse_event(&mut self, json: &Value) {
        match json.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(msg) = json.get("message") {
                    if let Some(m) = msg.get("model").and_then(Value::as_str) {
                        self.model = Some(m.to_string());
                    }
                    // Only overwrite what the event actually carries, exactly like the
                    // `message_delta` arm below: an absent field means "not stated here", not
                    // "zero" — assigning the `and_then` result outright would wipe a count
                    // already read if a second `message_start` ever came through.
                    if let Some(u) = msg.get("usage") {
                        for (field, slot) in [
                            ("input_tokens", &mut self.input_tokens),
                            ("output_tokens", &mut self.output_tokens),
                            ("cache_creation_input_tokens", &mut self.cache_creation),
                            ("cache_read_input_tokens", &mut self.cache_read),
                        ] {
                            if let Some(v) = u.get(field).and_then(Value::as_u64) {
                                *slot = Some(v);
                            }
                        }
                    }
                }
            }
            // message_delta counters are cumulative, so we keep the latest value seen.
            // Anthropic can refine both output and cache counts across deltas, so we read both.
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

    /// Non-stream: a single JSON object spanning the entire body.
    fn parse_object(&self) -> Option<Usage> {
        let json = self.reader.object()?;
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
        for event in self.reader.feed(chunk) {
            self.apply_sse_event(&event);
        }
    }

    fn usage(&self) -> Option<Usage> {
        if self.reader.shape() == Shape::Object {
            return self.parse_object();
        }
        // Anthropic never sends an array body; if one shows up, no counter was ever set
        // and we report nothing — same outcome as before, without a special case.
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
        let u = p.usage().expect("a usage reading");
        assert_eq!(u.provider.as_deref(), Some("anthropic"));
        assert_eq!(u.model.as_deref(), Some("claude-3-5-sonnet-20241022"));
        assert_eq!(u.tokens_in, Some(25));
        assert_eq!(u.tokens_out, Some(15)); // value from message_delta, not the initial 1
        assert_eq!(u.cache_read, Some(4));
    }

    #[test]
    fn sse_split_across_chunks() {
        // Split the stream in two at the midpoint (often lands mid-line).
        let bytes = SSE.as_bytes();
        let mid = bytes.len() / 2;
        let mut p = AnthropicParser::default();
        p.feed(&bytes[..mid]);
        p.feed(&bytes[mid..]);
        let u = p.usage().expect("a usage reading");
        assert_eq!(u.tokens_in, Some(25));
        assert_eq!(u.tokens_out, Some(15));
    }

    #[test]
    fn non_stream_json() {
        let body = "{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-3-5-sonnet-20241022\",\"content\":[{\"type\":\"text\",\"text\":\"Hi\"}],\"usage\":{\"input_tokens\":25,\"output_tokens\":15}}";
        let mut p = AnthropicParser::default();
        p.feed(body.as_bytes());
        let u = p.usage().expect("a usage reading");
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
            "no usage in the response -> no reading"
        );
    }

    #[test]
    fn handles_done_marker() {
        let mut p = AnthropicParser::default();
        p.feed(b"event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n\n");
        p.feed(b"data: [DONE]\n\n"); // the end-of-stream marker must not break parsing
        assert_eq!(p.usage().expect("a usage reading").tokens_out, Some(7));
    }

    #[test]
    fn json_with_leading_whitespace_is_raw() {
        let mut p = AnthropicParser::default();
        p.feed(b"  \n {\"type\":\"message\",\"model\":\"m\",\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}");
        let u = p.usage().expect("a usage reading");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }

    #[test]
    fn json_with_bom_is_read_as_raw() {
        let mut p = AnthropicParser::default();
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            b"{\"type\":\"message\",\"model\":\"m\",\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}",
        );
        p.feed(&bytes);
        let u = p.usage().expect("a usage reading despite the BOM");
        assert_eq!(u.tokens_in, Some(3));
        assert_eq!(u.tokens_out, Some(2));
    }

    #[test]
    fn cache_read_from_message_delta() {
        let mut p = AnthropicParser::default();
        p.feed(b"data: {\"type\":\"message_start\",\"message\":{\"model\":\"m\",\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n");
        p.feed(b"data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":9,\"cache_read_input_tokens\":7}}\n\n");
        let u = p.usage().expect("a usage reading");
        assert_eq!(u.tokens_out, Some(9));
        assert_eq!(u.cache_read, Some(7));
    }
}
