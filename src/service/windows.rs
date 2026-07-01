//! Démarrage auto Windows via la clé de Registre « Run » de l'utilisateur courant (HKCU).
//! Mécanisme standard, **sans élévation** (on n'écrit que dans SON propre Registre), déclenché
//! à chaque ouverture de session. (Une tâche planifiée `ONLOGON` exigerait souvent l'admin.)
//!
//! Subtilité : `aery-proxy` est un binaire **console**, donc le lancer directement ouvrirait une
//! fenêtre de terminal à chaque ouverture de session. Pour tourner « comme un service » (invisible),
//! la clé Run pointe sur `wscript.exe` — un hôte **sans console** — qui exécute un petit script
//! `.vbs` lançant le relais avec le style de fenêtre 0 (caché). Aucune fenêtre, aucun flash, sans admin.

use std::path::{Path, PathBuf};

use anyhow::Context;

use super::{current_exe, run, ServiceManager, ServiceStatus};

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "AeryRelay";

pub struct RunKey;

impl ServiceManager for RunKey {
    fn mechanism(&self) -> &'static str {
        "clé de démarrage utilisateur (HKCU\\…\\Run, sans fenêtre, relance auto)"
    }

    fn install(&self, dry_run: bool) -> anyhow::Result<String> {
        let exe = current_exe()?;
        let vbs = launcher_path();
        let data = format!("wscript.exe \"{}\"", vbs.display());
        let args = [
            "add", RUN_KEY, "/v", VALUE, "/t", "REG_SZ", "/d", &data, "/f",
        ];
        if dry_run {
            return Ok(format!(
                "écrit {} (lanceur sans fenêtre) + reg {}",
                vbs.display(),
                args.join(" ")
            ));
        }
        write_launcher(&vbs, &exe)?;
        run("reg", &args)?;
        Ok(format!(
            "entrée de démarrage '{VALUE}' ajoutée (ouverture de session, sans fenêtre)"
        ))
    }

    fn uninstall(&self, dry_run: bool) -> anyhow::Result<String> {
        let vbs = launcher_path();
        let args = ["delete", RUN_KEY, "/v", VALUE, "/f"];
        if dry_run {
            return Ok(format!(
                "reg {} + suppression de {}",
                args.join(" "),
                vbs.display()
            ));
        }
        run("reg", &args)?;
        std::fs::remove_file(&vbs).ok(); // le lanceur disparaît avec l'entrée de démarrage
        Ok(format!("entrée de démarrage '{VALUE}' supprimée"))
    }

    fn status(&self) -> anyhow::Result<ServiceStatus> {
        let exists = std::process::Command::new("reg")
            .args(["query", RUN_KEY, "/v", VALUE])
            .output()
            .is_ok_and(|o| o.status.success());
        Ok(if exists {
            ServiceStatus::Installed
        } else {
            ServiceStatus::NotInstalled
        })
    }
}

/// Le lanceur sans fenêtre vit à côté de la config : `~/.aery/launch-hidden.vbs`.
fn launcher_path() -> PathBuf {
    crate::config::config_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
        .join("launch-hidden.vbs")
}

/// Écrit le script `VBScript` qui lance le relais (sous supervision) SANS fenêtre.
///
/// `WScript.Shell.Run(cmd, 0, False)` : le `0` = style de fenêtre caché (la console de l'exe
/// est créée masquée, donc aucun flash), le `False` = ne pas attendre la fin. Comme c'est
/// `wscript.exe` (hôte sans console) qui exécute ce script, rien n'apparaît à l'écran.
fn write_launcher(path: &Path, exe: &Path) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).context("création du dossier ~/.aery")?;
    }
    // Dans une chaîne VBScript, un guillemet littéral s'écrit `""`. On ÉCHAPPE le chemin de l'exe
    // (sinon un `"` dans le chemin casserait la chaîne et injecterait du VBScript exécuté au login).
    let exe = vbs_escape(&exe.display().to_string());
    let script =
        format!("CreateObject(\"WScript.Shell\").Run \"\"\"{exe}\"\" supervise\", 0, False\r\n");
    std::fs::write(path, script).context("écriture du lanceur sans fenêtre")?;
    Ok(())
}

/// Échappe une chaîne pour un littéral `VBScript` entre guillemets : chaque `"` devient `""`.
fn vbs_escape(s: &str) -> String {
    s.replace('"', "\"\"")
}

#[cfg(test)]
mod tests {
    use super::vbs_escape;

    #[test]
    fn echappe_les_guillemets_du_chemin() {
        assert_eq!(vbs_escape(r"C:\Users\x\aery.exe"), r"C:\Users\x\aery.exe");
        // un chemin (forgé) contenant un guillemet est neutralisé (doublé), pas d'injection
        assert_eq!(vbs_escape("C:\\x\".exe"), "C:\\x\"\".exe");
    }
}
