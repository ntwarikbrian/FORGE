use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Model slot configuration for role-based model routing.
///
/// Slots allow different models for different roles (e.g., cheap model for
/// search, powerful model for reasoning). All slots default to the main model.
#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default)]
pub struct ModelSlots {
    pub main: Option<String>,
    pub search: Option<String>,
    pub subagent: Option<String>,
    pub reasoning: Option<String>,
}

impl ModelSlots {
    /// Resolve a slot name to a model ID, falling back to the main model.
    pub fn resolve(&self, slot: &str, main_model: &str) -> String {
        let slot_value = match slot {
            "main" => self.main.as_deref(),
            "search" => self.search.as_deref(),
            "subagent" => self.subagent.as_deref(),
            "reasoning" => self.reasoning.as_deref(),
            _ => None,
        };
        slot_value.unwrap_or(main_model).to_string()
    }

    /// Check if a string is a known slot name.
    pub fn is_slot(name: &str) -> bool {
        matches!(name, "main" | "search" | "subagent" | "reasoning")
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct ForgeConfig {
    pub model: String,
    pub max_turns: Option<u32>,
    pub max_api_requests: Option<u32>,
    pub max_threads: Option<u32>,
    pub tools: Option<Vec<String>>,
    pub skills: Option<bool>,     // default: true
    pub thinking: Option<String>, // "off"|"minimal"|"low"|"medium"|"high"|"xhigh"
    pub permissions: Option<HashMap<String, String>>,
    pub models: ModelSlots,
}

impl Default for ForgeConfig {
    fn default() -> Self {
        Self {
            model: "gpt-5.4".to_string(),
            max_turns: None,
            max_api_requests: None,
            max_threads: None,
            tools: None,
            skills: None,
            thinking: Some("high".to_string()),
            permissions: None,
            models: ModelSlots::default(),
        }
    }
}

/// User home directory (`HOME`, falling back to `USERPROFILE` on Windows).
pub fn home_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home);
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        if !home.trim().is_empty() {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(".")
}

/// Path of the FORGE env file where API keys entered in the TUI are saved.
pub fn env_file_path() -> PathBuf {
    home_dir().join(".forge").join(".env")
}

/// Load saved API keys from `~/.forge/.env` into the process environment.
/// Existing environment variables take precedence over the saved values.
pub fn load_saved_api_keys() {
    let Ok(contents) = std::fs::read_to_string(env_file_path()) else {
        return;
    };
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"').trim_matches('\'');
        if key.is_empty() || value.is_empty() {
            continue;
        }
        if std::env::var(key)
            .map(|v| v.trim().is_empty())
            .unwrap_or(true)
        {
            std::env::set_var(key, value);
        }
    }
}

/// True when an API key env var is set for `provider`.
///
/// Saved keys from `~/.forge/.env` are loaded into the environment at startup
/// and newly entered keys are applied immediately, so the env var is the
/// single source of truth for the picker and the agent runtime.
pub fn provider_configured(provider: &str) -> bool {
    let env_var = ai::providers::api_key_env_var(provider);
    std::env::var(env_var)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

/// Save an API key for `provider` in the current process and in `~/.forge/.env`.
pub fn save_provider_api_key(provider: &str, key: &str) -> std::io::Result<()> {
    let env_var = ai::providers::api_key_env_var(provider);
    let key = key.trim();
    std::env::set_var(env_var, key);

    let path = env_file_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|line| {
            line.split_once('=')
                .map(|(k, _)| k.trim() != env_var)
                .unwrap_or(true)
        })
        .map(|line| line.to_string())
        .collect();
    lines.push(format!("{}={}", env_var, key));
    std::fs::write(&path, format!("{}\n", lines.join("\n")))
}

/// Persist the selected default model to `~/.forge/config.toml`.
pub fn save_default_model(model_id: &str) -> std::io::Result<()> {
    let path = home_dir().join(".forge").join("config.toml");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut table = toml::from_str::<toml::Value>(&existing)
        .ok()
        .and_then(|v| v.as_table().cloned())
        .unwrap_or_default();
    table.insert(
        "model".to_string(),
        toml::Value::String(model_id.trim().to_string()),
    );
    let rendered =
        toml::to_string_pretty(&toml::Value::Table(table)).map_err(std::io::Error::other)?;
    std::fs::write(&path, rendered)
}

/// Load config from `~/.forge/config.toml`, falling back to defaults.
pub fn load_config() -> ForgeConfig {
    let path = home_dir().join(".forge").join("config.toml");
    load_config_from(&path)
}

/// True if `~/.forge/config.toml` at `path` sets a non-empty `model`.
pub fn config_file_sets_model(path: &Path) -> bool {
    match std::fs::read_to_string(path) {
        Ok(contents) => toml::from_str::<toml::Value>(&contents)
            .ok()
            .and_then(|v| {
                v.get("model")
                    .and_then(|m| m.as_str())
                    .map(|s| !s.trim().is_empty())
            })
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// True if a model has been explicitly selected via `--model`, `FORGE_MODEL`,
/// or `model = "..."` in `~/.forge/config.toml`.
pub fn has_configured_model(cli_model: Option<&str>) -> bool {
    if cli_model.map(|m| !m.trim().is_empty()).unwrap_or(false) {
        return true;
    }
    if std::env::var("FORGE_MODEL")
        .map(|m| !m.trim().is_empty())
        .unwrap_or(false)
    {
        return true;
    }
    let path = home_dir().join(".forge").join("config.toml");
    config_file_sets_model(&path)
}

/// Load config from a specific path, falling back to defaults on any error.
pub fn load_config_from(path: &Path) -> ForgeConfig {
    match std::fs::read_to_string(path) {
        Ok(contents) => toml::from_str(&contents).unwrap_or_default(),
        Err(_) => ForgeConfig::default(),
    }
}

#[cfg(test)]
pub(crate) mod test_env {
    use std::ffi::OsString;
    use std::path::Path;
    use std::sync::Mutex;

    pub static LOCK: Mutex<()> = Mutex::new(());

    pub const VARS: &[&str] = &[
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "OPENROUTER_API_KEY",
        "NVIDIA_API_KEY",
        "GROQ_API_KEY",
        "TOGETHER_API_KEY",
        "DEEPSEEK_API_KEY",
        "HOME",
        "USERPROFILE",
    ];

    /// Serializes and isolates env-dependent tests so real API keys and
    /// `~/.forge` never leak into assertions.
    pub struct Guard {
        saved: Vec<(&'static str, Option<OsString>)>,
        home: tempfile::TempDir,
    }

    impl Guard {
        pub fn new() -> Self {
            let home = tempfile::TempDir::new().unwrap();
            let saved = VARS.iter().map(|k| (*k, std::env::var_os(k))).collect();
            for var in VARS {
                std::env::remove_var(var);
            }
            std::env::set_var("HOME", home.path());
            std::env::set_var("USERPROFILE", home.path());
            Self { saved, home }
        }

        pub fn home(&self) -> &Path {
            self.home.path()
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            for (key, value) in &self.saved {
                match value {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}
