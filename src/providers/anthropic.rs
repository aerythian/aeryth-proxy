//! Fournisseur Anthropic (Claude). Reconnaît les requêtes Messages et fabrique le lecteur Anthropic.

use super::Provider;
use crate::usage::anthropic::AnthropicParser;
use crate::usage::UsageParser;

pub struct Anthropic {
    /// Base amont, configurable (défaut `https://api.anthropic.com`, surchargée en dev par `AERY_UPSTREAM`).
    base: String,
}

impl Anthropic {
    pub fn new(base: String) -> Self {
        Self { base }
    }
}

impl Provider for Anthropic {
    fn id(&self) -> &'static str {
        "anthropic"
    }

    fn matches(&self, host: &str, path: &str) -> bool {
        host.contains("anthropic") || path.starts_with("/v1/messages")
    }

    fn upstream_base(&self) -> &str {
        &self.base
    }

    fn new_parser(&self) -> Box<dyn UsageParser> {
        Box::new(AnthropicParser::default())
    }
}
