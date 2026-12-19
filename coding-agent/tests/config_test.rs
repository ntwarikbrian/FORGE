use coding_agent::config::{config_file_sets_model, load_config_from};
use tempfile::TempDir;

#[test]
fn config_file_detects_configured_model() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.toml");

    // No file at all.
    assert!(!config_file_sets_model(&path));

    // File without a model key.
    std::fs::write(&path, "thinking = \"low\"\n").unwrap();
    assert!(!config_file_sets_model(&path));

    // Empty model value does not count as configured.
    std::fs::write(&path, "model = \"\"\n").unwrap();
    assert!(!config_file_sets_model(&path));

    // Non-empty model counts.
    std::fs::write(&path, "model = \"qwen/qwen4-35b-a3b\"\n").unwrap();
    assert!(config_file_sets_model(&path));
}

#[test]
fn config_invalid_toml_returns_defaults() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "this is not valid toml {{{{").unwrap();
    let config = load_config_from(&path);
    // Just verify it doesn't panic and returns a valid config
    assert!(!config.model.is_empty());
}

#[test]
fn config_permissions_from_toml() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        r#"
[permissions]
bash = "allow"
file_read = "deny"
file_edit = "ask"
"#,
    )
    .unwrap();
    let config = load_config_from(&path);
    let perms = config.permissions.unwrap();
    assert_eq!(perms.get("bash").unwrap(), "allow");
    assert_eq!(perms.get("file_read").unwrap(), "deny");
    assert_eq!(perms.get("file_edit").unwrap(), "ask");
}
