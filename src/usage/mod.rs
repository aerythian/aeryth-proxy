//! Lire la consommation dans la réponse. Domaine pur (zéro réseau).
//! Un lecteur par format de fournisseur (SRP), tous derrière le même trait (OCP).

use serde::Serialize;

/// La mesure brute extraite d'une réponse. Le coût/CO2 sont calculés côté serveur.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Usage {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub tokens_in: Option<u64>,
    pub tokens_out: Option<u64>,
    /// Tokens de cache (Claude Code en utilise beaucoup) — comptent pour le coût.
    pub cache_creation: Option<u64>,
    pub cache_read: Option<u64>,
}

/// Avale les morceaux de réponse (appelé plusieurs fois), rend la mesure quand elle est prête.
pub trait UsageParser: Send {
    fn feed(&mut self, chunk: &[u8]);
    fn usage(&self) -> Option<Usage>;
}

pub mod anthropic;
pub mod google;
pub mod openai;
