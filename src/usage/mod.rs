//! Extracts usage data from the response. Pure domain logic (zero networking).
//! One parser per provider format (SRP), all behind the same trait (OCP).

use serde::Serialize;

/// The raw measurement extracted from a response. Cost/CO2 are computed server-side.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Usage {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    /// Cache tokens (Claude Code uses a lot of these) — they count toward cost.
    pub cache_creation: Option<u64>,
    pub cache_read: Option<u64>,
}

/// Consumes response chunks (called multiple times), yields the measurement once ready.
pub trait UsageParser: Send {
    fn feed(&mut self, chunk: &[u8]);
    fn usage(&self) -> Option<Usage>;
}

pub mod anthropic;
pub mod framing;
pub mod google;
pub mod openai;
