//! Response-body framing, shared by every provider parser.
//!
//! Reading token usage splits in two: **framing** (what shape is this body, and where does one
//! JSON payload end?) and **interpretation** (what do these fields mean?). Only the second half
//! differs per provider — the first was copied verbatim into all three parsers, so a fix to the
//! chunk-splitting had to be made three times to hold.
//!
//! This type owns the framing half: it buffers bytes as they arrive, identifies the shape from
//! the first meaningful byte, and hands back complete JSON payloads. It never looks inside them.

use serde_json::Value;

/// Read buffer cap (memory safeguard; the `usage` block we actually need is tiny).
/// Past this point we stop buffering: a hostile upstream, or an SSE "line" that never
/// terminates, must not grow the buffer without bound.
const MAX_BUFFER: usize = 16 * 1024 * 1024;

/// UTF-8 BOM — skipped at the start of the body so it doesn't throw off shape detection.
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// How the upstream is delivering the response body.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub enum Shape {
    /// Nothing meaningful read yet.
    #[default]
    Unknown,
    /// `data: {…}` lines separated by blank lines.
    Sse,
    /// A single JSON object at the root (non-streamed).
    Object,
    /// A JSON array of chunks (streaming without SSE — Gemini does this).
    Array,
}

/// Buffers the response body and hands out complete JSON payloads.
#[derive(Default)]
pub struct BodyReader {
    /// Pending bytes. In `Sse` shape, holds only the trailing partial line; in the others,
    /// the whole body (parsed at the end, once complete).
    buffer: Vec<u8>,
    shape: Shape,
}

impl BodyReader {
    /// Feeds a chunk and returns the JSON payloads of every `data:` line it completed.
    /// Empty for a non-SSE body — those are parsed at the end, via [`object`] or [`array`].
    ///
    /// [`object`]: Self::object
    /// [`array`]: Self::array
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Value> {
        if self.buffer.len() >= MAX_BUFFER {
            return Vec::new();
        }
        self.buffer.extend_from_slice(chunk);
        self.consume_bom();
        self.detect_shape();
        if self.shape == Shape::Sse {
            self.take_sse_events()
        } else {
            Vec::new()
        }
    }

    pub fn shape(&self) -> Shape {
        self.shape
    }

    /// The whole body as a single JSON object ([`Shape::Object`]).
    pub fn object(&self) -> Option<Value> {
        serde_json::from_slice(self.body()).ok()
    }

    /// The chunks of a JSON array body ([`Shape::Array`]).
    pub fn array(&self) -> Option<Vec<Value>> {
        match serde_json::from_slice(self.body()).ok()? {
            Value::Array(chunks) => Some(chunks),
            _ => None,
        }
    }

    /// The buffered body.
    fn body(&self) -> &[u8] {
        &self.buffer
    }

    /// Eats a leading BOM, once, out of the buffer itself.
    ///
    /// Skipping it only at shape detection isn't enough: the bytes stay in the buffer, and
    /// `str::trim` does **not** strip U+FEFF (it isn't whitespace in Unicode), so the first SSE
    /// line would read `\u{FEFF}data: …` and never match — losing the one event that carries the
    /// input token count. Removing it at the source means nothing downstream has to know.
    fn consume_bom(&mut self) {
        // A BOM can only sit at the very head, so there is nothing to do once the shape is known.
        if self.shape == Shape::Unknown && self.buffer.starts_with(BOM) {
            self.buffer.drain(..BOM.len());
        }
    }

    /// The shape is identified from the first meaningful byte: `{` = one object, `[` = an
    /// array, anything else = SSE. Decided once, then left alone.
    fn detect_shape(&mut self) {
        if self.shape != Shape::Unknown {
            return;
        }
        // A BOM can arrive split across two chunks. While the buffer is still a strict prefix of
        // one we cannot tell it from a body that genuinely starts with those bytes, and guessing
        // would lock the shape onto a half-read marker for the whole response — so we wait.
        if !self.buffer.is_empty() && BOM.starts_with(&self.buffer) {
            return;
        }
        for &b in self.body() {
            self.shape = match b {
                b' ' | b'\r' | b'\n' | b'\t' => continue,
                b'{' => Shape::Object,
                b'[' => Shape::Array,
                _ => Shape::Sse,
            };
            return;
        }
    }

    /// Drains every complete line, keeping any partial trailing one for the next chunk.
    /// Lines are read straight out of the buffer and drained in one pass at the end, so a
    /// long stream doesn't allocate a `Vec` per line.
    fn take_sse_events(&mut self) -> Vec<Value> {
        let mut events = Vec::new();
        let mut consumed = 0;
        while let Some(offset) = self.buffer[consumed..].iter().position(|&b| b == b'\n') {
            let end = consumed + offset;
            let line = std::str::from_utf8(&self.buffer[consumed..=end])
                .unwrap_or("")
                .trim();
            consumed = end + 1;
            let Some(payload) = line.strip_prefix("data:").map(str::trim) else {
                continue; // `event:` / `id:` / blank line — framing only, nothing to read
            };
            // End-of-stream sentinel: not JSON, and its absence must not break anything.
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            if let Ok(json) = serde_json::from_str::<Value>(payload) {
                events.push(json);
            }
        }
        self.buffer.drain(..consumed);
        events
    }
}

#[cfg(test)]
mod tests {
    use super::{BodyReader, Shape, MAX_BUFFER};

    #[test]
    fn splits_sse_lines_and_ignores_framing_lines() {
        let mut r = BodyReader::default();
        let events = r.feed(b"event: ping\ndata: {\"a\":1}\n\ndata: [DONE]\n\n");
        assert_eq!(r.shape(), Shape::Sse);
        assert_eq!(events.len(), 1, "only the data: payload counts");
        assert_eq!(events[0]["a"], 1);
    }

    #[test]
    fn stitches_a_line_split_across_chunks() {
        let mut r = BodyReader::default();
        assert!(
            r.feed(b"data: {\"a\":").is_empty(),
            "partial line: nothing yet"
        );
        let events = r.feed(b"1}\n\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["a"], 1);
    }

    #[test]
    fn detects_object_and_array_bodies_through_bom_and_whitespace() {
        let mut object = BodyReader::default();
        assert!(object.feed(b"  \n {\"usage\":{}}").is_empty());
        assert_eq!(object.shape(), Shape::Object);
        assert!(object.object().is_some());

        let mut array = BodyReader::default();
        let mut body = vec![0xEF, 0xBB, 0xBF];
        body.extend_from_slice(b"[{\"a\":1},{\"a\":2}]");
        assert!(array.feed(&body).is_empty());
        assert_eq!(array.shape(), Shape::Array);
        assert_eq!(array.array().expect("an array body").len(), 2);
    }

    #[test]
    fn ignores_a_malformed_payload_without_losing_the_next_one() {
        let mut r = BodyReader::default();
        let events = r.feed(b"data: {not json}\ndata: {\"a\":2}\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["a"], 2);
    }

    /// `str::trim` does not strip U+FEFF, so a BOM left in the buffer would make the first
    /// `data:` line unmatchable — for Anthropic, that is the line carrying the input tokens.
    #[test]
    fn a_bom_does_not_swallow_the_first_sse_event() {
        let mut r = BodyReader::default();
        let mut body = vec![0xEF, 0xBB, 0xBF];
        body.extend_from_slice(b"data: {\"a\":1}\n\n");

        let events = r.feed(&body);

        assert_eq!(r.shape(), Shape::Sse);
        assert_eq!(events.len(), 1, "the first event survives the BOM");
        assert_eq!(events[0]["a"], 1);
    }

    /// A BOM cut across a chunk boundary must not be mistaken for the start of an SSE body:
    /// the shape is decided once, so guessing early would misread the whole response.
    #[test]
    fn a_bom_split_across_chunks_still_yields_an_object() {
        let mut r = BodyReader::default();

        assert!(r.feed(&[0xEF]).is_empty());
        assert_eq!(r.shape(), Shape::Unknown, "not enough to decide yet");
        assert!(r.feed(&[0xBB]).is_empty());
        assert_eq!(r.shape(), Shape::Unknown);
        assert!(r.feed(b"\xBF{\"usage\":{\"input_tokens\":3}}").is_empty());

        assert_eq!(r.shape(), Shape::Object);
        assert_eq!(
            r.object().expect("a JSON object")["usage"]["input_tokens"],
            3
        );
    }

    /// The buffer cap is the only thing bounding memory against a hostile upstream, so it is
    /// worth pinning: past it, bytes are dropped instead of accumulated.
    #[test]
    fn buffering_stops_at_the_cap() {
        let mut r = BodyReader::default();
        r.feed(b"data: ");
        r.feed(&vec![b'x'; MAX_BUFFER]);
        let before = r.buffer.len();

        let events = r.feed(b"\ndata: {\"a\":1}\n");

        assert_eq!(
            r.buffer.len(),
            before,
            "nothing more is buffered past the cap"
        );
        assert!(events.is_empty(), "and nothing more is parsed out of it");
    }
}
