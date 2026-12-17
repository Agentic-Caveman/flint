use flint_core::ErrorCode;
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn request(script: String, cwd: &Path, state: &Path) -> ExecutionRequest {
    ExecutionRequest {
        script,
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
async fn loopback_fetch_reauthorizes_redirects_and_enforces_body_and_time_limits() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = [0; 1024];
            let read = stream.read(&mut bytes).await.unwrap();
            if String::from_utf8_lossy(&bytes[..read]).starts_with("GET /redirect ") {
                stream
                    .write_all(
                        b"HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: /body\r\nContent-Length: 0\r\n\r\n",
                    )
                    .await
                    .unwrap();
            } else {
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 5\r\n\r\nFlint",
                    )
                    .await
                    .unwrap();
            }
        }
    });
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = host(workspace.path(), state.path()).await;

    let result = host
        .runtime()
        .execute(request(
            format!("fetch http://{address}/redirect"),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.stdout.retained, b"Flint");
    let authorized_urls = result
        .evidence
        .iter()
        .filter_map(|event| event.fields.get("url").and_then(|value| value.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(authorized_urls.len(), 2);
    assert!(authorized_urls[0].ends_with("/redirect"));
    assert!(authorized_urls[1].ends_with("/body"));
    server.await.unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let delayed = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 512];
        let _ = stream.read(&mut bytes).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
    });
    let mut timed = request(
        format!("fetch http://{address}/slow"),
        workspace.path(),
        state.path(),
    );
    timed.limits.timeout = Duration::from_millis(50);
    let result = host.runtime().execute(timed).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::TimedOut);
    delayed.abort();
}

#[tokio::test]
async fn fetch_denies_non_loopback_credentials_and_marks_over_limit_output_files() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = host(workspace.path(), state.path()).await;

    for url in [
        "https://example.com",
        "http://user:secret@127.0.0.1/private",
    ] {
        let result = host
            .runtime()
            .execute(request(
                format!("fetch {url}"),
                workspace.path(),
                state.path(),
            ))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Denied);
        assert_eq!(result.runtime_error.unwrap().code, ErrorCode::NetworkDenied);
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 512];
        let _ = stream.read(&mut bytes).await;
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n12345678")
            .await
            .unwrap();
    });
    let mut limited = request(
        format!("fetch -o body.txt http://{address}/body"),
        workspace.path(),
        state.path(),
    );
    limited.limits.network_response_bytes = 4;
    let result = host.runtime().execute(limited).await.unwrap();
    server.await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert!(result.stdout.retained.is_empty());
    assert_eq!(
        std::fs::read(workspace.path().join("body.txt")).unwrap(),
        b"1234\n...[Flint fetch response truncated at the configured limit]...\n"
    );
    assert_eq!(
        result
            .evidence
            .iter()
            .find(|event| event.kind == "fetch_response")
            .unwrap()
            .fields["truncated"],
        serde_json::json!(true)
    );
}

#[tokio::test]
async fn zip_tar_and_gzip_round_trip_in_lexical_order() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("source")).unwrap();
    std::fs::write(workspace.path().join("source/b.txt"), "B").unwrap();
    std::fs::write(workspace.path().join("source/a.txt"), "A").unwrap();
    for directory in ["zip-out", "tar-out", "tgz-out"] {
        std::fs::create_dir(workspace.path().join(directory)).unwrap();
    }
    let host = host(workspace.path(), state.path()).await;
    let script = "zip bundle.zip source; unzip bundle.zip -d zip-out; tar -cf bundle.tar source; tar -xf bundle.tar -C tar-out; tar -czf bundle.tgz source; tar -xzf bundle.tgz -C tgz-out";

    let result = host
        .runtime()
        .execute(request(script.into(), workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    for directory in ["zip-out", "tar-out", "tgz-out"] {
        assert_eq!(
            std::fs::read(workspace.path().join(directory).join("source/a.txt")).unwrap(),
            b"A"
        );
        assert_eq!(
            std::fs::read(workspace.path().join(directory).join("source/b.txt")).unwrap(),
            b"B"
        );
    }
}

#[tokio::test]
async fn archive_traversal_devices_links_and_limits_fail_before_commit() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("out")).unwrap();
    std::fs::write(workspace.path().join("out/keep.txt"), "keep").unwrap();

    for (name, entry) in [
        ("traversal.zip", "../escape.txt"),
        ("absolute.zip", "/absolute.txt"),
        ("device.zip", "COM9.txt"),
        ("stream.zip", "file.txt:stream"),
    ] {
        let file = std::fs::File::create(workspace.path().join(name)).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file(entry, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"bad").unwrap();
        writer.finish().unwrap();
    }
    let file = std::fs::File::create(workspace.path().join("many.zip")).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    for name in ["one.txt", "two.txt"] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"1234").unwrap();
    }
    writer.finish().unwrap();

    let tar_file = std::fs::File::create(workspace.path().join("link.tar")).unwrap();
    let mut tar = tar::Builder::new(tar_file);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_mode(0o777);
    header.set_cksum();
    tar.append_link(&mut header, "link.txt", "target.txt")
        .unwrap();
    tar.finish().unwrap();

    let host = host(workspace.path(), state.path()).await;
    for archive in ["traversal.zip", "absolute.zip", "device.zip", "stream.zip"] {
        let result = host
            .runtime()
            .execute(request(
                format!("unzip {archive} -d out"),
                workspace.path(),
                state.path(),
            ))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "{archive}");
    }
    let result = host
        .runtime()
        .execute(request(
            "tar -xf link.tar -C out".into(),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Failed);

    let mut entry_limited = request(
        "unzip many.zip -d out".into(),
        workspace.path(),
        state.path(),
    );
    entry_limited.limits.archive_entries = 1;
    let result = host.runtime().execute(entry_limited).await.unwrap();
    assert_eq!(
        result.runtime_error.unwrap().code,
        ErrorCode::ArchiveLimitExceeded
    );
    let mut byte_limited = request(
        "unzip many.zip -d out".into(),
        workspace.path(),
        state.path(),
    );
    byte_limited.limits.archive_expanded_bytes = 4;
    let result = host.runtime().execute(byte_limited).await.unwrap();
    assert_eq!(
        result.runtime_error.unwrap().code,
        ErrorCode::ArchiveLimitExceeded
    );

    assert_eq!(
        std::fs::read(workspace.path().join("out/keep.txt")).unwrap(),
        b"keep"
    );
    assert_eq!(
        std::fs::read_dir(workspace.path().join("out"))
            .unwrap()
            .count(),
        1
    );
    assert!(!workspace.path().join("escape.txt").exists());
}
