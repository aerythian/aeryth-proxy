//! Adaptateur Codex : branche via un provider `aery` dans `~/.codex/config.toml`.
//! Suit le schéma `model_providers.<id>` documenté par Codex. On édite le TOML avec
//! `toml_edit` (les commentaires et la mise en forme existants sont préservés).
//! NB : à confirmer sur une machine où Codex est réellement installé.

use super::state::{self, Recorded};
use super::{which, Change, Tool, Wired};
use std::path::{Path, PathBuf};
use toml_edit::{value, DocumentMut};

const PROVIDER: &str = "aery";

pub struct Codex {
    home: PathBuf,
}

impl Codex {
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }

    fn config_path(&self) -> PathBuf {
        self.home.join(".codex").join("config.toml")
    }

    /// Lit la config (document vide si le fichier n'existe pas).
    fn read(&self) -> anyhow::Result<DocumentMut> {
        let path = self.config_path();
        if !path.exists() {
            return Ok(DocumentMut::new());
        }
        Ok(std::fs::read_to_string(&path)?.parse::<DocumentMut>()?)
    }

    fn active_base_url(&self) -> Option<String> {
        let doc = self.read().ok()?;
        doc.get("model_providers")?
            .get(PROVIDER)?
            .get("base_url")?
            .as_str()
            .map(String::from)
    }
}

fn write_doc(path: &Path, doc: &DocumentMut) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, doc.to_string())?;
    Ok(())
}

impl Tool for Codex {
    fn id(&self) -> &'static str {
        "codex"
    }

    fn name(&self) -> &'static str {
        "Codex"
    }

    fn detect(&self) -> bool {
        self.home.join(".codex").is_dir() || which("codex")
    }

    fn wired(&self) -> Wired {
        match self.active_base_url() {
            Some(url) => Wired::On(url),
            None => Wired::Off,
        }
    }

    fn install(&self, relay_url: &str, dry_run: bool) -> anyhow::Result<Change> {
        let summary = format!(
            "provider '{PROVIDER}' (base_url={relay_url}) + model_provider={PROVIDER} dans {}",
            self.config_path().display()
        );
        if dry_run {
            return Ok(Change { summary });
        }
        let prev = self.read().ok().and_then(|d| {
            d.get("model_provider")
                .and_then(|v| v.as_str())
                .map(String::from)
        });
        state::record(&self.home, self.id(), "model_provider", prev.as_deref())?;

        let mut doc = self.read()?;
        doc["model_providers"][PROVIDER]["name"] = value("Aery relay");
        doc["model_providers"][PROVIDER]["base_url"] = value(relay_url);
        doc["model_providers"][PROVIDER]["wire_api"] = value("chat");
        doc["model_provider"] = value(PROVIDER);
        write_doc(&self.config_path(), &doc)?;
        Ok(Change { summary })
    }

    fn uninstall(&self, dry_run: bool) -> anyhow::Result<Change> {
        let summary = format!(
            "retire le provider '{PROVIDER}' de {}",
            self.config_path().display()
        );
        if dry_run {
            return Ok(Change { summary });
        }
        let restore = state::take_previous(&self.home, self.id(), "model_provider")?;
        let mut doc = self.read()?;
        let providers_empty = if let Some(table) = doc
            .get_mut("model_providers")
            .and_then(toml_edit::Item::as_table_like_mut)
        {
            table.remove(PROVIDER);
            table.is_empty()
        } else {
            false
        };
        if providers_empty {
            // ne pas laisser une table `model_providers` vide derrière nous
            doc.as_table_mut().remove("model_providers");
        }
        match restore {
            Recorded::Previous(prev) => doc["model_provider"] = value(prev),
            Recorded::Nothing | Recorded::Absent => {
                doc.as_table_mut().remove("model_provider");
            }
        }
        write_doc(&self.config_path(), &doc)?;
        Ok(Change { summary })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_preserve_et_reversible() {
        let tmp = std::env::temp_dir().join(format!("aery-codex-{}", std::process::id()));
        let dir = tmp.join(".codex");
        std::fs::create_dir_all(&dir).unwrap();
        // config existante : un réglage à préserver + un provider actif à restaurer
        std::fs::write(
            dir.join("config.toml"),
            "model = \"o3\"\nmodel_provider = \"openai\"\n",
        )
        .unwrap();

        let tool = Codex::new(tmp.clone());
        assert!(tool.detect());
        assert!(matches!(tool.wired(), Wired::Off));

        // install : provider aery écrit, model_provider basculé, le reste préservé
        tool.install("http://127.0.0.1:8080", false).unwrap();
        let doc = tool.read().unwrap();
        assert_eq!(
            doc["model_providers"][PROVIDER]["base_url"].as_str(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(doc["model_provider"].as_str(), Some("aery"));
        assert_eq!(doc["model"].as_str(), Some("o3"));
        assert!(matches!(tool.wired(), Wired::On(_)));

        // uninstall : provider retiré, model_provider restauré à sa valeur d'avant
        tool.uninstall(false).unwrap();
        let doc = tool.read().unwrap();
        assert!(
            doc.get("model_providers")
                .and_then(|p| p.get(PROVIDER))
                .is_none(),
            "le provider aery doit être retiré"
        );
        assert_eq!(doc["model_provider"].as_str(), Some("openai"));
        assert_eq!(doc["model"].as_str(), Some("o3"));
        assert!(matches!(tool.wired(), Wired::Off));

        std::fs::remove_dir_all(&tmp).ok();
    }
}
