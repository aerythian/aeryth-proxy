//! Fournisseur Google Gemini (API Generative Language). Reconnaît les requêtes
//! `generateContent`/`streamGenerateContent` et fabrique le lecteur Gemini. La base amont est
//! codée en dur (`https://generativelanguage.googleapis.com`) : comme `OpenAI`, c'est un amont
//! fixe. La clé API passe le plus souvent en paramètre de requête (`?key=…`) ; le relais transmet
//! le chemin et la query tels quels.

use super::Provider;
use crate::usage::google::GeminiParser;
use crate::usage::UsageParser;

/// Base de l'API Generative Language.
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
        // Routage par chemin (les deux verbes REST : non-stream et streaming) ou par hôte.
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
    fn id_est_gemini() {
        assert_eq!(Gemini::new().id(), "gemini");
    }

    #[test]
    fn base_par_defaut_codee_en_dur() {
        assert_eq!(
            Gemini::new().upstream_base(),
            "https://generativelanguage.googleapis.com"
        );
    }

    #[test]
    fn reconnait_generate_content() {
        let g = Gemini::new();
        assert!(g.matches(
            "generativelanguage.googleapis.com",
            "/v1beta/models/gemini-2.5-flash:generateContent"
        ));
    }

    #[test]
    fn reconnait_stream_generate_content() {
        let g = Gemini::new();
        assert!(g.matches(
            "127.0.0.1:8080",
            "/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        ));
    }

    #[test]
    fn reconnait_par_hote() {
        let g = Gemini::new();
        assert!(g.matches("generativelanguage.googleapis.com", "/autre"));
    }

    #[test]
    fn ignore_les_autres() {
        let g = Gemini::new();
        assert!(!g.matches("api.anthropic.com", "/v1/messages"));
    }

    #[test]
    fn url_amont_concatene_base_et_chemin() {
        let g = Gemini::new();
        assert_eq!(
            g.upstream_url("/v1beta/models/gemini-2.5-flash:generateContent"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent"
        );
    }
}
