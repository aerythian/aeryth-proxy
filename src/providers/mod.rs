//! Les fournisseurs d'IA derrière une interface commune — **pattern Strategy**.
//! Chaque fournisseur sait : reconnaître ses requêtes, son amont, et fabriquer son lecteur
//! de conso. Ajouter une IA = un fichier `providers/<x>.rs` + une ligne au `Catalog` ; rien
//! d'autre ne change (principe ouvert/fermé).

use crate::usage::UsageParser;

pub trait Provider: Send + Sync {
    /// Identifiant court ("anthropic", "openai", …).
    fn id(&self) -> &'static str;

    /// Cette requête est-elle pour ce fournisseur ? (routage par hôte/chemin)
    fn matches(&self, host: &str, path: &str) -> bool;

    /// Base de l'API amont (ex. "<https://api.anthropic.com>").
    fn upstream_base(&self) -> &str;

    /// Fabrique un lecteur de conso neuf pour une réponse — **pattern Factory Method**.
    fn new_parser(&self) -> Box<dyn UsageParser>;

    /// URL amont complète = base + chemin de la requête. (méthode fournie, commune à tous)
    fn upstream_url(&self, path: &str) -> String {
        format!("{}{}", self.upstream_base().trim_end_matches('/'), path)
    }
}

pub mod anthropic;
pub mod catalog;
pub mod google;
pub mod openai;
