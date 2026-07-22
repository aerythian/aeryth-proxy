//! Windows auto-start via the current user's Registry "Run" key (HKCU).
//! Standard mechanism, **no elevation required** (we only write to OUR OWN Registry hive),
//! triggered on every logon. (A scheduled `ONLOGON` task would often require admin rights.)
//!
//! Subtlety: `aeryth-proxy` is a **console** binary, so launching it directly would pop up a
//! terminal window on every logon. To run "like a service" (invisibly), the Run key points to
//! `wscript.exe` — a **console-less** host — which executes a small `.vbs` script that launches
//! the relay with window style 0 (hidden). No window, no flash, no admin required.

use std::path::{Path, PathBuf};

use anyhow::Context;

use super::{current_exe, run, ServiceManager, ServiceStatus};

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "AerythRelay";

pub struct RunKey;

impl ServiceManager for RunKey {
    fn mechanism(&self) -> &'static str {
        "user startup key (HKCU\\…\\Run, no window, auto-relaunch)"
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
                "write {} (windowless launcher) + reg {}",
                vbs.display(),
                args.join(" ")
            ));
        }
        write_launcher(&vbs, &exe)?;
        run("reg", &args)?;
        Ok(format!(
            "startup entry '{VALUE}' added (runs on logon, no window)"
        ))
    }

    fn uninstall(&self, dry_run: bool) -> anyhow::Result<String> {
        let vbs = launcher_path();
        let args = ["delete", RUN_KEY, "/v", VALUE, "/f"];
        if dry_run {
            return Ok(format!("reg {} + remove {}", args.join(" "), vbs.display()));
        }
        // `reg delete` exits non-zero when the value isn't there, which is not a failure for us:
        // uninstalling something already absent is the outcome we wanted. Ignoring it also keeps
        // the launcher cleanup below reachable — same choice as the macOS and Linux backends.
        let _ = run("reg", &args);
        std::fs::remove_file(&vbs).ok(); // the launcher is removed along with the startup entry
        Ok(format!("startup entry '{VALUE}' removed"))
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

/// The windowless launcher lives next to the config file: `~/.aeryth/launch-hidden.vbs`.
fn launcher_path() -> PathBuf {
    crate::config::config_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
        .join("launch-hidden.vbs")
}

/// Writes the `VBScript` that launches the relay (under supervision) WITHOUT a window.
///
/// `WScript.Shell.Run(cmd, 0, False)`: the `0` is the hidden window style (the exe's console
/// is created hidden, so there's no flash), and `False` means don't wait for it to finish.
/// Since `wscript.exe` (a console-less host) is what executes this script, nothing appears
/// on screen.
fn write_launcher(path: &Path, exe: &Path) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).context("failed to create the ~/.aeryth directory")?;
    }
    // In a VBScript string, a literal quote is written as `""`. We ESCAPE the exe path
    // (otherwise a `"` in the path would break the string and inject VBScript that runs at logon).
    let exe = vbs_escape(&exe.display().to_string());
    let script =
        format!("CreateObject(\"WScript.Shell\").Run \"\"\"{exe}\"\" supervise\", 0, False\r\n");
    std::fs::write(path, script).context("failed to write the windowless launcher")?;
    Ok(())
}

/// Escapes a string for a quoted `VBScript` literal: each `"` becomes `""`.
fn vbs_escape(s: &str) -> String {
    s.replace('"', "\"\"")
}

#[cfg(test)]
mod tests {
    use super::vbs_escape;

    #[test]
    fn escapes_quotes_in_path() {
        assert_eq!(
            vbs_escape(r"C:\Users\x\aeryth.exe"),
            r"C:\Users\x\aeryth.exe"
        );
        // a (crafted) path containing a quote is neutralized (doubled up), not injected
        assert_eq!(vbs_escape("C:\\x\".exe"), "C:\\x\"\".exe");
    }
}
