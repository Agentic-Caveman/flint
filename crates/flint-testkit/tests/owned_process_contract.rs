use flint_runtime::process::{
    host_execution_form, run, spawn_owned, OwnedProcess, ProcessSpec, ProcessStdin,
};
use flint_testkit::fixture_child;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

fn spec(workspace: &Path, args: &[&str]) -> ProcessSpec {
    let mut environment = BTreeMap::new();
    environment.insert(OsString::from("FLINT_OWNED_MARKER"), OsString::from("present"));
    ProcessSpec {
        executable: fixture_child!(),
        args: args.iter().map(OsString::from).collect(),
        cwd: host_execution_form(workspace),
        environment,
        stdin: ProcessStdin::Closed,
    }
}

#[tokio::test]
async fn live_session_exchanges_multiple_messages_then_waits_gracefully() {
    let workspace = tempfile::tempdir().unwrap();
    let mut process = spawn_owned(&spec(workspace.path(), &["line-echo"])).unwrap();
    let mut stdin = process.stdin_mut().take().unwrap();
    let mut stdout = tokio::io::BufReader::new(process.stdout_mut().take().unwrap());

    for round in 1..=3u32 {
        stdin
            .write_all(format!("message-{round}\n").as_bytes())
            .await
            .unwrap();
        stdin.flush().await.unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim(), format!("message-{round}"));
    }
    stdin.write_all(b"quit\n").await.unwrap();
    stdin.flush().await.unwrap();
    drop(stdin);

    // The stderr pipe must also be drained before waiting.
    let mut stderr = process.stderr_mut().take().unwrap();
    let mut drain = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut stderr, &mut drain)
        .await
        .unwrap();

    let code = process.wait().await.unwrap();
    assert_eq!(code, 0);
}

#[tokio::test]
async fn closing_stdin_ends_the_child_gracefully() {
    let workspace = tempfile::tempdir().unwrap();
    let mut process = spawn_owned(&spec(workspace.path(), &["line-echo"])).unwrap();
    process.stdin_mut().take(); // close without sending quit
    let code = process.wait().await.unwrap();
    assert_eq!(code, 0);
}

#[tokio::test]
async fn cleared_environment_carries_only_spec_values() {
    let workspace = tempfile::tempdir().unwrap();

    let mut process =
        spawn_owned(&spec(workspace.path(), &["getenv", "FLINT_OWNED_MARKER"])).unwrap();
    let mut stdout = process.stdout_mut().take().unwrap();
    let mut output = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut stdout, &mut output)
        .await
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output).trim(), "present");

    // Ambient variables are absent even when the parent has them.
    if std::env::var_os("PATH").is_some() {
        let mut process = spawn_owned(&spec(workspace.path(), &["getenv", "PATH"])).unwrap();
        let mut stdout = process.stdout_mut().take().unwrap();
        let mut output = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut stdout, &mut output)
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output).trim(), "");
    }
}

#[tokio::test]
async fn terminate_reaps_the_owned_tree_promptly() {
    let workspace = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    let mut process = spawn_owned(&spec(workspace.path(), &["spawn-child"])).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    process.terminate().await.unwrap();
    // The fixture sleeps for 60 seconds; a prompt reap proves the tree died.
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn owner_drop_terminates_without_waiting() {
    let workspace = tempfile::tempdir().unwrap();
    let process: OwnedProcess = spawn_owned(&spec(workspace.path(), &["sleep-ms", "60000"])).unwrap();
    drop(process);
}

#[tokio::test]
async fn run_reports_output_limit_and_stops_the_tree() {
    let workspace = tempfile::tempdir().unwrap();
    let (_keep_sender_open, mut cancel) = tokio::sync::oneshot::channel::<()>();
    let output = run(
        spec(workspace.path(), &["repeat", "abcde", "1000000"]),
        &mut cancel,
        64 * 1024,
    )
    .await
    .unwrap();
    assert!(output.output_limit_exceeded);
}

#[tokio::test]
async fn run_cancel_terminates_a_long_lived_child() {
    let workspace = tempfile::tempdir().unwrap();
    let (cancel_tx, mut cancel) = tokio::sync::oneshot::channel::<()>();
    let started = std::time::Instant::now();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let _ = cancel_tx.send(());
    });
    let output = run(
        spec(workspace.path(), &["sleep-ms", "60000"]),
        &mut cancel,
        u64::MAX,
    )
    .await
    .unwrap();
    assert!(output.cancelled);
    assert!(started.elapsed() < Duration::from_secs(10));
}
