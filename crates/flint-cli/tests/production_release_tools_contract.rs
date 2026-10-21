#![cfg(feature = "release-tools")]
use std::process::Command;
#[test]
fn release_tools_do_not_ignore_selected_restricted_authority() {
    let area=tempfile::tempdir().unwrap();
    let output=Command::new(env!("CARGO_BIN_EXE_flint-cli"))
        .args(["--json","--policy-profile","locked","symbols","catalog","materialize","--selection"])
        .arg(area.path().join("absent-selection.json"))
        .arg("--output").arg(area.path().join("must-not-create"))
        .arg("--active-install-root").arg(area.path().join("state"))
        .output().unwrap();
    let value:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(),Some(77),"{value}");
    assert_eq!(value["error"]["code"],"policy_denied","{value}");
    assert!(!area.path().join("must-not-create").exists());
}
