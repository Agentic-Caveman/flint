use std::process::Command;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_flint-cli"))
}

#[test]
fn version_reports_foundation_profile() {
    let output = cli().arg("version").output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("foundation-1"));
}

#[test]
fn json_check_has_canonical_envelope() {
    let output = cli()
        .args(["--json", "check", "printf ok | grep ok"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["check"]["languageProfile"], "foundation-1");
}

#[test]
fn invalid_check_returns_structured_error_and_exit_64() {
    // An UNCLOSED substitution is a parse error: refuse honestly, never
    // truncate. A closed one is valid foundation-1 language now.
    let output = cli()
        .args(["--json", "check", "echo $(printf x"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(64));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["ok"], false);
    assert!(value["error"]["code"].is_string());

    let output = cli()
        .args(["--json", "check", "echo $(printf x)"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["check"]["languageProfile"], "foundation-1");
}

#[test]
fn human_and_json_run_use_explicit_workspace_and_state() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let output = cli()
        .args([
            "run",
            "printf Flint",
            "--cwd",
            workspace.path().to_str().unwrap(),
            "--state-dir",
            state.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"Flint");

    let output = cli()
        .args([
            "--json",
            "run",
            "false",
            "--cwd",
            workspace.path().to_str().unwrap(),
            "--state-dir",
            state.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["result"]["outcome"], "completed");
    assert_eq!(value["result"]["shellExitCode"], 1);
}

#[test]
fn run_structural_and_capability_errors_use_canonical_classes() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let path = workspace.path().to_str().unwrap();
    let state_path = state.path().to_str().unwrap();

    let structural = cli()
        .args([
            "--json",
            "run",
            "echo $(pwd",
            "--cwd",
            path,
            "--state-dir",
            state_path,
        ])
        .output()
        .unwrap();
    assert_eq!(structural.status.code(), Some(64));
    let value: serde_json::Value = serde_json::from_slice(&structural.stdout).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "parse_error");

    let denied = cli()
        .args([
            "--json",
            "run",
            "missing-tool",
            "--cwd",
            path,
            "--state-dir",
            state_path,
        ])
        .output()
        .unwrap();
    assert_eq!(denied.status.code(), Some(77));
    let value: serde_json::Value = serde_json::from_slice(&denied.stdout).unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["result"]["outcome"], "denied");
    assert_eq!(value["result"]["runtimeError"]["code"], "capability_unknown");
    assert_eq!(
        value["result"]["runtimeError"]["steer"]["kind"],
        "unknown_command"
    );
}

#[test]
fn malformed_state_is_a_json_internal_error() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(state.path().join("capabilities-v1.json"), b"not json").unwrap();

    let output = cli()
        .args([
            "--json",
            "run",
            "true",
            "--cwd",
            workspace.path().to_str().unwrap(),
            "--state-dir",
            state.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(70));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "internal_error");
}

#[test]
fn default_state_directory_is_noninteractive() {
    let workspace = tempfile::tempdir().unwrap();
    let local_data = tempfile::tempdir().unwrap();
    let output = cli()
        .env("LOCALAPPDATA", local_data.path())
        .env("APPDATA", local_data.path())
        .args([
            "run",
            "true",
            "--cwd",
            workspace.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
}

#[test]
fn json_check_omits_internal_ast_offsets() {
    let output = cli()
        .args(["--json", "check", "echo `true` hello"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let raw = String::from_utf8_lossy(&output.stdout);
    assert!(!raw.contains("offsets"));
    assert!(!raw.contains(r#""offsets""#));
}

#[test]
fn ambient_path_cannot_alter_classification() {
    // Executables planted on the PATH the production entry point sees must
    // not change how a command is classified: an unconfigured ordinary
    // command stays an unknown command, a cmd-internal DOS verb stays a
    // recognized compatibility refusal (C56 owns executing it), and a
    // PowerShell cmdlet head stays refused. Classification consults grants,
    // never the environment.
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let planted = tempfile::tempdir().unwrap();
    std::fs::write(planted.path().join("frobnicate-3000.exe"), b"not a real exe").unwrap();
    std::fs::write(planted.path().join("dir.cmd"), b"@echo fake\r\n").unwrap();
    std::fs::write(planted.path().join("Get-Content.exe"), b"not a real exe").unwrap();

    let run = |script: &str| {
        cli()
            .args([
                "--json",
                "run",
                script,
                "--cwd",
                workspace.path().to_str().unwrap(),
                "--state-dir",
                state.path().to_str().unwrap(),
            ])
            .env("PATH", planted.path())
            .output()
            .unwrap()
    };

    let unknown = run("frobnicate-3000");
    assert_eq!(unknown.status.code(), Some(77));
    let value: serde_json::Value = serde_json::from_slice(&unknown.stdout).unwrap();
    assert_eq!(value["result"]["runtimeError"]["code"], "capability_unknown");
    assert_eq!(
        value["result"]["runtimeError"]["steer"]["kind"],
        "unknown_command"
    );

    for (script, suggested) in [("dir", "ls"), ("Get-Content notes.txt", "cat")] {
        let refused = run(script);
        assert_eq!(refused.status.code(), Some(64), "{script}");
        let value: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
        assert_eq!(
            value["result"]["runtimeError"]["code"],
            "unsupported_construct",
            "{script}"
        );
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["kind"],
            "use_builtin",
            "{script}"
        );
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["command"],
            suggested,
            "{script}"
        );
    }
}
