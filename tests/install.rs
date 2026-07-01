//! Test d'intégration de l'installeur : brancher Claude Code écrit la bonne clé en préservant
//! la config existante, et débrancher restaure exactement l'état d'avant. Tout en dossier temp.

use aery_proxy::install::claude_code::ClaudeCode;
use aery_proxy::install::{Tool, Wired};
use serde_json::Value;

#[test]
fn claude_code_install_preserve_et_reversible() {
    let tmp = std::env::temp_dir().join(format!("aery-it-{}", std::process::id()));
    let claude_dir = tmp.join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    // config existante avec une autre clé → doit être préservée
    std::fs::write(claude_dir.join("settings.json"), r#"{"theme":"dark"}"#).unwrap();

    let tool = ClaudeCode::new(tmp.clone());
    assert!(tool.detect());
    assert!(matches!(tool.wired(), Wired::Off));

    // install
    tool.install("http://127.0.0.1:8080", false).unwrap();
    let s: Value =
        serde_json::from_str(&std::fs::read_to_string(claude_dir.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(s["env"]["ANTHROPIC_BASE_URL"], "http://127.0.0.1:8080");
    assert_eq!(
        s["theme"], "dark",
        "la config existante doit être préservée"
    );
    assert!(matches!(tool.wired(), Wired::On(_)));

    // uninstall → état d'avant restauré (clé retirée, reste intact)
    tool.uninstall(false).unwrap();
    let s2: Value =
        serde_json::from_str(&std::fs::read_to_string(claude_dir.join("settings.json")).unwrap())
            .unwrap();
    assert!(
        s2["env"].get("ANTHROPIC_BASE_URL").is_none(),
        "la clé doit être retirée"
    );
    assert_eq!(s2["theme"], "dark");
    assert!(matches!(tool.wired(), Wired::Off));

    std::fs::remove_dir_all(&tmp).ok();
}
