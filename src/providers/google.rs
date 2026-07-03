//! Google Gemini provider (Generative Language API). Recognizes
//! `generateContent`/`streamGenerateContent` requests and builds the Gemini parser. The upstream
//! base is hardcoded (`https://generativelanguage.googleapis.com`): like `OpenAI`, this is a
//! fixed upstream. The API key is most commonly passed as a query parameter (`?key=…`); the
//! relay forwards the path and query string as-is.

use super::Provider;
use crate::usage::google::GeminiParser;
use crate::usage::UsageParser;

/// Base URL of the Generative Language API.
const UPSTREAM_BASE: &str = "https://generativelanguage.googleapis.com";

#[derive(Default)]
pub struct Gemini;

impl Gemini {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl Provider for Gemini {
    fn id(&self) -> &'static str {
        "gemini"
    }

    fn matches(&self, host: &str, path: &str) -> bool {
        // Route by path (both REST verbs: non-streaming and streaming) or by host.
        path.contains(":generateContent")
            || path.contains(":streamGenerateContent")
            || path.starts_with("/v1beta/")
            || host.contains("generativelanguage")
    }

    fn upstream_base(&self) -> &str {
        UPSTREAM_BASE
    }

    fn new_parser(&self) -> Box<dyn UsageParser> {
        Box::new(GeminiParser::default())
    }
}

#[cfg(test)]
mod tests {
    use super::Gemini;
    use crate::providers::Provider;

    #[test]
    fn id_is_gemini() {
        assert_eq!(Gemini::new().id(), "gemini");
    }

    #[test]
    fn default_base_is_hardcoded() {
        assert_eq!(
            Gemini::new().upstream_base(),
            "https://generativelanguage.googleapis.com"
        );
    }

    #[test]
    fn recognizes_generate_content() {
        let g = Gemini::new();
        assert!(g.matches(
            "generativelanguage.googleapis.com",
            "/v1beta/models/gemini-2.5-flash:generateContent"
        ));
    }

    #[test]
    fn recognizes_stream_generate_content() {
        let g = Gemini::new();
        assert!(g.matches(
            "127.0.0.1:8080",
            "/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        ));
    }

    #[test]
    fn recognizes_by_host() {
        let g = Gemini::new();
        assert!(g.matches("generativelanguage.googleapis.com", "/other"));
    }

    #[test]
    fn ignores_other_hosts() {
        let g = Gemini::new();
        assert!(!g.matches("api.anthropic.com", "/v1/messages"));
    }

    #[test]
    fn upstream_url_concatenates_base_and_path() {
        let g = Gemini::new();
        assert_eq!(
            g.upstream_url("/v1beta/models/gemini-2.5-flash:generateContent"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent"
        );
    }
}
