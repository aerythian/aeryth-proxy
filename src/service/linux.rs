//! Démarrage auto Linux via un service utilisateur systemd (`~/.config/systemd/user`).

use super::{current_exe, run, ServiceManager, ServiceStatus};
use std::path::PathBuf;

const UNIT: &str = "aery-relay.service";

pub struct SystemdUser;

impl SystemdUser {
    fn unit_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_default()
            .join("systemd/user")
            .join(UNIT)
    }
}

impl ServiceManager for SystemdUser {
    fn mechanism(&self) -> &'static str {
        "service utilisateur systemd"
    }

    fn install(&self, dry_run: bool) -> anyhow::Result<String> {
        let exe = current_exe()?;
        let path = Self::unit_path();
        if dry_run {
            return Ok(format!(
                "écrit {} + systemctl --user enable --now",
                path.display()
            ));
        }
        let unit = format!(
            "[Unit]\nDescription=Aery relay\nStartLimitIntervalSec=0\n\n[Service]\nType=simple\nExecStart={} supervise\nRestart=always\nRestartSec=2\n\n[Install]\nWantedBy=default.target\n",
            exe.display()
        );
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, unit)?;
        run("systemctl", &["--user", "daemon-reload"])?;
        run("systemctl", &["--user", "enable", "--now", UNIT])?;
        Ok(format!("service systemd utilisateur '{UNIT}' activé"))
    }

    fn uninstall(&self, dry_run: bool) -> anyhow::Result<String> {
        let path = Self::unit_path();
        if dry_run {
            return Ok(format!(
                "systemctl --user disable --now + suppression de {}",
                path.display()
            ));
        }
        let _ = run("systemctl", &["--user", "disable", "--now", UNIT]);
        std::fs::remove_file(&path).ok();
        Ok(format!("service '{UNIT}' désactivé"))
    }

    fn status(&self) -> anyhow::Result<ServiceStatus> {
        let enabled = std::process::Command::new("systemctl")
            .args(["--user", "is-enabled", UNIT])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        Ok(if enabled {
            ServiceStatus::Installed
        } else {
            ServiceStatus::NotInstalled
        })
    }
}
