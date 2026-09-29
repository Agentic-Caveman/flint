use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn request(script: String, cwd: &Path, state: &Path) -> ExecutionRequest {
    ExecutionRequest { script, cwd: cwd.into(), state_root: state.into(), environment: BTreeMap::new(), limits: ExecutionLimits::default(), correlation: BTreeMap::new() }
}

async fn serve_once(response: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 1024];
        let _ = stream.read(&mut request).await.unwrap();
        stream.write_all(&response).await.unwrap();
    });
    (format!("http://{address}/body"), server)
}

async fn serve_routes(
    routes: Vec<(&'static str, Vec<u8>)>,
) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut paths = Vec::new();
        for (expected_path, response) in routes {
            let (mut stream, _) = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                listener.accept(),
            )
            .await
            .expect("fixture timed out waiting for the next redirect hop")
            .unwrap();
            let mut request = Vec::new();
            loop {
                let mut chunk = [0; 1024];
                let read = stream.read(&mut chunk).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let line = String::from_utf8_lossy(&request);
            let path = line.split_ascii_whitespace().nth(1).unwrap().to_string();
            assert_eq!(path, expected_path);
            paths.push(path);
            stream.write_all(&response).await.unwrap();
        }
        paths
    });
    (format!("http://{address}"), server)
}

fn response(status: &str, headers: &[&str], body: &[u8]) -> Vec<u8> {
    let mut response = format!("HTTP/1.1 {status}\r\n{}\r\n\r\n", headers.join("\r\n"))
        .into_bytes();
    response.extend_from_slice(body);
    response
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
async fn fetch_returns_non_2xx_status_and_body_as_a_successful_http_response() {
    let (url, server) = serve_once(
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 7\r\nConnection: close\r\n\r\nmissing".to_vec(),
    )
    .await;
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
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
            format!("fetch {url}"),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"missing");
    assert!(result.stderr.retained.is_empty());
    let response = result
        .evidence
        .iter()
        .find(|event| event.kind == "fetch_response")
        .expect("the HTTP response metadata is part of execution evidence");
    assert_eq!(response.fields["status"], serde_json::json!(404));
    assert_eq!(response.fields["responseBytes"], serde_json::json!(7));
    assert_eq!(response.fields["finalUrl"], serde_json::json!(url));
    assert_eq!(response.fields["hops"], serde_json::json!([url]));
}

#[tokio::test]
async fn fetch_preserves_http_statuses_bodies_and_duplicate_headers() {
    let cases = vec![
        (
            "200 body",
            response(
                "200 OK",
                &["Content-Length: 5", "Connection: close"],
                b"Flint",
            ),
            200,
            b"Flint".to_vec(),
        ),
        (
            "200 empty",
            response("200 OK", &["Content-Length: 0", "Connection: close"], b""),
            200,
            Vec::new(),
        ),
        (
            "204",
            response("204 No Content", &["Content-Length: 0", "Connection: close"], b""),
            204,
            Vec::new(),
        ),
        (
            "404 empty",
            response("404 Not Found", &["Connection: close"], b""),
            404,
            Vec::new(),
        ),
        (
            "malformed redirect location",
            response(
                "302 Found",
                &[
                    "Location: http://[",
                    "Content-Length: 8",
                    "Connection: close",
                ],
                b"redirect",
            ),
            302,
            b"redirect".to_vec(),
        ),
        (
            "500 body",
            response(
                "500 Internal Server Error",
                &["Content-Length: 4", "Connection: close"],
                b"oops",
            ),
            500,
            b"oops".to_vec(),
        ),
        (
            "non-UTF8 body",
            response(
                "200 OK",
                &["Content-Length: 3", "Connection: close"],
                &[0xff, 0, 0x80],
            ),
            200,
            vec![0xff, 0, 0x80],
        ),
        (
            "absent Content-Length",
            response("200 OK", &["Connection: close"], b"eof body"),
            200,
            b"eof body".to_vec(),
        ),
    ];
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    for (label, wire_response, status, body) in cases {
        let (url, server) = serve_once(wire_response).await;
        let result = host
            .runtime()
            .execute(request(
                format!("fetch {url}"),
                workspace.path(),
                state.path(),
            ))
            .await
            .unwrap();
        server.await.unwrap();

        assert_eq!(result.outcome, ExecutionOutcome::Completed, "{label}: {result:?}");
        assert_eq!(result.shell_exit_code, Some(0), "{label}");
        assert_eq!(result.stdout.retained, body, "{label}");
        assert!(result.stderr.retained.is_empty(), "{label}");
        let evidence = result
            .evidence
            .iter()
            .find(|event| event.kind == "fetch_response")
            .expect("response metadata");
        assert_eq!(evidence.fields["status"], serde_json::json!(status), "{label}");
        assert_eq!(
            evidence.fields["responseBytes"],
            serde_json::json!(body.len()),
            "{label}"
        );
        assert_eq!(evidence.fields["truncated"], serde_json::json!(false), "{label}");
    }

    let (url, server) = serve_once(response(
        "200 OK",
        &[
            "Set-Cookie: first=1",
            "Set-Cookie: second=2",
            "Content-Length: 0",
            "Connection: close",
        ],
        b"",
    ))
    .await;
    let result = host
        .runtime()
        .execute(request(
            format!("fetch {url}"),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    server.await.unwrap();
    let headers = result
        .evidence
        .iter()
        .find(|event| event.kind == "fetch_response")
        .unwrap()
        .fields["headers"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        headers
            .iter()
            .filter(|header| header[0] == "set-cookie")
            .count(),
        2
    );
}

#[tokio::test]
async fn fetch_writes_non_2xx_body_to_the_authorized_output_file() {
    let (url, server) = serve_once(
        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfailure".to_vec(),
    )
    .await;
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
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
            format!("fetch -o body.txt {url}"),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert!(result.stdout.retained.is_empty());
    assert!(result.stderr.retained.is_empty());
    assert_eq!(std::fs::read(workspace.path().join("body.txt")).unwrap(), b"failure");
}

#[tokio::test]
async fn fetch_follows_supported_redirect_statuses_and_records_every_hop() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    for status in [
        "301 Moved Permanently",
        "302 Found",
        "307 Temporary Redirect",
        "308 Permanent Redirect",
    ] {
        let redirect = response(
            status,
            &["Location: /final", "Content-Length: 0", "Connection: close"],
            b"",
        );
        let (base, server) = serve_routes(vec![
            ("/start", redirect),
            (
                "/final",
                response(
                    "200 OK",
                    &["Content-Length: 5", "Connection: close"],
                    b"Flint",
                ),
            ),
        ])
        .await;
        let initial = format!("{base}/start");
        let final_url = format!("{base}/final");
        let result = host
            .runtime()
            .execute(request(
                format!("fetch {initial}"),
                workspace.path(),
                state.path(),
            ))
            .await
            .unwrap();
        let paths = server.await.unwrap();

        assert_eq!(result.outcome, ExecutionOutcome::Completed, "{status}: {result:?}");
        assert_eq!(result.shell_exit_code, Some(0), "{status}");
        assert_eq!(result.stdout.retained, b"Flint", "{status}");
        assert_eq!(paths, vec!["/start", "/final"], "{status}");
        let evidence = result
            .evidence
            .iter()
            .find(|event| event.kind == "fetch_response")
            .unwrap();
        assert_eq!(evidence.fields["status"], serde_json::json!(200), "{status}");
        assert_eq!(
            evidence.fields["hops"],
            serde_json::json!([initial, final_url]),
            "{status}"
        );
    }

    let (base, server) = serve_routes(vec![
        (
            "/first",
            response(
                "301 Moved Permanently",
                &["Location: /second", "Content-Length: 0", "Connection: close"],
                b"",
            ),
        ),
        (
            "/second",
            response(
                "302 Found",
                &["Location: /final", "Content-Length: 0", "Connection: close"],
                b"",
            ),
        ),
        (
            "/final",
            response(
                "200 OK",
                &["Content-Length: 5", "Connection: close"],
                b"Flint",
            ),
        ),
    ])
    .await;
    let initial = format!("{base}/first");
    let result = host
        .runtime()
        .execute(request(
            format!("fetch {initial}"),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(server.await.unwrap(), vec!["/first", "/second", "/final"]);
    let evidence = result
        .evidence
        .iter()
        .find(|event| event.kind == "fetch_response")
        .unwrap();
    assert_eq!(
        evidence.fields["hops"],
        serde_json::json!([
            initial,
            format!("{base}/second"),
            format!("{base}/final")
        ])
    );
}

#[tokio::test]
async fn fetch_stops_redirect_loops_at_ten_hops_with_shell_failure() {
    let redirect = response(
        "302 Found",
        &["Location: /loop", "Content-Length: 0", "Connection: close"],
        b"",
    );
    let (base, server) = serve_routes(vec![("/loop", redirect); 11]).await;
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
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
            format!("fetch -o loop.txt {base}/loop"),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    let paths = server.await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(7));
    assert!(result.stdout.retained.is_empty());
    assert!(!result.stderr.retained.is_empty());
    assert!(!workspace.path().join("loop.txt").exists());
    assert_eq!(paths.len(), 11);
}

#[tokio::test]
async fn transport_and_truncated_body_fail_without_publishing_output() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let result = host
        .runtime()
        .execute(request(
            format!("fetch -o unavailable.txt http://{address}/"),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(7));
    assert!(result.stdout.retained.is_empty());
    assert!(!result.stderr.retained.is_empty());
    assert!(!workspace.path().join("unavailable.txt").exists());

    std::fs::write(workspace.path().join("body.txt"), b"old").unwrap();
    let (url, server) = serve_once(
        b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nshort".to_vec(),
    )
    .await;
    let result = host
        .runtime()
        .execute(request(
            format!("fetch -o body.txt {url}"),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    server.await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(7));
    assert!(result.stdout.retained.is_empty());
    assert!(!result.stderr.retained.is_empty());
    assert_eq!(std::fs::read(workspace.path().join("body.txt")).unwrap(), b"old");
}

#[tokio::test]
async fn fetch_caps_large_output_and_marks_truncation_in_the_file() {
    const RESPONSE_CAP: usize = 4 * 1024 * 1024;
    const MARKER: &[u8] = b"\n...[Flint fetch response truncated at the configured limit]...\n";
    let body = vec![b'x'; RESPONSE_CAP + 8];
    let wire_response = response(
        "200 OK",
        &[
            &format!("Content-Length: {}", body.len()),
            "Connection: close",
        ],
        &body,
    );
    let (url, server) = serve_once(wire_response).await;
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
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
            format!("fetch -o body.txt {url}"),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    server.await.unwrap();
    let output = std::fs::read(workspace.path().join("body.txt")).unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert!(result.stdout.retained.is_empty());
    assert_eq!(output.len(), RESPONSE_CAP + MARKER.len());
    assert!(output[..RESPONSE_CAP].iter().all(|byte| *byte == b'x'));
    assert!(output.ends_with(MARKER));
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

#[tokio::test]
async fn c48_late_structural_failure_publishes_nothing() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let archive = std::fs::File::create(workspace.path().join("late.zip")).unwrap();
    let mut writer = zip::ZipWriter::new(archive);
    let options = zip::write::SimpleFileOptions::default();
    writer.start_file("a.txt", options).unwrap();
    writer.write_all(b"a").unwrap();
    writer.start_file("b.txt", options).unwrap();
    writer.write_all(b"b").unwrap();
    writer.start_file("../escape.txt", options).unwrap();
    writer.write_all(b"bad").unwrap();
    writer.finish().unwrap();
    std::fs::create_dir(workspace.path().join("out")).unwrap();
    std::fs::write(workspace.path().join("out/unrelated.txt"), b"keep").unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(), state_root: state.path().into(), noninteractive: true,
    }).await.unwrap();

    let result = host.runtime().execute(request(
        "unzip late.zip -d out".into(), workspace.path(), state.path(),
    )).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert!(!workspace.path().join("out/a.txt").exists());
    assert!(!workspace.path().join("out/b.txt").exists());
    assert_eq!(std::fs::read(workspace.path().join("out/unrelated.txt")).unwrap(), b"keep");
}

#[cfg(windows)]
#[tokio::test]
async fn c48_unzip_refuses_an_existing_junction_before_any_publication() {
    let workspace = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let out = workspace.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let junction = out.join("escape");
    let status = std::process::Command::new("cmd")
        .args([
            "/c",
            "mklink",
            "/J",
            &junction.to_string_lossy(),
            &outside.path().to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let archive = std::fs::File::create(workspace.path().join("junction.zip")).unwrap();
    let mut writer = zip::ZipWriter::new(archive);
    writer.start_file("first.txt", zip::write::SimpleFileOptions::default()).unwrap();
    writer.write_all(b"first").unwrap();
    writer.start_file("escape/outside.txt", zip::write::SimpleFileOptions::default()).unwrap();
    writer.write_all(b"outside").unwrap();
    writer.finish().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    }).await.unwrap();

    let result = host.runtime().execute(request(
        "unzip junction.zip -d out".into(),
        workspace.path(),
        state.path(),
    )).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    assert!(!out.join("first.txt").exists());
    assert!(!outside.path().join("outside.txt").exists());
}

#[cfg(windows)]
#[tokio::test]
async fn c48_publication_failure_reports_already_published_paths() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let out = workspace.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let blocked = out.join("z-blocked.txt");
    std::fs::write(&blocked, b"old").unwrap();
    let mut permissions = std::fs::metadata(&blocked).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&blocked, permissions).unwrap();
    let archive = std::fs::File::create(workspace.path().join("partial.zip")).unwrap();
    let mut writer = zip::ZipWriter::new(archive);
    let options = zip::write::SimpleFileOptions::default();
    writer.start_file("a-first.txt", options).unwrap();
    writer.write_all(b"first").unwrap();
    writer.start_file("z-blocked.txt", options).unwrap();
    writer.write_all(b"new").unwrap();
    writer.finish().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(), state_root: state.path().into(), noninteractive: true,
    }).await.unwrap();

    let result = host.runtime().execute(request(
        "unzip partial.zip -d out".into(), workspace.path(), state.path(),
    )).await.unwrap();

    let error = result.runtime_error.expect("read-only replacement must fail");
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert_eq!(error.cleanup_complete, Some(false));
    assert_eq!(error.partial_mutations.len(), 1);
    assert_eq!(error.partial_mutations[0].file_name().unwrap(), "a-first.txt");
    assert_eq!(std::fs::read(out.join("a-first.txt")).unwrap(), b"first");
    assert_eq!(std::fs::read(&blocked).unwrap(), b"old");
    let mut permissions = std::fs::metadata(&blocked).unwrap().permissions();
    permissions.set_readonly(false);
    std::fs::set_permissions(&blocked, permissions).unwrap();
}
