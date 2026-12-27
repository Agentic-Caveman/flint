use flint_core::ErrorCode;
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::collections::BTreeMap;
use std::time::Duration;

fn request(
    script: &str,
    cwd: std::path::PathBuf,
    state_root: std::path::PathBuf,
) -> ExecutionRequest {
    ExecutionRequest {
        script: script.into(),
        cwd,
        state_root,
        environment: BTreeMap::new(),
        limits: ExecutionLimits {
            timeout: Duration::from_secs(2),
            ..ExecutionLimits::default()
        },
        correlation: BTreeMap::new(),
    }
}

#[tokio::test]
async fn local_host_executes_builtin_pipeline_and_short_circuit() {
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
            "printf '%s\\n' z a | sort",
            workspace.path().into(),
            state.path().into(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"a\nz\n");
    let result = host
        .runtime()
        .execute(request(
            "false && echo no || echo yes",
            workspace.path().into(),
            state.path().into(),
        ))
        .await
        .unwrap();
    assert_eq!(result.stdout.retained, b"yes\n");
}

#[tokio::test]
async fn comments_and_empty_scripts_preserve_execution_contract() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    for script in ["", "   ", "# comment", "  # comment\n"] {
        let result = host
            .runtime()
            .execute(request(
                script,
                workspace.path().into(),
                state.path().into(),
            ))
            .await
            .unwrap();
        assert_eq!(
            result.outcome,
            ExecutionOutcome::Completed,
            "script={script:?}"
        );
        assert_eq!(result.shell_exit_code, Some(0), "script={script:?}");
        assert!(result.stdout.retained.is_empty(), "script={script:?}");
        assert!(result.stderr.retained.is_empty(), "script={script:?}");
        assert!(result.evidence.is_empty(), "script={script:?}");
    }

    let result = host
        .runtime()
        .execute(request(
            "echo foo#bar # trailing",
            workspace.path().into(),
            state.path().into(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"foo#bar\n");
    assert!(result.stderr.retained.is_empty());

    let result = host
        .runtime()
        .execute(request(
            "false # trailing",
            workspace.path().into(),
            state.path().into(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(1));
    assert!(result.stdout.retained.is_empty());
    assert!(result.stderr.retained.is_empty());

    let result = host
        .runtime()
        .execute(request(
            "printf ok > marker.txt # trailing",
            workspace.path().into(),
            state.path().into(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(
        std::fs::read(workspace.path().join("marker.txt")).unwrap(),
        b"ok"
    );

    // The comment does not complete the `&&`, so the script is refused. The
    // refusal arrives as an authoritative terminal result (C18) rather than a
    // transport error, so assert the refusal itself: it must not run.
    let incomplete = match host
        .runtime()
        .execute(request(
            "true &&# adjacent\n",
            workspace.path().into(),
            state.path().into(),
        ))
        .await
    {
        Ok(result) => result,
        Err(error) => {
            assert_eq!(&error.code, &ErrorCode::ParseError);
            return;
        }
    };
    assert_eq!(incomplete.outcome, ExecutionOutcome::Failed);
    assert_eq!(
        incomplete.runtime_error.as_ref().map(|e| e.code.clone()),
        Some(ErrorCode::ParseError)
    );
    assert!(incomplete.stdout.retained.is_empty());
    assert!(incomplete.stderr.retained.is_empty());
}

#[tokio::test]
async fn cancellation_is_structured_and_idempotent() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let handle = host
        .runtime()
        .start(request(
            "echo pending",
            workspace.path().into(),
            state.path().into(),
        ))
        .await
        .unwrap();
    handle.cancel();
    handle.cancel();
    let result = handle.wait().await.unwrap();
    assert!(matches!(
        result.outcome,
        ExecutionOutcome::Cancelled | ExecutionOutcome::Completed
    ));
}

#[tokio::test]
async fn dropping_a_handle_does_not_cancel_the_execution() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let handle = host
        .runtime()
        .start(request(
            "echo completed > marker.txt",
            workspace.path().into(),
            state.path().into(),
        ))
        .await
        .unwrap();

    drop(handle);
    for _ in 0..100 {
        if workspace.path().join("marker.txt").exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        std::fs::read(workspace.path().join("marker.txt")).unwrap(),
        b"completed\n"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn native_stop_preserves_search_wrapper_and_terminal_races() {
    use flint_runtime::RuntimeEvent;
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: project.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    // Enough ordinary, *in-tree* operands to keep an actual recursive search
    // active after its permission receipt, without sleeping for a race window.
    let dir = project.path().join("tree");
    std::fs::create_dir(&dir).unwrap();
    for n in 0..32 {
        std::fs::write(
            dir.join(format!("file{n:03}")),
            b"ordinary example\n".repeat(4096),
        )
        .unwrap();
    }
    let dirs = vec!["tree"; 24].join(" ");
    for (script, head) in [
        (format!("grep -rn needle {dirs}"), "grep"),
        (format!("findstr -rn needle {dirs}"), "findstr"),
        (format!("env grep -rn needle {dirs}"), "grep"),
        (format!("timeout 30 grep -rn needle {dirs}"), "grep"),
        (format!("printf '{dirs}' | xargs grep -rn needle"), "grep"),
    ] {
        let mut rq = request(&script, project.path().into(), state.path().into());
        rq.limits.timeout = Duration::from_secs(20);
        let h = host.runtime().start(rq).await.unwrap();
        let mut ev = h.subscribe();
        loop {
            match ev.recv().await.unwrap() {
                RuntimeEvent::Evidence(e)
                    if e.kind == "authorization_decision"
                        && e.fields.get("command").and_then(|v| v.as_str()) == Some(head) =>
                {
                    break
                }
                RuntimeEvent::Finished { outcome, .. } => {
                    panic!("{script}: finished before Stop: {outcome:?}")
                }
                _ => {}
            }
        }
        h.cancel();
        h.cancel();
        let r = h.wait().await.unwrap();
        assert_eq!(r.outcome, ExecutionOutcome::Cancelled, "{script}: {r:?}");
        assert_eq!(
            r.runtime_error.as_ref().and_then(|e| e.cleanup_complete),
            Some(true)
        );
    }
    // Once the runtime announced a terminal outcome a late Stop cannot turn
    // either an ordinary no-match status or a genuine runtime error into Cancelled.
    for (script, expected, code) in [
        (
            "grep absent tree/file000",
            ExecutionOutcome::Completed,
            Some(1),
        ),
        (
            "grep -e needle tree/file000",
            ExecutionOutcome::Failed,
            None,
        ),
    ] {
        let h = host
            .runtime()
            .start(request(script, project.path().into(), state.path().into()))
            .await
            .unwrap();
        let mut ev = h.subscribe();
        loop {
            if let RuntimeEvent::Finished { outcome, .. } = ev.recv().await.unwrap() {
                assert_eq!(outcome, expected);
                break;
            }
        }
        h.cancel();
        let r = h.wait().await.unwrap();
        assert_eq!(r.outcome, expected);
        if let Some(code) = code {
            assert_eq!(r.shell_exit_code, Some(code));
        } else {
            assert_ne!(r.runtime_error.unwrap().code, ErrorCode::Cancelled);
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn request_deadline_and_wrapper_deadline_remain_distinct_after_native_stop_fix() {
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: project.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let mut timed = request("sleep 1", project.path().into(), state.path().into());
    timed.limits.timeout = Duration::from_millis(50);
    let result = host.runtime().execute(timed).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::TimedOut);
    assert_eq!(result.runtime_error.unwrap().code, ErrorCode::TimedOut);

    let wrapper = request(
        "timeout 0.05 sleep 1",
        project.path().into(),
        state.path().into(),
    );
    let result = host.runtime().execute(wrapper).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(124));
    assert!(result.runtime_error.is_none());
}
