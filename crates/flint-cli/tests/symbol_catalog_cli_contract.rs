use std::process::Command;

#[test]
fn operator_materialize_refuses_unreviewed_input_before_project_or_output_effects() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("input.json");
    let output = root.path().join("output");
    let state = root.path().join("state");
    std::fs::write(&input, b"{\"schemaVersion\":99}").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_flint-cli"))
        .args(["--json", "symbols", "catalog", "materialize", "--selection"])
        .arg(&input).arg("--output").arg(&output).arg("--active-install-root").arg(&state)
        .output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    let json: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(json["ok"], false);
    assert_eq!(json["error"]["construct"], "symbol_component_materialization");
    assert!(!output.exists());
    assert!(!state.exists());
}
