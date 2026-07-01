//! Fournisseur `OpenAI`. Reconnaît les requêtes Chat Completions et Responses, et fabrique le
//! lecteur `OpenAI`. La base amont est codée en dur (`https://api.openai.com`) : contrairement à
//! Anthropic (amont par défaut du relais, surchargeable en dev), `OpenAI` est ici un amont fixe.

use super::Provider;
use crate::usage::openai::OpenAiParser;
use crate::usage::UsageParser;

/// Base de l'API `OpenAI` (auth côté client : en-tête `Authorization: Bearer …`).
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
    fn reconnait_chat_completions() {
        let p = OpenAi::new();
        assert!(p.matches("127.0.0.1:8080", "/v1/chat/completions"));
    }

    #[test]
    fn reconnait_responses() {
        let p = OpenAi::new();
        assert!(p.matches("127.0.0.1:8080", "/v1/responses"));
    }

    #[test]
    fn reconnait_par_hote() {
        let p = OpenAi::new();
        assert!(p.matches("api.openai.com", "/quelconque"));
    }

    #[test]
    fn ignore_les_autres() {
        let p = OpenAi::new();
        assert!(!p.matches("api.anthropic.com", "/v1/messages"));
    }

    #[test]
    fn url_amont_complete() {
        let p = OpenAi::new();
        assert_eq!(
            p.upstream_url("/v1/chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
    }
}
