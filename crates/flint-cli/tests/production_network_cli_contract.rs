use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;

fn execute(policy: Option<&std::path::Path>, script: &str) -> Value {
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_flint-cli"));
    cmd.arg("--json");
    if let Some(policy) = policy { cmd.arg("--policy-file").arg(policy); }
    let output = cmd.arg("run").arg(script).arg("--cwd").arg(project.path())
        .arg("--state-dir").arg(state.path()).output().unwrap();
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error|
        panic!("{error}: stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
}

#[test]
fn selected_origin_is_reauthorized_at_redirect_before_denied_target_connects() {
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    first.set_nonblocking(true).unwrap();
    let target = TcpListener::bind("127.0.0.1:0").unwrap();
    target.set_nonblocking(true).unwrap();
    let first_url = format!("http://{}", first.local_addr().unwrap());
    let target_url = format!("http://{}/denied", target.local_addr().unwrap());
    let area = tempfile::tempdir().unwrap();
    let policy = area.path().join("origins.toml");
    std::fs::write(&policy, format!("schema_version = 1\n[filesystem]\nmode = 'os'\n[network]\nmode = 'origins'\norigins = ['{first_url}']\n[process]\nmode = 'granted-only'\n")).unwrap();
    let server = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            match first.accept() {
                Ok((mut stream, _)) => {
                    // Winsock: an accepted socket inherits the listening socket's
                    // non-blocking mode, so the read below would fail with
                    // WouldBlock before the request arrives. Restore blocking mode
                    // so the read timeout applies; genuine errors still surface.
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
                    let mut request = Vec::new();
                    while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                        let mut chunk = [0; 4096];
                        let amount = stream.read(&mut chunk).unwrap();
                        assert!(amount > 0, "HTTP request ended before headers");
                        request.extend_from_slice(&chunk[..amount]);
                        assert!(request.len() <= 16384, "bounded fixture headers");
                    }
                    stream.write_all(format!("HTTP/1.1 302 Found\r\nLocation: {target_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).unwrap();
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline =>
                    std::thread::sleep(std::time::Duration::from_millis(10)),
                Err(error) => panic!("allowed origin never contacted: {error}"),
            }
        }
    });
    let value = execute(Some(&policy), &format!("printf ready; fetch {first_url}/start"));
    server.join().unwrap();
    assert_eq!(value["result"]["runtimeError"]["code"], "network_denied", "{value}");
    assert_eq!(value["result"]["stdout"]["retained"], serde_json::json!(b"ready"));
    assert!(matches!(target.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock), "denied target must receive no TCP connection");
}

#[test]
fn operator_validates_credentials_and_distinguishes_transport_failure() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let value = execute(None, &format!("fetch http://user:password@{address}/"));
    assert_eq!(value["result"]["runtimeError"]["code"], "network_denied", "{value}");
    assert!(matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock));
    drop(listener);
    let value = execute(None, &format!("fetch http://{address}/"));
    assert_eq!(value["result"]["outcome"], "completed", "transport is a command failure, not a policy refusal: {value}");
    assert_eq!(value["result"]["shellExitCode"], 7);
    assert!(value["result"]["runtimeError"].is_null());
    assert!(value["result"]["stderr"]["observedBytes"].as_u64().unwrap() > 0);
}

#[test]
fn agent_bootstrap_has_restricted_default_and_supervised_is_not_operator() {
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let config = flint_cli::selected_policy(None, None, project.path(), state.path(), true).unwrap();
    let config = serde_json::to_value(config).unwrap();
    assert_eq!(config["profile"], "locked");
    assert_eq!(config["network"]["mode"], "deny");
    let error = flint_cli::selected_policy(Some("supervised"), None, project.path(), state.path(), false).unwrap_err();
    assert_eq!(error.code, flint_core::ErrorCode::ApprovalRequired);
}
