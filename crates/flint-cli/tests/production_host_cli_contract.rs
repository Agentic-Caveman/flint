//! Production-host migration: direct CLI authority is selected, never inferred from a TTY.
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

fn run(project: &Path, state: &Path, options: &[&str], script: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_flint-cli"))
        .arg("--json").args(options).args(["run", script, "--cwd"])
        .arg(project).arg("--state-dir").arg(state).output().unwrap()
}
fn value(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error|
        panic!("{error}: stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
}
fn fixture() -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    // Winsock: an accepted socket inherits the listening socket's
                    // non-blocking mode, so the read below would return WouldBlock
                    // before the request arrives and the reply would race the
                    // client. Restore blocking mode so the read timeout applies.
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                    let mut bytes = [0; 8192];
                    let _ = stream.read(&mut bytes);
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nnetwork").unwrap();
                    return;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline =>
                    std::thread::sleep(std::time::Duration::from_millis(10)),
                Err(error) => panic!("fixture did not receive allowed request: {error}"),
            }
        }
    });
    (url, worker)
}

#[test]
fn operator_default_reads_and_writes_outside_cwd_in_json_non_tty_mode() {
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let state = area.path().join("state");
    let outside = area.path().join("outside.txt");
    std::fs::write(&outside, b"outside").unwrap();
    let script = format!("cat '{}'; printf changed > '{}'", outside.display(), outside.display());
    let output = run(&project, &state, &[], &script);
    assert!(output.status.success(), "{}", value(&output));
    assert_eq!(std::fs::read(&outside).unwrap(), b"changed");
    let result = value(&output);
    assert_eq!(result["result"]["stdout"]["retained"], serde_json::json!(b"outside"));
    assert!(result["result"]["evidence"].as_array().unwrap().iter().any(|event|
        event["kind"] == "effective_policy" && event["fields"]["profile"] == "operator"), "{result}");
}

#[test]
fn operator_network_allowed_and_file_narrowed_network_denied_keep_local_pipeline() {
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let state = area.path().join("state");
    let (url, server) = fixture();
    let output = run(&project, &state, &[], &format!("fetch {url}"));
    assert!(output.status.success(), "{}", value(&output));
    assert_eq!(value(&output)["result"]["stdout"]["retained"], serde_json::json!(b"network"));
    server.join().unwrap();
    let policy = area.path().join("network-off.toml");
    std::fs::write(&policy, "schema_version = 1\n[filesystem]\nmode = 'os'\n[network]\nmode = 'deny'\n[process]\nmode = 'granted-only'\n").unwrap();
    let output = run(&project, &state, &["--policy-file", policy.to_str().unwrap()],
        "printf ready | grep ready; fetch http://127.0.0.1:1/");
    assert_eq!(output.status.code(), Some(77), "{}", value(&output));
    let result = value(&output);
    assert_eq!(result["result"]["runtimeError"]["code"], "network_denied", "{result}");
    assert_eq!(result["result"]["stdout"]["retained"], serde_json::json!(b"ready\n"));
}

#[test]
fn locked_denies_escape_and_cannot_be_elevated_by_project_config() {
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("flint.toml"), "policy_profile = 'operator'\n[network]\nmode = 'allow'\n").unwrap();
    let outside = area.path().join("outside");
    std::fs::write(&outside, b"private").unwrap();
    let state = area.path().join("state");
    let output = run(&project, &state, &["--policy-profile", "locked"], &format!("cat '{}'", outside.display()));
    assert_eq!(output.status.code(), Some(77), "{}", value(&output));
    let output = run(&project, &state, &["--policy-profile", "locked"], "printf ready; fetch https://example.org/");
    assert_eq!(output.status.code(), Some(77), "{}", value(&output));
    assert_eq!(value(&output)["result"]["runtimeError"]["code"], "network_denied");
}

#[test]
fn invalid_selected_policy_never_falls_back_or_executes_effect() {
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let state = area.path().join("state");
    let policy = area.path().join("invalid.toml");
    for text in ["schema_version = 999", "schema_version = 1\nunknown = true", "malformed !"] {
        std::fs::write(&policy, text).unwrap();
        let output = run(&project, &state, &["--policy-file", policy.to_str().unwrap()], "touch must-not-exist");
        assert!(!output.status.success());
        assert_eq!(value(&output)["ok"], false);
        assert!(!project.join("must-not-exist").exists());
    }
    let output = run(&project, &state, &["--policy-file", "relative.toml"], "touch must-not-exist");
    assert!(!output.status.success());
    assert!(!project.join("must-not-exist").exists());
}

#[test]
fn operator_cannot_rewrite_grants_or_active_policy() {
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let state = area.path().join("state");
    let target = state.join("capabilities-v1.json");
    let output = run(&project, &state, &[], &format!("printf corrupt > '{}'", target.display()));
    assert_eq!(output.status.code(), Some(77), "{}", value(&output));
    assert!(!target.exists());
    let policy = area.path().join("active.toml");
    let bytes = "schema_version = 1\n[filesystem]\nmode = 'os'\n[network]\nmode = 'deny'\n[process]\nmode = 'granted-only'\n";
    std::fs::write(&policy, bytes).unwrap();
    let output = run(&project, &state, &["--policy-file", policy.to_str().unwrap()], &format!("printf corrupt > '{}'", policy.display()));
    assert_eq!(output.status.code(), Some(77), "{}", value(&output));
    assert_eq!(std::fs::read_to_string(policy).unwrap(), bytes);
}

#[test]
fn policy_inspection_is_explicit_and_does_not_create_runtime_state() {
    let area = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_flint-cli"))
        .env("LOCALAPPDATA", area.path()).env("XDG_DATA_HOME", area.path())
        .args(["--json", "policy", "show"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let result = value(&output);
    assert_eq!(result["policy"]["profile"], "operator", "{result}");
    assert_eq!(result["policy"]["process"]["mode"], "granted-only", "{result}");
    assert_eq!(result["policy"]["strongerContainment"], false, "{result}");
    assert_eq!(std::fs::read_dir(area.path()).unwrap().count(), 0);
}

#[test]
fn archive_destination_obeys_selected_policy_outside_cwd() {
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    let state = area.path().join("state");
    let destination = area.path().join("outside/deep");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("input.txt"), b"verified").unwrap();
    let output = run(&project, &state, &[], &format!(
        "zip payload.zip input.txt; unzip payload.zip -d '{}'", destination.display()));
    assert!(output.status.success(), "{}", value(&output));
    assert_eq!(std::fs::read(destination.join("input.txt")).unwrap(), b"verified");
    let denied = area.path().join("denied");
    let output = run(&project, &state, &["--policy-profile", "trusted-workspace"],
        &format!("unzip payload.zip -d '{}'", denied.display()));
    assert_eq!(output.status.code(), Some(77), "{}", value(&output));
    assert!(!denied.exists());
}

#[test]
fn scripts_cannot_mutate_runtime_state_even_with_operator_authority() {
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    let state = area.path().join("state");
    std::fs::create_dir(&project).unwrap();
    for spelling in [state.clone(), state.with_file_name("STATE")] {
        if spelling != state && !cfg!(windows) { continue; }
        let output = run(&project, &state, &[], &format!(
            "printf corrupt > '{}'", spelling.join("ordinary.txt").display()));
        assert_eq!(output.status.code(), Some(77), "{}", value(&output));
        assert!(!state.join("ordinary.txt").exists());
    }
}

#[test]
fn supervised_is_explicitly_unavailable_without_side_effects() {
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    let state = area.path().join("state");
    std::fs::create_dir(&project).unwrap();
    let output = run(&project, &state, &["--policy-profile", "supervised"], "touch forbidden");
    assert_eq!(output.status.code(), Some(77));
    assert_eq!(value(&output)["error"]["code"], "approval_required");
    assert!(!state.exists());
    assert!(!project.join("forbidden").exists());
}
