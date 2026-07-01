//! Mémorise ce que l'installeur a changé, pour pouvoir le défaire exactement (réversibilité).
//! Fichier `<home>/.aery/state.json` : `"<outil>.<clé>"` → valeur précédente
//! (chaîne = ancienne valeur, `null` = la clé n'existait pas).

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

fn path(home: &Path) -> PathBuf {
    home.join(".aery").join("state.json")
}

fn load(home: &Path) -> Map<String, Value> {
    std::fs::read_to_string(path(home))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn save(home: &Path, map: &Map<String, Value>) -> anyhow::Result<()> {
    let p = path(home);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(
        p,
        serde_json::to_string_pretty(&Value::Object(map.clone()))?,
    )?;
    Ok(())
}

/// Enregistre la valeur précédente d'une clé (`None` = la clé n'existait pas avant).
pub fn record(home: &Path, tool: &str, key: &str, previous: Option<&str>) -> anyhow::Result<()> {
    let mut m = load(home);
    let v = previous.map_or(Value::Null, |s| Value::String(s.to_string()));
    m.insert(format!("{tool}.{key}"), v);
    save(home, &m)
}

/// Ce qu'on avait noté pour une clé, au moment de défaire l'installation.
pub enum Recorded {
    /// Rien de noté (l'installation n'a pas touché cette clé).
    Nothing,
    /// La clé n'existait pas avant l'installation → la retirer.
    Absent,
    /// La clé valait ceci avant → la restaurer.
    Previous(String),
}

/// Récupère et oublie ce qui avait été noté pour une clé.
pub fn take_previous(home: &Path, tool: &str, key: &str) -> anyhow::Result<Recorded> {
    let mut m = load(home);
    let Some(v) = m.remove(&format!("{tool}.{key}")) else {
        return Ok(Recorded::Nothing);
    };
    save(home, &m)?;
    Ok(match v {
        Value::String(s) => Recorded::Previous(s),
        _ => Recorded::Absent,
    })
}

#[cfg(test)]
mod tests {
    use super::{record, take_previous, Recorded};

    #[test]
    fn record_and_take_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("aery-state-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();

        // une valeur précédente est restaurée puis oubliée
        record(&tmp, "outil", "KEY", Some("old")).unwrap();
        assert!(
            matches!(take_previous(&tmp, "outil", "KEY").unwrap(), Recorded::Previous(v) if v == "old")
        );
        assert!(matches!(
            take_previous(&tmp, "outil", "KEY").unwrap(),
            Recorded::Nothing
        ));

        // une clé absente avant l'install est signalée comme telle
        record(&tmp, "outil", "K2", None).unwrap();
        assert!(matches!(
            take_previous(&tmp, "outil", "K2").unwrap(),
            Recorded::Absent
        ));

        std::fs::remove_dir_all(&tmp).ok();
    }
}
