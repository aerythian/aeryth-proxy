//! Tracks what the installer changed, so it can be undone exactly (reversibility).
//! File `<home>/.aeryth/state.json`: `"<tool>.<key>"` -> previous value
//! (string = previous value, `null` = the key did not exist before).

use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

fn path(home: &Path) -> PathBuf {
    home.join(".aeryth").join("state.json")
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

/// Records the previous value of a key (`None` = the key did not exist before).
pub fn record(home: &Path, tool: &str, key: &str, previous: Option<&str>) -> anyhow::Result<()> {
    let mut m = load(home);
    let v = previous.map_or(Value::Null, |s| Value::String(s.to_string()));
    m.insert(format!("{tool}.{key}"), v);
    save(home, &m)
}

/// What was recorded for a key, at the time the installation is undone.
pub enum Recorded {
    /// Nothing recorded (the installation did not touch this key).
    Nothing,
    /// The key did not exist before the installation -> remove it.
    Absent,
    /// The key held this value before -> restore it.
    Previous(String),
}

/// Retrieves and forgets what was recorded for a key.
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
        let tmp = std::env::temp_dir().join(format!("aeryth-state-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();

        // a previous value is restored, then forgotten
        record(&tmp, "outil", "KEY", Some("old")).unwrap();
        assert!(
            matches!(take_previous(&tmp, "outil", "KEY").unwrap(), Recorded::Previous(v) if v == "old")
        );
        assert!(matches!(
            take_previous(&tmp, "outil", "KEY").unwrap(),
            Recorded::Nothing
        ));

        // a key absent before the install is reported as such
        record(&tmp, "outil", "K2", None).unwrap();
        assert!(matches!(
            take_previous(&tmp, "outil", "K2").unwrap(),
            Recorded::Absent
        ));

        std::fs::remove_dir_all(&tmp).ok();
    }
}
