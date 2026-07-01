//! Le catalogue des fournisseurs — **pattern Registry**. Construit depuis la config au
//! démarrage ; le handler l'interroge pour router chaque requête vers le bon `Provider`.
//! Ajouter une IA = une ligne dans `from_config`, le reste du code est inchangé.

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
        // L'ordre n'importe que pour des `matches` qui se recouvriraient — ici ils sont disjoints
        // (par chemin / hôte). Anthropic garde un amont configurable (`AERY_UPSTREAM`, dev/tests) ;
        // OpenAI et Gemini ont une base fixe.
        let providers: Vec<Box<dyn Provider>> = vec![
            Box::new(Anthropic::new(config.upstream.clone())),
            Box::new(OpenAi::new()),
            Box::new(Gemini::new()),
        ];
        Self { providers }
    }

    /// Route une requête vers le fournisseur qui la reconnaît, ou `None` si aucun.
    /// On NE replie PAS sur un amont par défaut : une requête non reconnue est rejetée par le
    /// handler (sécurité — jamais de forward d'une clé vers un amont qu'on n'a pas identifié).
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
    fn route_vers_le_bon_fournisseur() {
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
    fn route_inconnue_rejetee() {
        let catalog = Catalog::from_config(&config());
        // chemin non reconnu → None (le handler répondra une erreur, pas de forward aveugle).
        assert!(catalog.route("127.0.0.1:8080", "/inconnu").is_none());
    }
}
