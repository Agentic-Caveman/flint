use flint_core::ErrorCode;
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;
use std::time::Duration;

fn install_capability(state: &Path, executable: &Path, digest: &str) {
    let registry = serde_json::json!({
        "schemaVersion": 1,
        "commands": {
            "fixture": {
                "executable": executable,
                "sha256": digest,
                "environment": {}
            }
        }
    });
    std::fs::write(
        state.join("capabilities-v1.json"),
        serde_json::to_vec(&registry).unwrap(),
    )
    .unwrap();
}

fn digest(path: &Path) -> String {
    format!("{:x}", Sha256::digest(std::fs::read(path).unwrap()))
}

fn request(script: &str, cwd: &Path, state: &Path) -> ExecutionRequest {
    ExecutionRequest {
        script: script.into(),
        cwd: cwd.into(),
        state_root: state.into(),
        environment: BTreeMap::new(),
        limits: ExecutionLimits::default(),
        correlation: BTreeMap::new(),
    }
}

async fn host(workspace: &Path, state: &Path) -> LocalHost {
    LocalHost::open(LocalHostOptions {
        workspace_root: workspace.into(),
        state_root: state.into(),
        noninteractive: true,
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn registry_is_explicit_and_never_falls_through_to_path() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = host(workspace.path(), state.path()).await;
    let mut execution = request(
        "definitely-not-a-flint-command",
        workspace.path(),
        state.path(),
    );
    execution
        .environment
        .insert("PATH".into(), std::env::var("PATH").unwrap_or_default());

    let result = host.runtime().execute(execution).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    let error = result.runtime_error.unwrap();
    assert_eq!(error.code, ErrorCode::CapabilityUnknown);
    assert_eq!(error.steer.unwrap().kind, "unknown_command");
}

#[tokio::test]
async fn pinned_capability_preserves_exit_and_bounded_output() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = flint_testkit::fixture_child!();
    install_capability(state.path(), &executable, &digest(&executable));
    let host = host(workspace.path(), state.path()).await;

    let exit = host
        .runtime()
        .execute(request("fixture exit 7", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(exit.outcome, ExecutionOutcome::Completed);
    assert_eq!(exit.shell_exit_code, Some(7));

    let mut execution = request("fixture repeat abc 10", workspace.path(), state.path());
    execution.limits.stdout_retained_bytes = 5;
    let output = host.runtime().execute(execution).await.unwrap();
    assert_eq!(output.stdout.retained, b"abcab");
    assert_eq!(output.stdout.observed_bytes, 30);
    assert!(output.stdout.truncated);
    assert_eq!(
        output.stdout.sha256,
        format!("{:x}", Sha256::digest(b"abc".repeat(10)))
    );
}

#[tokio::test]
async fn digest_drift_fails_before_spawn() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let source = flint_testkit::fixture_child!();
    let executable = state.path().join(if cfg!(windows) {
        "fixture.exe"
    } else {
        "fixture"
    });
    std::fs::copy(&source, &executable).unwrap();
    install_capability(state.path(), &executable, &digest(&executable));
    let host = host(workspace.path(), state.path()).await;
    let mut bytes = std::fs::read(&executable).unwrap();
    bytes.push(0);
    std::fs::write(&executable, bytes).unwrap();

    let result = host
        .runtime()
        .execute(request(
            "fixture echo no > never-opened",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert_eq!(
        result.runtime_error.unwrap().code,
        ErrorCode::CapabilityDrift
    );
    assert!(!workspace.path().join("never-opened").exists());
}

#[cfg(windows)]
#[tokio::test]
async fn native_redirects_expose_missing_targets_through_wrappers() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = flint_testkit::fixture_child!();
    install_capability(state.path(), &executable, &digest(&executable));
    let host = host(workspace.path(), state.path()).await;
    let cwd = workspace.path();

    for (script, path) in [
        ("fixture read-file direct '' > direct", "direct"),
        ("fixture read-file alias '' > alias > ALIAS", "alias"),
        ("env fixture read-file wrapped '' >> wrapped", "wrapped"),
        ("timeout 5 fixture read-file timed '' > timed", "timed"),
        (
            "printf \"xargs ''\" | xargs fixture read-file > xargs",
            "xargs",
        ),
    ] {
        let result = host
            .runtime()
            .execute(request(script, cwd, state.path()))
            .await
            .unwrap();
        assert_eq!(
            result.outcome,
            ExecutionOutcome::Completed,
            "{script}: {result:?}"
        );
        assert_eq!(result.shell_exit_code, Some(0), "{script}: {result:?}");
        assert_eq!(std::fs::read(cwd.join(path)).unwrap(), b"captured\n");
    }

    std::fs::write(cwd.join("existing"), b"prior").unwrap();
    let result = host
        .runtime()
        .execute(request(
            "fixture read-file existing prior > existing",
            cwd,
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.shell_exit_code, Some(0), "{result:?}");
    assert_eq!(std::fs::read(cwd.join("existing")).unwrap(), b"captured\n");
}

#[cfg(windows)]
#[tokio::test]
async fn native_redirect_preserves_child_updates_to_a_placeholder() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = flint_testkit::fixture_child!();
    install_capability(state.path(), &executable, &digest(&executable));
    let host = host(workspace.path(), state.path()).await;
    let result = host
        .runtime()
        .execute(request(
            "fixture write-file changed > changed",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();

    assert_eq!(
        result.runtime_error.as_ref().map(|error| &error.code),
        Some(&ErrorCode::IoDenied),
        "{result:?}"
    );
    assert_eq!(
        std::fs::read(workspace.path().join("changed")).unwrap(),
        b"child update"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn native_redirect_recovers_after_launcher_termination() {
    const CHILD_WORKSPACE: &str = "FLINT_NATIVE_REDIRECT_TEST_CHILD";
    if let Some(path) = std::env::var_os(CHILD_WORKSPACE) {
        let workspace = PathBuf::from(path);
        let state = workspace.parent().unwrap().join("state");
        let host = host(&workspace, &state).await;
        host.runtime()
            .execute(request(
                "fixture hold-visible-output pending ready > pending",
                &workspace,
                &state,
            ))
            .await
            .unwrap();
        return;
    }

    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let state = temp.path().join("state");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&state).unwrap();
    let executable = flint_testkit::fixture_child!();
    install_capability(&state, &executable, &digest(&executable));
    let mut launcher = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "native_redirect_recovers_after_launcher_termination",
        ])
        .env(CHILD_WORKSPACE, &workspace)
        .spawn()
        .unwrap();
    let ready = tokio::time::timeout(Duration::from_secs(5), async {
        while !workspace.join("ready").is_file() {
            assert!(
                launcher.try_wait().unwrap().is_none(),
                "launcher exited before its fixture opened"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let pending = workspace.join("pending");
    let observed_before_exit = pending.is_file();
    launcher.kill().unwrap();
    launcher.wait().unwrap();

    ready.expect("native fixture never signalled readiness");
    assert!(observed_before_exit);
    // The Job Object can still be closing the child handles when the launcher
    // exits. Startup may retry a live file guard, but must retire it promptly.
    tokio::time::timeout(Duration::from_secs(5), async {
        while pending.exists() {
            drop(host(&workspace, &state).await);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("host startup did not retire the orphan placeholder");
}

#[tokio::test]
async fn process_count_and_timeout_are_enforced_after_cleanup() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = flint_testkit::fixture_child!();
    install_capability(state.path(), &executable, &digest(&executable));
    let host = host(workspace.path(), state.path()).await;

    let mut limited = request(
        "fixture echo first; fixture echo second",
        workspace.path(),
        state.path(),
    );
    limited.limits.process_count = 1;
    let result = host.runtime().execute(limited).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert_eq!(
        result.runtime_error.unwrap().code,
        ErrorCode::CapabilitySpawnFailed
    );

    let mut timed = request("fixture sleep-ms 60000", workspace.path(), state.path());
    timed.limits.timeout = Duration::from_millis(100);
    let result = host.runtime().execute(timed).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::TimedOut);
    assert_eq!(result.runtime_error.unwrap().cleanup_complete, Some(true));

    let result = host
        .runtime()
        .execute(request(
            "printf 'one two' | xargs -n 1 fixture echo",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.stdout.retained, b"one\ntwo\n");

    let mut xargs_limited = request(
        "printf 'one two' | xargs -n 1 fixture echo",
        workspace.path(),
        state.path(),
    );
    xargs_limited.limits.process_count = 1;
    let result = host.runtime().execute(xargs_limited).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert_eq!(
        result.runtime_error.unwrap().code,
        ErrorCode::CapabilitySpawnFailed
    );
}

#[tokio::test]
async fn cancellation_and_ordered_descriptor_duplication_are_owned() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = flint_testkit::fixture_child!();
    install_capability(state.path(), &executable, &digest(&executable));
    let host = host(workspace.path(), state.path()).await;

    let result = host
        .runtime()
        .execute(request(
            "fixture stderr error > combined.txt 2>&1",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(
        std::fs::read(workspace.path().join("combined.txt")).unwrap(),
        b"error\n"
    );

    let result = host
        .runtime()
        .execute(request(
            "fixture stderr captured 2>&1 > stdout.txt",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.stdout.retained, b"captured\n");
    assert_eq!(
        std::fs::read(workspace.path().join("stdout.txt")).unwrap(),
        b""
    );

    let handle = host
        .runtime()
        .start(request(
            "fixture spawn-child",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    handle.cancel();
    let result = handle.wait().await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Cancelled, "{result:?}");
    assert_eq!(result.runtime_error.unwrap().cleanup_complete, Some(true));
}

#[cfg(windows)]
#[tokio::test]
#[ignore = "manual probe; set FLINT_RUFF_PATH and FLINT_PIP_PATH to run"]
async fn real_installed_external_capabilities() {
    let Some(ruff) = std::env::var_os("FLINT_RUFF_PATH").map(PathBuf::from) else {
        return;
    };
    let Some(pip) = std::env::var_os("FLINT_PIP_PATH").map(PathBuf::from) else {
        return;
    };

    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let ruff_sha256 = digest(&ruff);
    let pip_sha256 = digest(&pip);

    let registry = serde_json::json!({
        "schemaVersion": 1,
        "commands": {
            "ruff": {
                "executable": &ruff,
                "sha256": ruff_sha256,
                "environment": {}
            },
            "pip": {
                "executable": &pip,
                "sha256": pip_sha256,
                "environment": {}
            }
        }
    });
    std::fs::write(
        state.path().join("capabilities-v1.json"),
        serde_json::to_vec(&registry).unwrap(),
    )
    .unwrap();

    let host = host(workspace.path(), state.path()).await;
    let mut environment = BTreeMap::new();
    for name in ["PATH", "SYSTEMROOT"] {
        if let Some(value) = std::env::var_os(name) {
            environment.insert(name.into(), value.to_string_lossy().into_owned());
        }
    }

    for (name, executable) in [("ruff", ruff), ("pip", pip)] {
        let mut flint_request =
            request(&format!("{name} --version"), workspace.path(), state.path());
        flint_request.environment = environment.clone();
        let flint = host
            .runtime()
            .execute(flint_request)
            .await
            .unwrap_or_else(|error| panic!("{name} Flint execution failed: {error:?}"));

        assert_eq!(
            flint.outcome,
            ExecutionOutcome::Completed,
            "{name} did not complete through Flint: {:?}",
            flint.runtime_error
        );

        let direct = std::process::Command::new(executable)
            .arg("--version")
            .current_dir(workspace.path())
            .env_clear()
            .envs(&environment)
            .output()
            .unwrap_or_else(|error| panic!("{name} direct execution failed: {error}"));
        let direct_exit = direct
            .status
            .code()
            .unwrap_or_else(|| panic!("{name} direct execution ended without an exit code"));

        assert_eq!(
            flint.shell_exit_code,
            Some(direct_exit),
            "{name} exit status differs between Flint and direct execution"
        );
        assert_eq!(
            flint.stdout.retained, direct.stdout,
            "{name} stdout differs between Flint and direct execution"
        );
        assert_eq!(
            flint.stderr.retained, direct.stderr,
            "{name} stderr differs between Flint and direct execution"
        );

        println!(
            "{name}: exit={direct_exit}, stdout={:?}, stderr={:?}",
            String::from_utf8_lossy(&flint.stdout.retained),
            String::from_utf8_lossy(&flint.stderr.retained),
        );
    }
}

#[tokio::test]
async fn process_count_is_shared_across_command_substitutions() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = flint_testkit::fixture_child!();
    install_capability(state.path(), &executable, &digest(&executable));
    let host = host(workspace.path(), state.path()).await;

    let make = |script: &'static str, process_count: u32| {
        let mut execution = request(script, workspace.path(), state.path());
        execution.limits = ExecutionLimits {
            process_count,
            ..ExecutionLimits::default()
        };
        execution
    };

    // Two nested spawns against a request-wide budget of exactly two: allowed.
    let result = host
        .runtime()
        .execute(make("echo $(fixture repeat a 1) $(fixture repeat a 1)", 2))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.stdout.retained, b"a a\n");

    // A third nested spawn must draw on the SAME exhausted budget — it must
    // not get a fresh count merely because it happens inside $().
    let result = host
        .runtime()
        .execute(make(
            "echo $(fixture repeat a 1) $(fixture repeat a 1) $(fixture repeat a 1)",
            2,
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    let error = result.runtime_error.expect("budget refusal");
    assert_eq!(error.code, ErrorCode::CapabilitySpawnFailed);
    assert!(error.message.contains("process count limit exceeded: 2"));
}

#[tokio::test]
async fn timeout_propagates_into_a_running_nested_substitution() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = flint_testkit::fixture_child!();
    install_capability(state.path(), &executable, &digest(&executable));
    let host = host(workspace.path(), state.path()).await;

    let mut execution = request(
        "echo $(fixture sleep-ms 60000)",
        workspace.path(),
        state.path(),
    );
    execution.limits = ExecutionLimits {
        timeout: Duration::from_millis(500),
        ..ExecutionLimits::default()
    };
    let result = host.runtime().execute(execution).await.unwrap();
    // The relay forwards the coordinator's deadline into the nested
    // execution, so the substitution cannot outlive its request.
    assert_eq!(result.outcome, ExecutionOutcome::TimedOut);
    assert_eq!(
        result.runtime_error.map(|error| error.code),
        Some(ErrorCode::TimedOut)
    );
}
