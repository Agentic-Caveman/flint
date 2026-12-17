use std::process::Command;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_flint-cli"))
}

#[cfg(windows)]
#[test]
fn windows_cli_home_defaults_without_ambient_inheritance() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    for (home, profile, expected_home, expected_profile) in [
        (
            None,
            Some("C:/Users/Test Home"),
            "C:/Users/Test Home",
            "C:/Users/Test Home",
        ),
        (
            Some("C:/Explicit"),
            Some("C:/Users/Test Home"),
            "C:/Explicit",
            "C:/Users/Test Home",
        ),
        (
            Some(""),
            Some("C:/Users/Test Home"),
            "",
            "C:/Users/Test Home",
        ),
        (None, None, "", ""),
        (None, Some(""), "", ""),
    ] {
        let mut command = cli();
        command.env_remove("HOME").env_remove("USERPROFILE");
        if let Some(home) = home {
            command.env("HOME", home);
        }
        if let Some(profile) = profile {
            command.env("USERPROFILE", profile);
        }
        let output = command
            .env("FLINT_TEST_PRIVATE_TOKEN", "must-not-inherit")
            .args(["run", "printf '<%s>|<%s>|<%s>|<%s>' \"$HOME/.cargo/registry/src\" \"$USERPROFILE\" \"$FLINT_TEST_PRIVATE_TOKEN\" \"$FLINT_ENV_FILTERED\"", "--cwd"])
            .arg(workspace.path())
            .arg("--state-dir")
            .arg(state.path())
            .output().unwrap();
        assert!(output.status.success(), "{:?}", output);
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("<{expected_home}/.cargo/registry/src>|<{expected_profile}>|<>|<1>")
        );
    }
}

#[test]
fn version_reports_default_and_pinned_profiles() {
    let output = cli().arg("version").output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("agent-shell-1"));
    let output = cli()
        .args(["--language-profile", "foundation-1", "version"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("foundation-1"));
}

#[test]
fn json_check_has_canonical_envelope() {
    let output = cli()
        .args([
            "--json",
            "check",
            "for x in ok; do printf ok | grep ok; done",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["check"]["languageProfile"], "agent-shell-1");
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
        .args([
            "--language-profile",
            "foundation-1",
            "--json",
            "check",
            "echo $(printf x)",
        ])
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
    assert_eq!(
        value["result"]["runtimeError"]["code"],
        "capability_unknown"
    );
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
        .args(["run", "true", "--cwd", workspace.path().to_str().unwrap()])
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
fn c15_cli_reports_the_classification_result_and_steer_matrix() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let cases = [
        (
            "frobnicate-3000",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "echo ok && frobnicate-3000",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "printf x | frobnicate-3000",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "echo $(frobnicate-3000)",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "name=frobnicate-3000; $name file",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "printf x | xargs frobnicate-3000",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "NewTool",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "newtool",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "NeW-ToOl",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "NewTool.exe",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "FROBNICATE-3000",
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            r#"powershell.exe -NoProfile -Command "Get-ChildItem""#,
            77,
            "denied",
            "capability_unknown",
            "unknown_command",
            None,
            None,
        ),
        (
            "command -v cargo",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            None,
            Some("command"),
        ),
        (
            "echo ok && read value",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            None,
            Some("command"),
        ),
        (
            "printf x | read value",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            None,
            Some("command"),
        ),
        (
            "printf x | source file",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            None,
            Some("command"),
        ),
        (
            "echo $(source file)",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            None,
            Some("command"),
        ),
        (
            "name=source; $name file",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            None,
            Some("command"),
        ),
        (
            "printf x | xargs source file",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            None,
            Some("command"),
        ),
        (
            "Get-ChildItem src",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            Some("ls"),
            Some("PowerShell cmdlet Get-ChildItem"),
        ),
        (
            "get-childitem src",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            Some("ls"),
            Some("PowerShell cmdlet get-childitem"),
        ),
        (
            "Get-Date",
            64,
            "failed",
            "unsupported_construct",
            "unsupported_construct",
            None,
            Some("PowerShell cmdlet Get-Date"),
        ),
    ];

    for (script, exit_code, outcome, error_code, steer_kind, suggested_command, want_construct) in
        cases
    {
        let output = cli()
            .args(["--language-profile", "foundation-1"])
            .args([
                "--json",
                "run",
                script,
                "--cwd",
                workspace.path().to_str().unwrap(),
                "--state-dir",
                state.path().to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(exit_code), "{script}");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["ok"], true, "{script}");
        assert_eq!(value["result"]["outcome"], outcome, "{script}");
        assert_eq!(
            value["result"]["runtimeError"]["code"], error_code,
            "{script}"
        );
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["kind"], steer_kind,
            "{script}"
        );
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["command"],
            suggested_command
                .map(serde_json::Value::from)
                .unwrap_or(serde_json::Value::Null),
            "{script}"
        );
        let want_construct = want_construct
            .map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null);
        assert_eq!(
            value["result"]["runtimeError"]["construct"], want_construct,
            "{script}"
        );
        let evidence = value["result"]["evidence"].as_array().unwrap();
        if error_code == "capability_unknown" {
            assert!(
                evidence.iter().any(|event| {
                    event["kind"] == "capability_resolution"
                        && event["fields"]["resolution"] == "unknown"
                }),
                "{script}"
            );
            assert!(
                evidence
                    .iter()
                    .all(|event| event["kind"] != "authorization_decision"),
                "{script}"
            );
        } else {
            assert!(
                evidence.iter().all(|event| {
                    event["kind"] != "capability_resolution"
                        && event["kind"] != "authorization_decision"
                }),
                "{script}"
            );
        }
        // C56 supersession: `dir` is now an OWNED alias (CD a8), so this
        // C15-era refusal row executes instead. CD has not observed a
        // redirect on the owned alias (flagged to the CD owner); ST pins
        // its own observed shape here.
        {
            let output = cli()
                .args([
                    "--json",
                    "run",
                    "dir > denied.out",
                    "--cwd",
                    workspace.path().to_str().unwrap(),
                    "--state-dir",
                    state.path().to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(0), "dir redirect");
            let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(value["ok"], true, "dir redirect");
            assert_eq!(value["result"]["outcome"], "completed", "dir redirect");
            assert!(value["result"]["runtimeError"].is_null(), "dir redirect");
            assert!(
                workspace.path().join("denied.out").exists(),
                "redirect target must exist"
            );
        }

        // C56 supplement (receipt a9eaff0b): `DEL` dispatches the owned del
        // builtin -- CD's executor lowercases the head before registry lookup
        // (executor.rs:2702) and the supplement observed DEL executing on CD.
        // The C15-era refusal row is superseded by the observed cross-side
        // dispatch shape.
        {
            std::fs::write(workspace.path().join("file.txt"), "D\n").unwrap();
            let output = cli()
                .args([
                    "--json",
                    "run",
                    "DEL file.txt",
                    "--cwd",
                    workspace.path().to_str().unwrap(),
                    "--state-dir",
                    state.path().to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(0), "DEL dispatch");
            let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(value["ok"], true, "DEL dispatch");
            assert_eq!(value["result"]["outcome"], "completed", "DEL dispatch");
            assert!(value["result"]["runtimeError"].is_null(), "DEL dispatch");
            assert!(
                !workspace.path().join("file.txt").exists(),
                "DEL must delete its target"
            );
        }

        if error_code == "unsupported_construct" && suggested_command.is_none() {
            assert_eq!(
                value["result"]["runtimeError"]["steer"]["details"]["supportedAlternative"],
                "rewrite using Flint's supported shell subset",
                "{script}"
            );
        }
    }
}

#[test]
fn c15_cli_reports_the_alias_redirect_matrix() {
    // C15 alias/redirect family, observed through the public CLI envelope.
    //
    // A Flint-owned redirect is a refusal that teaches a real supported path,
    // so it exits 64 (`failed`) rather than 77 (`denied`), carries the
    // `builtin_alias` steer kind Code Dweller also uses, and names its
    // destination. The commands whose Code Dweller redirects were removed are
    // ordinary unknowns instead, so they exit 77 with `unknown_command` — the
    // same honest class both sides now report.
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let run = |script: &str| {
        let output = cli()
            .args([
                "--json",
                "run",
                script,
                "--cwd",
                workspace.path().to_str().unwrap(),
                "--state-dir",
                state.path().to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(64), "{script}");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["ok"], true, "{script}");
        assert_eq!(value["result"]["outcome"], "failed", "{script}");
        assert_eq!(
            value["result"]["runtimeError"]["code"], "unsupported_construct",
            "{script}"
        );
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["kind"], "builtin_alias",
            "{script}"
        );
        value
    };

    // C53 owns curl/wget as builtins. The remaining HTTP compatibility forms
    // still teach the first-party fetch destination.
    for script in [
        "http GET http://127.0.0.1:1/",
        "httpie GET http://127.0.0.1:1/",
    ] {
        let value = run(script);
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["command"], "fetch",
            "{script}"
        );
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["details"]["use"], "fetch",
            "{script}"
        );
        // A redirect resolves once but never reaches authorization, so it can
        // never have produced a grant card.
        let evidence = value["result"]["evidence"].as_array().unwrap();
        assert!(
            evidence
                .iter()
                .all(|event| event["kind"] != "authorization_decision"),
            "{script}"
        );
    }

    // Shell-host wrappers: prose destinations, taught in `details["use"]`.
    for (script, use_instead) in [
        ("bash -lc 'echo ok'", "the command directly"),
        ("sh -c 'echo ok'", "the command directly"),
        ("zsh -lc 'echo ok'", "the command directly"),
        ("dash -c 'echo ok'", "the command directly"),
        ("cmd /c dir", "POSIX syntax directly"),
        ("cmd.exe /c dir", "POSIX syntax directly"),
    ] {
        let value = run(script);
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["details"]["use"], use_instead,
            "{script}"
        );
        assert!(
            value["result"]["runtimeError"]["steer"]["command"].is_null(),
            "{script} has no single runnable destination"
        );
    }

    // The removed destinations are honest unknowns: exit 77, `unknown_command`,
    // and no redirect invented for them. They are never steered, because they
    // are what the canonical preference points at.
    for script in ["bun install", "python -m pip install requests"] {
        let output = cli()
            .args([
                "--json",
                "run",
                script,
                "--cwd",
                workspace.path().to_str().unwrap(),
                "--state-dir",
                state.path().to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(77), "{script}");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["result"]["outcome"], "denied", "{script}");
        assert_eq!(
            value["result"]["runtimeError"]["code"], "capability_unknown",
            "{script}"
        );
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["kind"], "unknown_command",
            "{script}"
        );
    }

    // The preference family itself. The CLI host has no grant store, so no
    // destination is provably actionable and no preference may be promised —
    // steering toward an unproven tool would just be a different dead end. The
    // runtime-level C15 tests prove the steer DOES fire once a destination is
    // granted; this proves the gate withholds it when it is not.
    for script in [
        "npm install",
        "pnpm add left-pad",
        "yarn install",
        "npx vite",
        "pip install requests",
    ] {
        let output = cli()
            .args([
                "--json",
                "run",
                script,
                "--cwd",
                workspace.path().to_str().unwrap(),
                "--state-dir",
                state.path().to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(77), "{script}");
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["result"]["outcome"], "denied", "{script}");
        assert_eq!(
            value["result"]["runtimeError"]["code"], "capability_unknown",
            "{script}: a steer toward an unproven destination would be a dead end"
        );
        assert_eq!(
            value["result"]["runtimeError"]["steer"]["kind"], "unknown_command",
            "{script}"
        );
    }

    // Public preference surface: once Bun is known-actionable through the
    // host's grant store, npm is a preference redirect — not an unsupported
    // construct and not a capability denial.
    let preference_state = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe().unwrap();
    // A Windows readiness probe requires a matching pin. An all-zero digest
    // represents drift, not the actionable preference this receipt exercises.
    let pin =
        flint_runtime::OutputDescriptor::from_bytes(&std::fs::read(&executable).unwrap(), 0).sha256;
    std::fs::write(
        preference_state.path().join("capabilities-v1.json"),
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "commands": {
                "bun": {
                    "executable": executable,
                    "sha256": pin,
                    "environment": {}
                }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let output = cli()
        .args([
            "--json",
            "run",
            "npm install",
            "--cwd",
            workspace.path().to_str().unwrap(),
            "--state-dir",
            preference_state.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(64));
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["result"]["outcome"], "failed");
    assert_eq!(
        value["result"]["runtimeError"]["code"],
        "preference_redirect"
    );
    assert_eq!(
        value["result"]["runtimeError"]["steer"]["kind"],
        "preference"
    );
}

#[test]
fn ambient_path_cannot_alter_classification() {
    // Executables planted on the PATH the production entry point sees must
    // not change how a command is classified: an unconfigured ordinary
    // command stays an unknown command, the now-OWNED `dir` alias executes
    // as ls (C56 a8), and a PowerShell cmdlet head stays refused.
    // Classification consults grants and host-declared evidence, never the
    // environment.
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let planted = tempfile::tempdir().unwrap();
    std::fs::write(
        planted.path().join("frobnicate-3000.exe"),
        b"not a real exe",
    )
    .unwrap();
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
    assert_eq!(
        value["result"]["runtimeError"]["code"],
        "capability_unknown"
    );
    assert_eq!(
        value["result"]["runtimeError"]["steer"]["kind"],
        "unknown_command"
    );

    // C56 supersession: `dir` is now an OWNED alias (CD a8) and executes
    // as ls regardless of what ambient PATH plants -- the planted dir.cmd
    // stays inert. CD has not observed the owned alias under a planted
    // same-name executable; ST pins its own observed shape.
    let owned_dir = run("dir");
    assert_eq!(owned_dir.status.code(), Some(0), "dir");
    let value: serde_json::Value = serde_json::from_slice(&owned_dir.stdout).unwrap();
    assert_eq!(value["result"]["outcome"], "completed", "dir");
    assert!(value["result"]["runtimeError"].is_null(), "dir");

    // The PowerShell cmdlet head stays a compatibility refusal (CD h1),
    // and the planted Get-Content.exe must not turn it into an external
    // candidate.
    let refused = run("Get-Content notes.txt");
    assert_eq!(refused.status.code(), Some(64), "Get-Content notes.txt");
    let value: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(
        value["result"]["runtimeError"]["code"], "unsupported_construct",
        "Get-Content notes.txt"
    );
    assert_eq!(
        value["result"]["runtimeError"]["steer"]["kind"], "unsupported_construct",
        "Get-Content notes.txt"
    );
    assert_eq!(
        value["result"]["runtimeError"]["steer"]["command"], "cat",
        "Get-Content notes.txt"
    );
}
