//! `aery setup <clé>` : le parcours d'installation OSS en UNE commande.
//!
//! À partir de la clé fournie par le tableau de bord (un jeton opaque `aery_…` qui encode l'URL
//! d'ingestion et le secret), on enchaîne : écrire `~/.aery/config.toml`, brancher les outils IA
//! détectés, activer le démarrage auto, et lancer le relais. Plus aucune variable d'env à poser.

use std::io::Read;

use anyhow::Context;
use base64::Engine;
use serde::Deserialize;

/// Ce que le jeton encode : où envoyer les mesures, et avec quel secret.
#[derive(Deserialize)]
struct Credentials {
    url: String,
    secret: String,
}

/// Déroule l'installation complète à partir de la clé.
pub fn run(key: Option<&str>) -> anyhow::Result<()> {
    let token = resolve_token(key)?;
    let creds = parse_token(&token)?;

    crate::config::write_ingest(&creds.url, &creds.secret)?;
    println!(
        "✓ config écrite : {}",
        crate::config::config_path().display()
    );

    let port = crate::config::Config::load()?.port;
    let relay_url = format!("http://127.0.0.1:{port}");
    crate::install::wire_all_detected(&relay_url)?;

    crate::service::install(false)?;
    start_now();

    println!("\nTerminé ✦ Lance tes outils normalement — ta conso remonte au tableau de bord.");
    println!("Pour tout retirer : aery uninstall puis aery service uninstall");
    Ok(())
}

/// Récupère le jeton sans le faire transiter par la ligne de commande quand c'est possible :
/// argument explicite (déconseillé, on avertit) > variable `AERY_TOKEN` > entrée standard.
/// (Un jeton en argv reste dans l'historique du shell et est visible des autres processus.)
fn resolve_token(key: Option<&str>) -> anyhow::Result<String> {
    if let Some(k) = key {
        eprintln!(
            "⚠ jeton passé en argument : il reste dans l'historique du shell et est visible des \
             autres processus. Préfère :  echo <jeton> | aery setup"
        );
        return Ok(k.to_string());
    }
    if let Ok(t) = std::env::var("AERY_TOKEN") {
        return Ok(t.trim().to_string());
    }
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .context("lecture du jeton sur l'entrée standard")?;
    let token = buf.trim().to_string();
    anyhow::ensure!(
        !token.is_empty(),
        "aucun jeton fourni — passe-le sur l'entrée standard (echo <jeton> | aery setup), via AERY_TOKEN, ou en argument."
    );
    Ok(token)
}

/// Décode le jeton `aery_<base64url(json)>` en identifiants d'ingestion.
fn parse_token(key: &str) -> anyhow::Result<Credentials> {
    let b64 = key
        .strip_prefix("aery_")
        .context("clé invalide : un jeton du tableau de bord commence par « aery_ »")?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(b64)
        .context("clé invalide : encodage illisible")?;
    serde_json::from_slice(&bytes).context("clé invalide : contenu illisible")
}

/// Démarre le relais immédiatement. Sur Unix, `service install` l'a déjà lancé (launchctl /
/// systemctl `--now`) ; sur Windows, la clé Run ne démarre qu'à la session suivante — on lance
/// donc maintenant, caché.
fn start_now() {
    // Sur Windows, on lance le relais par le MÊME mécanisme que le démarrage auto : `wscript` +
    // le `.vbs` caché (écrit juste avant par `service install`). `wscript` détache vraiment le
    // relais du terminal appelant et se termine aussitôt → `aery setup` rend la main tout de suite.
    #[cfg(windows)]
    {
        let Some(vbs) = crate::config::config_path()
            .parent()
            .map(|d| d.join("launch-hidden.vbs"))
            .filter(|p| p.exists())
        else {
            println!("⚠ lanceur absent — le relais démarrera à la prochaine ouverture de session");
            return;
        };
        match std::process::Command::new("wscript.exe").arg(&vbs).spawn() {
            Ok(_) => println!("✓ relais démarré en arrière-plan"),
            Err(e) => println!("⚠ relais non démarré ({e}) — il démarrera à la prochaine session"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_token;
    use base64::Engine;

    #[test]
    fn decode_url_et_secret() {
        let json =
            r#"{"url":"https://ingest.aery.com/api/v1/w/ws1/key1/events","secret":"sek_abc"}"#;
        let token = format!(
            "aery_{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
        );
        let creds = parse_token(&token).expect("jeton valide");
        assert_eq!(
            creds.url,
            "https://ingest.aery.com/api/v1/w/ws1/key1/events"
        );
        assert_eq!(creds.secret, "sek_abc");
    }

    #[test]
    fn rejette_sans_prefixe() {
        assert!(parse_token("pas_un_jeton").is_err());
    }

    #[test]
    fn rejette_base64_invalide() {
        assert!(parse_token("aery_!!!pas-du-base64!!!").is_err());
    }
}
