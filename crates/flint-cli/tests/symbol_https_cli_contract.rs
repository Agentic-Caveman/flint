use clap::Parser;
use flint_cli::Cli;
use std::process::Command;

#[test]
fn download_uses_embedded_pins_or_explicit_catalog_without_source_cache() {
    for operation in ["install", "repair"] {
        assert!(Cli::try_parse_from(["flint", "symbols", operation, "typescript", "--download", "--catalog-dir", "release"]).is_ok());
        assert!(Cli::try_parse_from(["flint", "symbols", operation, "typescript", "--download"]).is_ok());
        assert!(Cli::try_parse_from(["flint", "symbols", operation, "typescript", "--download", "--catalog-dir", "release", "--source-cache", "cache"]).is_err());
        assert!(Cli::try_parse_from(["flint", "symbols", operation, "typescript", "--catalog-dir", "release", "--source-cache", "cache"]).is_ok());
    }
}

// Paired with stock operator HTTPS activation: the same installation request
// must deny under explicit network-off policy, with no silent offline fallback.
#[test]
fn cli_download_preserves_selected_network_denial_without_claiming_drift() {
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    let state = area.path().join("state");
    std::fs::create_dir(&project).unwrap();
    let policy = area.path().join("network-off.toml");
    std::fs::write(&policy, "schema_version = 1\n[filesystem]\nmode = 'os'\n[network]\nmode = 'deny'\n[process]\nmode = 'granted-only'\n").unwrap();
    for operation in ["install", "repair"] {
        let output = Command::new(env!("CARGO_BIN_EXE_flint-cli"))
            .arg("--json").arg("--policy-file").arg(&policy)
            .arg("symbols").arg(&project).arg("--state-dir").arg(&state)
            .args([operation, "typescript", "--download"]).output().unwrap();
        assert!(!output.status.success());
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["error"]["code"], "symbol_component_install_failed", "{result}");
        assert!(result["error"]["message"].as_str().unwrap().contains("NetworkDenied"), "{result}");
        assert_eq!(result["error"]["steer"]["kind"], "ask_operator", "{result}");
        assert!(!state.join("symbols/components").exists());
        assert!(!state.join("symbols/catalog/catalog-v1.json").exists());
    }
}
