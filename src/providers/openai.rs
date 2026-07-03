//! `OpenAI` provider. Recognizes Chat Completions and Responses requests, and builds the
//! `OpenAI` parser. The upstream base is hardcoded (`https://api.openai.com`): unlike
//! Anthropic (the relay's default upstream, overridable in dev), `OpenAI` is a fixed upstream here.

use super::Provider;
use crate::usage::openai::OpenAiParser;
use crate::usage::UsageParser;

/// `OpenAI` API base (client-side auth: `Authorization: Bearer …` header).
const UPSTREAM_BASE: &str = "https://api.openai.com";

#[derive(Default)]
pub struct OpenAi;

impl OpenAi {
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl Provider for OpenAi {
    fn id(&self) -> &'static str {
        "openai"
    }

    fn matches(&self, host: &str, path: &str) -> bool {
        host.contains("openai")
            || path.starts_with("/v1/chat/completions")
            || path.starts_with("/v1/responses")
    }

    fn upstream_base(&self) -> &str {
        UPSTREAM_BASE
    }

    fn new_parser(&self) -> Box<dyn UsageParser> {
        Box::new(OpenAiParser::default())
    }
}

#[cfg(test)]
mod tests {
    use super::OpenAi;
    use crate::providers::Provider;

    #[test]
    fn matches_chat_completions() {
        let p = OpenAi::new();
        assert!(p.matches("127.0.0.1:8080", "/v1/chat/completions"));
    }

    #[test]
    fn matches_responses() {
        let p = OpenAi::new();
        assert!(p.matches("127.0.0.1:8080", "/v1/responses"));
    }

    #[test]
    fn matches_by_host() {
        let p = OpenAi::new();
        assert!(p.matches("api.openai.com", "/whatever"));
    }

    #[test]
    fn ignores_other_providers() {
        let p = OpenAi::new();
        assert!(!p.matches("api.anthropic.com", "/v1/messages"));
    }

    #[test]
    fn builds_full_upstream_url() {
        let p = OpenAi::new();
        assert_eq!(
            p.upstream_url("/v1/chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
    }
}
