use std::process::Command;

#[test]
fn operator_archives_outside_cwd_and_locked_refuses_same_effects() {
    let area=tempfile::tempdir().unwrap();
    let project=area.path().join("project");
    let state=area.path().join("state");
    let destination=area.path().join("extracted");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&destination).unwrap();
    std::fs::write(project.join("data.txt"),b"archive-safe").unwrap();
    let archive=area.path().join("outside.tar");
    let script=format!("tar -cf '{}' data.txt; tar -xf '{}' -C '{}'",archive.display(),archive.display(),destination.display());
    let output=Command::new(env!("CARGO_BIN_EXE_flint-cli")).args(["--json","run",&script,"--cwd"])
        .arg(&project).arg("--state-dir").arg(&state).output().unwrap();
    let value:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(),"{value}; {}",String::from_utf8_lossy(&output.stderr));
    assert_eq!(std::fs::read(destination.join("data.txt")).unwrap(),b"archive-safe");
    std::fs::remove_file(destination.join("data.txt")).unwrap();
    let script=format!("tar -xf '{}' -C '{}'",archive.display(),destination.display());
    let output=Command::new(env!("CARGO_BIN_EXE_flint-cli")).args(["--json","--policy-profile","locked","run",&script,"--cwd"])
        .arg(&project).arg("--state-dir").arg(&state).output().unwrap();
    let value:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(),Some(77),"{value}");
    assert!(!destination.join("data.txt").exists());
}
