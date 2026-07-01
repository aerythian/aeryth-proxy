//! Réglages : valeurs par défaut < fichier `~/.aery/config.toml` < variables d'environnement.
//! Le fichier peut être posé par l'utilisateur (ou, à terme, par `aery setup`) ; sinon les
//! variables d'environnement suffisent.

use std::env;
use std::path::{Path, PathBuf};
use toml_edit::DocumentMut;

pub struct Config {
    /// Port d'écoute du relais.
    pub port: u16,
    /// Amont par défaut (Anthropic). Le routage multi-IA passe par le catalogue.
    pub upstream: String,
    /// Serveur d'ingestion + clé locale (envoi des mesures au cloud).
    pub ingest_url: Option<String>,
    pub ingest_key: Option<String>,
}

/// Emplacement du fichier de config : `~/.aery/config.toml`.
pub fn config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join(".aery")
        .join("config.toml")
}

/// `true` si l'URL est en https, ou en http vers localhost (toléré en dev/tests). Sert à refuser
/// qu'un secret (clé API vers l'amont, secret d'ingestion) parte en clair vers un hôte distant.
pub fn is_tls_safe(url: &str) -> bool {
    if url.starts_with("https://") {
        return true;
    }
    if let Some(rest) = url.strip_prefix("http://") {
        let host = rest.split(['/', ':']).next().unwrap_or("");
        return matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]");
    }
    false
}

/// Écrit (ou met à jour) les identifiants d'ingestion dans `~/.aery/config.toml`, en **préservant**
/// les autres réglages déjà présents (port, amont). Utilisé par `aery setup`.
pub fn write_ingest(ingest_url: &str, ingest_key: &str) -> anyhow::Result<()> {
    // Le jeton `aery setup` est une entrée NON FIABLE : on valide l'URL d'ingestion AVANT de
    // l'écrire (sinon un jeton malveillant ferait POSTer les mesures vers un hôte arbitraire — SSRF).
    anyhow::ensure!(
        is_tls_safe(ingest_url),
        "URL d'ingestion non sécurisée : {ingest_url} — exige https:// (http:// seulement vers localhost)."
    );
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut doc = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.parse::<DocumentMut>().ok())
        .unwrap_or_default();
    doc["ingest_url"] = toml_edit::value(ingest_url);
    doc["ingest_key"] = toml_edit::value(ingest_key);
    std::fs::write(&path, doc.to_string())?;
    // Le fichier contient le secret d'ingestion → lisible par le seul propriétaire (Unix).
    restrict_to_owner(&path);
    Ok(())
}

/// Restreint un fichier (et son dossier) au seul propriétaire. Unix : 0600 / 0700 ; best-effort.
#[cfg(unix)]
fn restrict_to_owner(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    if let Some(dir) = path.parent() {
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
}

/// Sur Windows, le fichier hérite des ACL du profil utilisateur (déjà restreint au compte).
#[cfg(not(unix))]
fn restrict_to_owner(_path: &Path) {}

impl Config {
    /// Charge la config : défauts, recouverts par le fichier, recouverts par les variables d'env.
    pub fn load() -> anyhow::Result<Self> {
        let file = FileConfig::read();
        let upstream = env::var("AERY_UPSTREAM")
            .ok()
            .or(file.upstream)
            .unwrap_or_else(|| "https://api.anthropic.com".to_string());
        // Sécurité : on relaie la clé API du client vers l'amont. On exige TLS (sauf localhost,
        // toléré en dev/tests), sinon la clé transiterait en clair sur le réseau.
        anyhow::ensure!(
            is_tls_safe(&upstream),
            "amont non sécurisé : {upstream} — exige https:// (http:// seulement vers localhost), sinon la clé API transiterait en clair."
        );
        // Défense en profondeur : une URL d'ingestion non sûre (config éditée à la main) est
        // ignorée plutôt qu'utilisée — on n'envoie jamais les mesures en clair vers un hôte distant.
        let ingest_url = env::var("AERY_INGEST_URL")
            .ok()
            .or(file.ingest_url)
            .filter(|u| {
                let ok = is_tls_safe(u);
                if !ok {
                    tracing::warn!("ingest_url non sécurisée ({u}) — ingestion désactivée");
                }
                ok
            });
        Ok(Self {
            port: env::var("PROXY_PORT")
                .ok()
                .and_then(|s| s.parse().ok())
                .or(file.port)
                .unwrap_or(8080),
            upstream,
            ingest_url,
            ingest_key: env::var("AERY_INGEST_KEY").ok().or(file.ingest_key),
        })
    }
}

/// Ce qu'on a pu lire du fichier (tout est optionnel).
#[derive(Default)]
struct FileConfig {
    port: Option<u16>,
    upstream: Option<String>,
    ingest_url: Option<String>,
    ingest_key: Option<String>,
}

impl FileConfig {
    fn read() -> Self {
        let Ok(text) = std::fs::read_to_string(config_path()) else {
            return Self::default();
        };
        let Ok(doc) = text.parse::<DocumentMut>() else {
            return Self::default();
        };
        let get_str = |key: &str| {
            doc.get(key)
                .and_then(toml_edit::Item::as_str)
                .map(String::from)
        };
        Self {
            port: doc
                .get("port")
                .and_then(toml_edit::Item::as_integer)
                .and_then(|n| u16::try_from(n).ok()),
            upstream: get_str("upstream"),
            ingest_url: get_str("ingest_url"),
            ingest_key: get_str("ingest_key"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_tls_safe;

    #[test]
    fn tls_safe_accepte_https_et_localhost() {
        assert!(is_tls_safe("https://api.anthropic.com"));
        assert!(is_tls_safe("https://ingest.aery.com/v1/w/a/b/events"));
        assert!(is_tls_safe("http://localhost:3000/x"));
        assert!(is_tls_safe("http://127.0.0.1:8080"));
    }

    #[test]
    fn tls_safe_refuse_http_distant_et_inconnu() {
        assert!(!is_tls_safe("http://attacker.tld/collect"));
        assert!(!is_tls_safe("http://169.254.169.254/latest/meta-data/"));
        assert!(!is_tls_safe("ftp://x"));
        assert!(!is_tls_safe(""));
    }
}
