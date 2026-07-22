//! The provider catalog — a **Registry pattern**. Built from the config at
//! startup; the handler queries it to route each request to the right `Provider`.
//! Adding a new AI provider means adding one line in `from_config` — the rest of the code is unchanged.

use super::anthropic::Anthropic;
use super::google::Gemini;
use super::openai::OpenAi;
use super::Provider;
use crate::config::Config;

pub struct Catalog {
    providers: Vec<Box<dyn Provider>>,
}

impl Catalog {
    pub fn from_config(config: &Config) -> Self {
        // Order only matters if `matches` implementations overlap — here they're disjoint
        // (by path / host). Anthropic keeps a configurable upstream (`AERYTH_UPSTREAM`, for dev/tests);
        // OpenAI and Gemini have a fixed base URL.
        let providers: Vec<Box<dyn Provider>> = vec![
            Box::new(Anthropic::new(config.upstream.clone())),
            Box::new(OpenAi::new()),
            Box::new(Gemini::new()),
        ];
        Self { providers }
    }

    /// Routes a request to the provider that recognizes it, or `None` if none does.
    /// This deliberately does NOT fall back to a default upstream: an unrecognized request is
    /// rejected by the handler (security — never forward a key to an upstream we haven't identified).
    pub fn route(&self, host: &str, path: &str) -> Option<&dyn Provider> {
        self.providers
            .iter()
            .find(|p| p.matches(host, path))
            .map(std::convert::AsRef::as_ref)
    }
}

#[cfg(test)]
mod tests {
    use super::Catalog;
    use crate::config::Config;

    fn config() -> Config {
        Config {
            port: 8080,
            upstream: "https://api.anthropic.com".to_string(),
            ingest_url: None,
            ingest_key: None,
        }
    }

    #[test]
    fn routes_to_the_correct_provider() {
        let catalog = Catalog::from_config(&config());
        assert!(catalog
            .route("127.0.0.1:8080", "/v1/messages")
            .is_some_and(|p| p.id() == "anthropic"));
        assert!(catalog
            .route("127.0.0.1:8080", "/v1/chat/completions")
            .is_some_and(|p| p.id() == "openai"));
        assert!(catalog
            .route(
                "127.0.0.1:8080",
                "/v1beta/models/gemini-2.5-flash:generateContent"
            )
            .is_some_and(|p| p.id() == "gemini"));
    }

    #[test]
    fn unknown_route_is_rejected() {
        let catalog = Catalog::from_config(&config());
        // Unrecognized path → None (the handler responds with an error, no blind forwarding).
        assert!(catalog.route("127.0.0.1:8080", "/unknown").is_none());
    }
}
