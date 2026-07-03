//! Claude Code adapter: wires the relay via `env.ANTHROPIC_BASE_URL` in `~/.claude/settings.json`.
//! This is Claude Code's native mechanism (the settings `env` block) — clean and reversible.

use super::state::{self, Recorded};
use super::{which, write_json, Change, Tool, Wired};
use anyhow::Context;
use serde_json::{Map, Value};
use std::path::PathBuf;

const ENV_KEY: &str = "ANTHROPIC_BASE_URL";

pub struct ClaudeCode {
    home: PathBuf,
}

impl ClaudeCode {
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }

    fn settings_path(&self) -> PathBuf {
        self.home.join(".claude").join("settings.json")
    }

    /// Reads the settings (an empty object if the file doesn't exist or can't be read).
    fn read(&self) -> anyhow::Result<Map<String, Value>> {
        let path = self.settings_path();
        if !path.exists() {
            return Ok(Map::new());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        Ok(serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default())
    }

    fn base_url(&self) -> Option<String> {
        self.read()
            .ok()?
            .get("env")?
            .get(ENV_KEY)?
            .as_str()
            .map(String::from)
    }
}

impl Tool for ClaudeCode {
    fn id(&self) -> &'static str {
        "claude-code"
    }

    fn name(&self) -> &'static str {
        "Claude Code"
    }

    fn detect(&self) -> bool {
        self.home.join(".claude").is_dir() || which("claude")
    }

    fn wired(&self) -> Wired {
        match self.base_url() {
            Some(url) => Wired::On(url),
            None => Wired::Off,
        }
    }

    fn install(&self, relay_url: &str, dry_run: bool) -> anyhow::Result<Change> {
        let summary = format!(
            "{ENV_KEY}={relay_url} in {}",
            self.settings_path().display()
        );
        if dry_run {
            return Ok(Change { summary });
        }
        // save the previous value so uninstall can restore it exactly
        state::record(&self.home, self.id(), ENV_KEY, self.base_url().as_deref())?;

        let mut settings = self.read()?;
        let env = settings
            .entry("env")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(obj) = env.as_object_mut() {
            obj.insert(ENV_KEY.to_string(), Value::String(relay_url.to_string()));
        }
        write_json(&self.settings_path(), &Value::Object(settings))?;
        Ok(Change { summary })
    }

    fn uninstall(&self, dry_run: bool) -> anyhow::Result<Change> {
        let summary = format!("removes {ENV_KEY} from {}", self.settings_path().display());
        if dry_run {
            return Ok(Change { summary });
        }
        let restore = state::take_previous(&self.home, self.id(), ENV_KEY)?;
        let mut settings = self.read()?;
        if let Some(env) = settings.get_mut("env").and_then(Value::as_object_mut) {
            match restore {
                Recorded::Previous(prev) => {
                    env.insert(ENV_KEY.to_string(), Value::String(prev));
                }
                Recorded::Nothing | Recorded::Absent => {
                    env.remove(ENV_KEY);
                }
            }
        }
        write_json(&self.settings_path(), &Value::Object(settings))?;
        Ok(Change { summary })
    }
}
