//! First-run setup experience: when no model/API is configured FORGE says
//! "No model configured." and shows the provider guide (NVIDIA and others)
//! instead of a bare error.

use std::process::Command;
use tempfile::TempDir;

/// A `forge` command isolated from the developer's real keys, model env and
/// `~/.forge/config.toml` (HOME points at a temp dir in each test).
fn forge_cmd(home: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_forge"));
    for var in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "OPENROUTER_API_KEY",
        "NVIDIA_API_KEY",
        "GROQ_API_KEY",
        "TOGETHER_API_KEY",
        "DEEPSEEK_API_KEY",
        "FORGE_MODEL",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("HOME", home.path()).env("USERPROFILE", home.path());
    cmd
}

#[test]
fn interactive_start_without_model_or_api_shows_provider_guide() {
    let home = TempDir::new().unwrap();
    let out = forge_cmd(&home).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(
        !out.status.success(),
        "should exit non-zero when nothing is configured"
    );
    assert!(
        stderr.contains("No model configured."),
        "missing headline in stderr:\n{stderr}"
    );
    assert!(stderr.contains("NVIDIA_API_KEY"), "stderr:\n{stderr}");
    assert!(stderr.contains("qwen/qwen4-35b-a3b"), "stderr:\n{stderr}");
    for provider in ["nvidia", "openai", "anthropic", "openrouter"] {
        assert!(
            stderr.contains(provider),
            "missing provider {provider} in stderr:\n{stderr}"
        );
    }
    assert!(stderr.contains("not set"), "stderr:\n{stderr}");
    assert!(stderr.contains("forge models"), "stderr:\n{stderr}");
}

#[test]
fn model_missing_its_api_key_shows_guide_with_hint() {
    let home = TempDir::new().unwrap();
    let out = forge_cmd(&home)
        .args(["--model", "qwen/qwen4-35b-a3b", "--prompt", "hi"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(!out.status.success());
    assert!(stderr.contains("No model configured."), "stderr:\n{stderr}");
    assert!(
        stderr.contains("No API key for model 'qwen/qwen4-35b-a3b' (provider: nvidia)"),
        "stderr:\n{stderr}"
    );
    assert!(stderr.contains("NVIDIA_API_KEY"), "stderr:\n{stderr}");
}

#[test]
fn unknown_model_shows_guide_with_not_found_hint() {
    let home = TempDir::new().unwrap();
    let out = forge_cmd(&home)
        .args(["--model", "definitely-not-a-model", "--prompt", "hi"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(!out.status.success());
    assert!(stderr.contains("No model configured."), "stderr:\n{stderr}");
    assert!(
        stderr.contains("Model 'definitely-not-a-model' was not found"),
        "stderr:\n{stderr}"
    );
}

#[test]
fn models_command_lists_nvidia_catalog() {
    let home = TempDir::new().unwrap();
    let out = forge_cmd(&home)
        .args(["models", "--provider", "nvidia"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(out.status.success(), "stdout:\n{stdout}");
    assert!(stdout.contains("nvidia ("), "stdout:\n{stdout}");
    assert!(stdout.contains("qwen/qwen4-35b-a3b"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("moonshotai/kimi-k3.1-pro"),
        "stdout:\n{stdout}"
    );
}
