//! Démarrage auto macOS via un LaunchAgent (`~/Library/LaunchAgents`), chargé à l'ouverture de session.

use super::{current_exe, run, ServiceManager, ServiceStatus};
use std::path::PathBuf;

const LABEL: &str = "com.aery.relay";

pub struct LaunchAgent;

impl LaunchAgent {
    fn plist_path() -> PathBuf {
        dirs::home_dir()
            .unwrap_or_default()
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"))
    }
}

impl ServiceManager for LaunchAgent {
    fn mechanism(&self) -> &'static str {
        "LaunchAgent"
    }

    fn install(&self, dry_run: bool) -> anyhow::Result<String> {
        let exe = current_exe()?;
        let path = Self::plist_path();
        if dry_run {
            return Ok(format!("écrit {} + launchctl load", path.display()));
        }
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>supervise</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict>
</plist>
"#,
            exe.display()
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, plist)?;
        run("launchctl", &["load", "-w", &path.to_string_lossy()])?;
        Ok(format!("LaunchAgent '{LABEL}' installé"))
    }

    fn uninstall(&self, dry_run: bool) -> anyhow::Result<String> {
        let path = Self::plist_path();
        if dry_run {
            return Ok(format!(
                "launchctl unload + suppression de {}",
                path.display()
            ));
        }
        let _ = run("launchctl", &["unload", "-w", &path.to_string_lossy()]);
        std::fs::remove_file(&path).ok();
        Ok(format!("LaunchAgent '{LABEL}' supprimé"))
    }

    fn status(&self) -> anyhow::Result<ServiceStatus> {
        Ok(if Self::plist_path().exists() {
            ServiceStatus::Installed
        } else {
            ServiceStatus::NotInstalled
        })
    }
}
