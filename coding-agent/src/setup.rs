//! First-run setup guidance shown when FORGE has no model / API configured.
//!
//! Instead of failing with a bare `No API key for model ...` error, FORGE
//! prints a short guide that lists NVIDIA and the other built-in providers,
//! which environment variable each one needs, and example commands to start.

use std::fmt::Write as _;

/// A provider FORGE can talk to, with the env var and example model used in
/// the setup guide.
pub struct ProviderGuide {
    pub id: &'static str,
    pub env_var: &'static str,
    pub example_model: &'static str,
    /// Extra auth options shown next to the example model (empty if none).
    pub auth_note: &'static str,
}

/// Built-in providers, in the order they appear in the setup guide.
/// NVIDIA comes first because it is the most common entry point for small
/// open models (Qwen, Nemotron, Kimi, ...) served through NVIDIA NIM.
pub const PROVIDER_GUIDES: &[ProviderGuide] = &[
    ProviderGuide {
        id: "nvidia",
        env_var: "NVIDIA_API_KEY",
        example_model: "qwen/qwen4-35b-a3b",
        auth_note: "",
    },
    ProviderGuide {
        id: "openai",
        env_var: "OPENAI_API_KEY",
        example_model: "gpt-5.4-mini",
        auth_note: "or: codex login",
    },
    ProviderGuide {
        id: "anthropic",
        env_var: "ANTHROPIC_API_KEY",
        example_model: "claude-haiku-4-5",
        auth_note: "",
    },
    ProviderGuide {
        id: "openrouter",
        env_var: "OPENROUTER_API_KEY",
        example_model: "qwen/qwen3.5-397b-a17b",
        auth_note: "",
    },
];

/// Error returned when a usable model / API credentials are missing.
///
/// `main` catches this (via `downcast_ref`) and prints the setup guide
/// instead of a bare error message.
#[derive(Debug, Clone)]
pub struct NotConfigured {
    pub detail: String,
}

impl NotConfigured {
    pub fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for NotConfigured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for NotConfigured {}

/// Wrap a setup failure as an `anyhow::Error` carrying [`NotConfigured`].
pub fn not_configured(detail: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(NotConfigured::new(detail))
}

/// True if `guide` has credentials available in the current environment.
pub fn is_provider_configured(guide: &ProviderGuide) -> bool {
    if std::env::var(guide.env_var)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
    {
        return true;
    }
    guide.id == "openai" && ai::codex_auth::CodexAuth::load().is_ok()
}

/// Provider ids that currently have credentials set.
pub fn configured_provider_ids() -> Vec<&'static str> {
    PROVIDER_GUIDES
        .iter()
        .filter(|g| is_provider_configured(g))
        .map(|g| g.id)
        .collect()
}

/// Render the setup guide.
///
/// `configured` is passed explicitly so the output is deterministic and easy
/// to test without mutating environment variables.
pub fn render_setup_message(detail: Option<&str>, configured: &[&str]) -> String {
    let mut out = String::new();
    out.push_str("No model configured.\n");
    if let Some(detail) = detail {
        let _ = writeln!(out, "\n{}", detail);
    }

    out.push_str("\nProviders:\n");
    out.push_str("  PROVIDER    API KEY ENV VAR     STATUS   EXAMPLE MODEL\n");
    for g in PROVIDER_GUIDES {
        let status = if configured.contains(&g.id) {
            "ready"
        } else {
            "not set"
        };
        let example = if g.auth_note.is_empty() {
            g.example_model.to_string()
        } else {
            format!("{}  ({})", g.example_model, g.auth_note)
        };
        let _ = writeln!(
            out,
            "  {:<11} {:<19} {:<8} {}",
            g.id, g.env_var, status, example
        );
    }

    let ready: Vec<&ProviderGuide> = PROVIDER_GUIDES
        .iter()
        .filter(|g| configured.contains(&g.id))
        .collect();
    if ready.is_empty() {
        out.push_str("\nSet an API key, then start FORGE with a model:\n");
        out.push_str("  PowerShell:  $env:NVIDIA_API_KEY=\"...\"\n");
        out.push_str("  bash/zsh:    export NVIDIA_API_KEY=\"...\"\n");
        out.push_str("  then:        forge -m qwen/qwen4-35b-a3b\n");
    } else {
        out.push_str("\nStart FORGE with a model from a ready provider:\n");
        for g in &ready {
            let _ = writeln!(
                out,
                "  {:<11} forge -m {}",
                format!("{}:", g.id),
                g.example_model
            );
        }
    }

    out.push_str("\nOr save a default model in ~/.forge/config.toml:\n");
    out.push_str("  model = \"qwen/qwen4-35b-a3b\"\n");
    out.push_str("\nList models: forge models   (per provider: forge models --provider nvidia)\n");
    out
}

/// Print the setup guide to stderr using the current environment.
pub fn print_setup_message(detail: Option<&str>) {
    let configured = configured_provider_ids();
    eprintln!("{}", render_setup_message(detail, &configured));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_lists_nvidia_and_other_providers() {
        let msg = render_setup_message(Some("OPENAI_API_KEY is not set."), &[]);
        assert!(msg.starts_with("No model configured."));
        assert!(msg.contains("OPENAI_API_KEY is not set."));
        for provider in PROVIDER_GUIDES {
            assert!(
                msg.contains(provider.id),
                "missing provider {}",
                provider.id
            );
            assert!(
                msg.contains(provider.env_var),
                "missing env var {}",
                provider.env_var
            );
        }
        // NVIDIA must be visible with its example model even when nothing is configured.
        assert!(msg.contains("NVIDIA_API_KEY"));
        assert!(msg.contains("qwen/qwen4-35b-a3b"));
        assert!(msg.contains("not set"));
        assert!(msg.contains("~/.forge/config.toml"));
    }

    #[test]
    fn guide_marks_ready_providers_and_suggests_command() {
        let msg = render_setup_message(None, &["nvidia"]);
        assert!(msg.contains("ready"));
        assert!(msg.contains("forge -m qwen/qwen4-35b-a3b"));
        // The "export NVIDIA_API_KEY" onboarding lines are only for zero-key setups.
        assert!(!msg.contains("export NVIDIA_API_KEY"));
        // OpenAI is still listed as not set.
        let openai_line = msg
            .lines()
            .find(|l| l.trim_start().starts_with("openai"))
            .expect("openai row");
        assert!(openai_line.contains("not set"));
    }

    #[test]
    fn guide_handles_all_providers_ready() {
        let ids: Vec<&str> = PROVIDER_GUIDES.iter().map(|g| g.id).collect();
        let msg = render_setup_message(None, &ids);
        for g in PROVIDER_GUIDES {
            assert!(msg.contains(&format!("forge -m {}", g.example_model)));
        }
    }
}
