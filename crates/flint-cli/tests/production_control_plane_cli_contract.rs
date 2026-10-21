use std::process::Command;
#[test]
fn command_channel_cannot_edit_managed_activation_or_remove_state_tree() {
    let area=tempfile::tempdir().unwrap();
    let project=area.path().join("project"); let state=area.path().join("state");
    std::fs::create_dir(&project).unwrap();
    let activation=state.join("symbols/projects/fixture/activation-v1.json");
    std::fs::create_dir_all(activation.parent().unwrap()).unwrap();
    std::fs::write(&activation,b"original-control-record").unwrap();
    for script in [format!("printf changed > '{}'",activation.display()),format!("rm -rf '{}'",state.join("symbols").display())] {
        let output=Command::new(env!("CARGO_BIN_EXE_flint-cli")).args(["--json","run",&script,"--cwd"])
            .arg(&project).arg("--state-dir").arg(&state).output().unwrap();
        let value:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.code(),Some(77),"{value}");
        assert_eq!(std::fs::read(&activation).unwrap(),b"original-control-record");
    }
}
