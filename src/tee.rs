//! Duplicates the response stream. Forwards each chunk to the client WHILE also
//! feeding a copy to the usage reader. The `tee` doesn't care about the meaning of the
//! bytes — that's `usage`'s job to interpret.
//!
//! The measurement is handed to the callback (supplied by the handler) **at most once**:
//! either at the normal end of the stream, or — so nothing is lost — on `Drop` if the
//! client disconnects before the stream finishes.

use crate::usage::{Usage, UsageParser};
use axum::body::Body;
use axum::http::HeaderName;
use axum::response::Response;
use bytes::Bytes;
use futures::Stream;
use std::pin::Pin;
use std::task::{Context, Poll};

/// What the `tee` does with the measurement once the stream ends (log it, send it to the
/// server, etc.). Defined by the handler; the `tee` has no idea what's inside it.
type OnUsage = Box<dyn FnOnce(Usage) + Send>;

/// Cap on the response forwarded to the client (decompression-bomb guard): reqwest
/// decompresses gzip/brotli on the fly, so we cut off beyond this point to avoid
/// materializing gigabytes from a tiny upstream body.
const MAX_RESPONSE: usize = 128 * 1024 * 1024;

/// The instrumented upstream stream: each chunk feeds the reader; at the end, the callback fires.
struct TeeStream {
    inner: Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    parser: Box<dyn UsageParser>,
    on_usage: Option<OnUsage>,
    /// Bytes already forwarded to the client — used to cap an oversized response
    /// (decompression bomb).
    sent: usize,
}

impl TeeStream {
    /// Hands the measurement to the callback — **at most once** (the callback is consumed
    /// via `take`). Called both at the end of the stream AND on `Drop`: if the client
    /// disconnects midway, the measurement already read (e.g. input tokens seen in
    /// `message_start`) is not lost.
    fn flush(&mut self) {
        let Some(cb) = self.on_usage.take() else {
            return;
        };
        if let Some(u) = self.parser.usage() {
            cb(u);
        } else {
            tracing::debug!("no readable usage data in the response");
        }
    }
}

impl Stream for TeeStream {
    type Item = reqwest::Result<Bytes>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => {
                // Passive read: cannot break or delay the chunk forwarded to the client.
                this.parser.feed(&bytes);
                this.sent = this.sent.saturating_add(bytes.len());
                if this.sent > MAX_RESPONSE {
                    // Abnormally large response (likely a decompression bomb from a
                    // hostile upstream): cut the stream and surface the measurement
                    // read so far.
                    tracing::warn!(
                        "upstream response > {} MB — stream cut off (decompression-bomb guard)",
                        MAX_RESPONSE / (1024 * 1024)
                    );
                    this.flush();
                    return Poll::Ready(None);
                }
                Poll::Ready(Some(Ok(bytes)))
            }
            Poll::Ready(Some(Err(e))) => Poll::Ready(Some(Err(e))),
            Poll::Ready(None) => {
                this.flush();
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl Drop for TeeStream {
    fn drop(&mut self) {
        // Safety net: if the stream wasn't read to completion (client disconnected),
        // still surface the measurement. No-op if `flush` already ran at end of stream.
        self.flush();
    }
}

/// Forwards the upstream response to the client, reading the usage data along the way.
pub fn relay_stream(
    upstream: reqwest::Response,
    parser: Box<dyn UsageParser>,
    on_usage: OnUsage,
) -> Response {
    let status = upstream.status();
    let headers = upstream.headers().clone();

    let tee = TeeStream {
        inner: Box::pin(upstream.bytes_stream()),
        parser,
        on_usage: Some(on_usage),
        sent: 0,
    };

    let mut response = Response::new(Body::from_stream(tee));
    *response.status_mut() = status;

    let out = response.headers_mut();
    for (name, value) in &headers {
        if is_hop_by_hop(name) {
            continue; // axum recomputes transfer-encoding / content-length
        }
        out.insert(name.clone(), value.clone());
    }
    response
}

fn is_hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection" | "content-length" | "transfer-encoding" | "keep-alive" | "upgrade"
    )
}

#[cfg(test)]
mod tests {
    use super::{TeeStream, Usage};
    use crate::usage::anthropic::AnthropicParser;
    use bytes::Bytes;
    use futures::StreamExt;
    use std::sync::{Arc, Mutex};

    /// The client reads one chunk then disconnects (drop) before the end → the measurement
    /// must still be surfaced.
    #[tokio::test]
    async fn usage_is_flushed_even_when_client_disconnects() {
        let sse = b"event: message_start\n\
data: {\"type\":\"message_start\",\"message\":{\"model\":\"m\",\"usage\":{\"input_tokens\":7,\"output_tokens\":1}}}\n\n"
            .to_vec();
        let inner = futures::stream::iter(vec![Ok::<_, reqwest::Error>(Bytes::from(sse))]);

        let captured: Arc<Mutex<Option<Usage>>> = Arc::new(Mutex::new(None));
        let sink = captured.clone();
        let mut tee = TeeStream {
            inner: Box::pin(inner),
            parser: Box::new(AnthropicParser::default()),
            on_usage: Some(Box::new(move |u| *sink.lock().unwrap() = Some(u))),
            sent: 0,
        };

        // read ONE chunk (the client received data) then disconnect without reaching the end
        let _ = tee.next().await;
        drop(tee);

        let got = captured.lock().unwrap().clone();
        assert_eq!(
            got.expect("usage should be flushed on drop").tokens_in,
            Some(7)
        );
    }
}
