use flint_core::ErrorCode;
use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn request(script: String, cwd: &Path, state: &Path) -> ExecutionRequest {
    ExecutionRequest { script, cwd: cwd.into(), state_root: state.into(), environment: BTreeMap::new(), limits: ExecutionLimits::default(), correlation: BTreeMap::new() }
}

#[tokio::test]
async fn fetch_reauthorizes_redirects_and_streams_a_bounded_body() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap(); let mut request = vec![0; 1024]; let read = stream.read(&mut request).await.unwrap();
            let request = String::from_utf8_lossy(&request[..read]);
            if request.starts_with("GET /redirect ") { stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /body\r\nContent-Length: 0\r\n\r\n").await.unwrap(); }
            else { stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nFlint").await.unwrap(); }
        }
    });
    let workspace = tempfile::tempdir().unwrap(); let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions { workspace_root: workspace.path().into(), state_root: state.path().into(), noninteractive: true }).await.unwrap();

    let result = host.runtime().execute(request(format!("fetch http://{address}/redirect"), workspace.path(), state.path())).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed); assert_eq!(result.stdout.retained, b"Flint"); server.await.unwrap();
}

#[tokio::test]
async fn fetch_limit_fails_without_writing_the_output() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap(); let address = listener.local_addr().unwrap();
    tokio::spawn(async move { let (mut stream, _) = listener.accept().await.unwrap(); let mut request = [0; 512]; let _ = stream.read(&mut request).await; stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n12345678").await.unwrap(); });
    let workspace = tempfile::tempdir().unwrap(); let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions { workspace_root: workspace.path().into(), state_root: state.path().into(), noninteractive: true }).await.unwrap();
    let mut execution = request(format!("fetch -o body.txt http://{address}/body"), workspace.path(), state.path()); execution.limits.network_response_bytes = 4;

    let result = host.runtime().execute(execution).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Failed); assert_eq!(result.runtime_error.unwrap().code, ErrorCode::NetworkLimitExceeded); assert!(!workspace.path().join("body.txt").exists());
}

#[tokio::test]
async fn zip_and_tar_round_trip_through_the_filesystem_broker() {
    let workspace = tempfile::tempdir().unwrap(); let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("source.txt"), "Flint").unwrap(); std::fs::create_dir(workspace.path().join("zip-out")).unwrap(); std::fs::create_dir(workspace.path().join("tar-out")).unwrap();
    let host = LocalHost::open(LocalHostOptions { workspace_root: workspace.path().into(), state_root: state.path().into(), noninteractive: true }).await.unwrap();

    let result = host.runtime().execute(request("zip bundle.zip source.txt; unzip bundle.zip -d zip-out; tar -cf bundle.tar source.txt; tar -xf bundle.tar -C tar-out; cat zip-out/source.txt tar-out/source.txt".into(), workspace.path(), state.path())).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed); assert_eq!(result.stdout.retained, b"FlintFlint");
}

#[tokio::test]
async fn unzip_accepts_overwrite_and_quiet_flags_before_archive() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("source.txt"), "Flint").unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let result = host
        .runtime()
        .execute(request(
            "zip bundle.zip source.txt; unzip -o -q bundle.zip -d out; cat out/source.txt".into(),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"Flint");
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn unsafe_archive_fails_before_destination_mutation() {
    let workspace = tempfile::tempdir().unwrap(); let state = tempfile::tempdir().unwrap();
    let archive = std::fs::File::create(workspace.path().join("bad.zip")).unwrap(); let mut writer = zip::ZipWriter::new(archive);
    writer.start_file("../escaped.txt", zip::write::SimpleFileOptions::default()).unwrap(); writer.write_all(b"bad").unwrap(); writer.finish().unwrap();
    std::fs::create_dir(workspace.path().join("out")).unwrap(); std::fs::write(workspace.path().join("out/keep.txt"), "keep").unwrap();
    let host = LocalHost::open(LocalHostOptions { workspace_root: workspace.path().into(), state_root: state.path().into(), noninteractive: true }).await.unwrap();

    let result = host.runtime().execute(request("unzip bad.zip -d out".into(), workspace.path(), state.path())).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Failed); assert_eq!(std::fs::read_to_string(workspace.path().join("out/keep.txt")).unwrap(), "keep"); assert!(!workspace.path().join("escaped.txt").exists());
}
