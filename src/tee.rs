//! Duplication du flux de réponse. Renvoie chaque morceau au client TOUT en donnant une
//! copie au lecteur de conso. Le `tee` ignore le sens des octets ; c'est `usage` qui lit.
//!
//! La mesure est remise au callback (fourni par le handler) **au plus une fois** : à la fin
//! normale du flux, ou — pour ne rien perdre — au `Drop` si le client coupe avant la fin.

use crate::usage::{Usage, UsageParser};
use axum::body::Body;
use axum::http::HeaderName;
use axum::response::Response;
use bytes::Bytes;
use futures::Stream;
use std::pin::Pin;
use std::task::{Context, Poll};

/// Ce que le `tee` fait de la mesure une fois le flux fini (logguer, envoyer au serveur…).
/// Défini par le handler ; le `tee` ne sait pas ce qu'il y a dedans.
type OnUsage = Box<dyn FnOnce(Usage) + Send>;

/// Plafond de la réponse renvoyée au client (anti-bombe de décompression) : reqwest décompresse
/// gzip/brotli en flux, on coupe au-delà pour ne pas matérialiser des Go depuis un corps minuscule.
const MAX_RESPONSE: usize = 128 * 1024 * 1024;

/// Le flux amont, instrumenté : à chaque morceau on nourrit le lecteur ; à la fin, le callback.
struct TeeStream {
    inner: Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    parser: Box<dyn UsageParser>,
    on_usage: Option<OnUsage>,
    /// Octets déjà renvoyés au client — pour borner une réponse géante (bombe de décompression).
    sent: usize,
}

impl TeeStream {
    /// Remet la mesure au callback — **au plus une fois** (le callback est consommé via `take`).
    /// Appelé à la fin du flux ET au `Drop` : si le client coupe en plein milieu, la mesure
    /// déjà lue (p. ex. les tokens d'entrée vus dans `message_start`) n'est pas perdue.
    fn flush(&mut self) {
        let Some(cb) = self.on_usage.take() else {
            return;
        };
        if let Some(u) = self.parser.usage() {
            cb(u);
        } else {
            tracing::debug!("pas de conso lisible dans la réponse");
        }
    }
}

impl Stream for TeeStream {
    type Item = reqwest::Result<Bytes>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => {
                // Lecture passive : ne peut pas casser ni retarder le morceau renvoyé au client.
                this.parser.feed(&bytes);
                this.sent = this.sent.saturating_add(bytes.len());
                if this.sent > MAX_RESPONSE {
                    // Réponse anormalement grosse (probable bombe de décompression d'un amont
                    // hostile) : on coupe le flux et on remonte la mesure lue jusque-là.
                    tracing::warn!(
                        "réponse amont > {} Mo — flux coupé (anti-bombe de décompression)",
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
        // Filet de sécurité : si le flux n'a pas été lu jusqu'au bout (client déconnecté),
        // on remonte quand même la mesure. No-op si `flush` a déjà eu lieu en fin de flux.
        self.flush();
    }
}

/// Renvoie la réponse amont au client, en lisant la conso au passage.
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
            continue; // axum recalcule transfer-encoding / content-length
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

    /// Le client lit un morceau puis coupe (drop) avant la fin → la mesure doit quand même remonter.
    #[tokio::test]
    async fn la_mesure_remonte_meme_si_le_client_coupe() {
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

        // on lit UN morceau (le client a reçu des données) puis on coupe sans aller jusqu'au bout
        let _ = tee.next().await;
        drop(tee);

        let got = captured.lock().unwrap().clone();
        assert_eq!(
            got.expect("la mesure doit être remontée au drop").tokens_in,
            Some(7)
        );
    }
}
