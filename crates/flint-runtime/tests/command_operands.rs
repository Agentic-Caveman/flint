//! Git for Windows coreutils 8.32, sed 4.9 and GNU Awk 5.4.0, LC_ALL=C.
//! Exercise the native dispatcher and broker with real workspace files.
use async_trait::async_trait;
use flint_core::ErrorCode;
use flint_runtime::evidence::EvidenceEvent;
use flint_runtime::{
    AuthorizationRequest, CapabilityRequest, CapabilityResolution, CapabilityResolver, EventSink,
    EvidenceSink, ExecutionLimits, ExecutionOutcome, ExecutionRequest, FlintRuntime, HostError,
    LocalHost, LocalHostOptions, PolicyDecision, PolicyEngine, RuntimeEvent,
    WorkspaceMutationEvent, WorkspaceMutationSink,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn request(script: &str, cwd: &Path, state_root: &Path) -> ExecutionRequest {
    ExecutionRequest {
        script: script.into(),
        cwd: cwd.into(),
        state_root: state_root.into(),
        environment: BTreeMap::new(),
        limits: ExecutionLimits::default(),
        correlation: BTreeMap::new(),
    }
}

#[tokio::test]
async fn gnu_operand_matrix() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let mut problems = Vec::new();
    std::fs::create_dir(root.join("dir")).unwrap();
    let headers = "==> a.txt <==\nfoo 2\nfoo 3\n\n==> b.txt <==\nfoo 1\nbar 4\n";
    for (script, status, out, err) in [
        ("head a.txt b.txt", 0, headers, ""),
        ("tail a.txt b.txt", 0, headers, ""),
        ("sort a.txt b.txt", 0, "bar 4\nfoo 1\nfoo 2\nfoo 3\n", ""),
        ("uniq input.txt output.txt", 0, "", ""),
        (
            "sed 's/foo/bar/' a.txt b.txt",
            0,
            "bar 2\nbar 3\nbar 1\nbar 4\n",
            "",
        ),
        (
            "awk '{print $1}' a.txt b.txt",
            0,
            "foo\nfoo\nfoo\nbar\n",
            "",
        ),
        (
            "head -c2 a.txt empty b.txt",
            0,
            "==> a.txt <==\nfo\n==> empty <==\n\n==> b.txt <==\nfo",
            "",
        ),
        (
            "tail -c2 a.txt b.txt",
            0,
            "==> a.txt <==\n3\n\n==> b.txt <==\n4\n",
            "",
        ),
        (
            "head -n1 missing a.txt",
            1,
            "==> a.txt <==\nfoo 2\n",
            "head: cannot open 'missing' for reading: No such file or directory\n",
        ),
        (
            "tail -n1 b.txt missing",
            1,
            "==> b.txt <==\nbar 4\n",
            "tail: cannot open 'missing' for reading: No such file or directory\n",
        ),
        (
            "head -c1 - - < left",
            0,
            "==> standard input <==\nz\n==> standard input <==\n\n",
            "",
        ),
        (
            "tail -n +2 left right",
            0,
            "==> left <==\nq\n==> right <==\na",
            "",
        ),
        (
            "head -n -1 left right",
            0,
            "==> left <==\nz\n\n==> right <==\na\n",
            "",
        ),
        ("sed -n '2p' left right", 0, "q", ""),
        (
            "printf 'foo\\n' | sed 's/foo/bar/' right -",
            0,
            "a\na\nbar\n",
            "",
        ),
        (
            "printf 'x\\n' | awk '{print FILENAME,NR,FNR}' left -",
            0,
            "left 1 1\nleft 2 2\n- 3 1\n",
            "",
        ),
        ("awk 'FNR==1' left right", 0, "z\na\n", ""),
        ("awk 'BEGIN{print \"ONLY\"}' missing b.txt", 0, "ONLY\n", ""),
        (
            "awk 'END{print FILENAME,NR,FNR,$0}' left empty",
            0,
            "empty 2 0 q\n",
            "",
        ),
        ("sort left right", 0, "a\na\nq\nz\n", ""),
        ("tail -n0 missing a.txt", 0, "", ""),
        (
            "printf 'hi\\n' | head -n1 - a.txt",
            0,
            "==> standard input <==\nhi\n\n==> a.txt <==\nfoo 2\n",
            "",
        ),
        (
            "printf 'hi\\n' | tail -n1 b.txt -",
            0,
            "==> b.txt <==\nbar 4\n\n==> standard input <==\nhi\n",
            "",
        ),
        (
            "sort a.txt missing b.txt",
            2,
            "",
            "sort: cannot read: missing: No such file or directory\n",
        ),
        ("printf '2\\n10\\n' | sort -rnu - nums", 0, "10\n3\n2\n", ""),
        ("uniq input.txt dir", 1, "", "uniq: dir: Is a directory\n"),
        ("uniq dir output.txt", 1, "", "uniq: error reading 'dir'\n"),
        ("uniq dir dir", 1, "", "uniq: dir: Is a directory\n"),
        (
            "uniq dir absent/out",
            1,
            "",
            "uniq: absent/out: No such file or directory\n",
        ),
        (
            "uniq input.txt output.txt extra",
            1,
            "",
            "uniq: extra operand 'extra'\nTry 'uniq --help' for more information.\n",
        ),
        (
            "uniq input.txt absent/out",
            1,
            "",
            "uniq: absent/out: No such file or directory\n",
        ),
        (
            "uniq missing output.txt",
            1,
            "",
            "uniq: missing: No such file or directory\n",
        ),
        ("uniq input.txt input.txt", 0, "", ""),
        ("uniq input.txt alias", 0, "", ""),
        ("uniq -c input.txt -", 0, "      2 foo\n      1 bar\n", ""),
        ("printf 'foo\\nfoo\\nbar\\n' | uniq - output.txt", 0, "", ""),
        ("sed -n '2,3p' a.txt empty b.txt", 0, "foo 3\nfoo 1\n", ""),
        ("sed -n '$p' a.txt b.txt empty", 0, "bar 4\n", ""),
        (
            "sed 's/foo/bar/' missing b.txt",
            2,
            "bar 1\nbar 4\n",
            "sed: can't read missing: No such file or directory\n",
        ),
        (
            "awk 'BEGIN{print \"B\"} {print FILENAME, NR, FNR} END{print NR}' a.txt empty b.txt",
            0,
            "B\na.txt 1 1\na.txt 2 2\nb.txt 3 1\nb.txt 4 2\n4\n",
            "",
        ),
        (
            "awk '{print $1} END{print NR}' a.txt missing b.txt",
            2,
            "foo\nfoo\n",
            "awk: fatal: cannot open file `missing' for reading: No such file or directory\n",
        ),
    ] {
        for (path, data) in [
            ("a.txt", "foo 2\nfoo 3\n"),
            ("b.txt", "foo 1\nbar 4\n"),
            ("empty", ""),
            ("left", "z\nq"),
            ("right", "a\na"),
            ("nums", "3\n2"),
            ("input.txt", "foo\nfoo\nbar\n"),
            ("output.txt", "old\n"),
        ] {
            std::fs::write(root.join(path), data).unwrap();
        }
        if script == "uniq input.txt alias" {
            std::fs::hard_link(root.join("input.txt"), root.join("alias")).unwrap();
        }
        let result = host
            .runtime()
            .execute(request(script, root, state.path()))
            .await
            .unwrap();
        assert!(
            !result
                .evidence
                .iter()
                .any(|e| e.kind == "capability_resolution"),
            "{script}"
        );
        if result.outcome != ExecutionOutcome::Completed
            || result.shell_exit_code != Some(status)
            || result.stdout.retained != out.as_bytes()
            || result.stderr.retained != err.as_bytes()
        {
            problems.push(format!(
                "{script}: {:?} {:?} stdout={:?} stderr={:?} error={:?}",
                result.outcome,
                result.shell_exit_code,
                String::from_utf8_lossy(&result.stdout.retained),
                String::from_utf8_lossy(&result.stderr.retained),
                result.runtime_error
            ));
            continue;
        }
        if script == "uniq dir output.txt" {
            assert_eq!(std::fs::read(root.join("output.txt")).unwrap(), b"");
        } else if script.ends_with("output.txt") || script.ends_with(" extra") {
            let want = if status == 0 { "foo\nbar\n" } else { "old\n" };
            assert_eq!(
                std::fs::read(root.join("output.txt")).unwrap(),
                want.as_bytes(),
                "{script}"
            );
        }
        if matches!(script, "uniq input.txt input.txt" | "uniq input.txt alias") {
            if !std::fs::read(root.join("input.txt")).unwrap().is_empty() {
                problems.push(format!("{script}: aliased input remained nonempty"));
            }
        }
    }
    let edit = host
        .runtime()
        .execute(request(
            "sed -i.bak 's/foo/bar/' a.txt b.txt",
            root,
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(edit.shell_exit_code, Some(0), "{edit:?}");
    for (name, text) in [("a.txt", "foo 2\nfoo 3\n"), ("b.txt", "foo 1\nbar 4\n")] {
        assert_eq!(
            std::fs::read_to_string(root.join(format!("{name}.bak"))).unwrap(),
            text
        );
        assert_eq!(
            std::fs::read_to_string(root.join(name)).unwrap(),
            text.replace("foo", "bar")
        );
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[tokio::test]
async fn gnu_cut_operand_matrix() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    for (path, bytes) in [
        ("a", b"a:x\nplain\nb:y".as_slice()),
        ("b", b"c:z\n"),
        ("-name", b"d:q\n"),
        ("empty", b""),
        ("binary", b"\xff:a\n"),
    ] {
        std::fs::write(root.join(path), bytes).unwrap();
    }
    std::fs::create_dir(root.join("dir")).unwrap();
    for (script, status, stdout, stderr) in [
        ("cut -d: -f2 a b", 0, "x\nplain\ny\nz\n", ""),
        (
            "printf 's:t\\nu:v\\n' | cut -d: -f2 a - b -",
            0,
            "x\nplain\ny\nt\nv\nz\n",
            "",
        ),
        (
            "cut -d: -f2 a nope b dir",
            1,
            "x\nplain\ny\nz\n",
            "cut: nope: No such file or directory\ncut: dir: Is a directory\n",
        ),
        ("cut -d: -f2 -- -name b", 0, "q\nz\n", ""),
        ("cut -c2-3 a b", 0, ":x\nla\n:y\n:z\n", ""),
        ("cut -s -d: -f2 a b", 0, "x\ny\nz\n", ""),
        ("cut -d: -f5 a b", 0, "\nplain\n\n\n", ""),
        (
            "printf 'a:b\\n' | cut -d: -f2 /dev/stdin - /dev/null",
            0,
            "b\n",
            "",
        ),
        ("cut -d: -f2 empty a empty b", 0, "x\nplain\ny\nz\n", ""),
        ("cut -c3 binary b", 0, "a\nz\n", ""),
    ] {
        let result = host
            .runtime()
            .execute(request(script, root, state.path()))
            .await
            .unwrap();
        assert_eq!(
            result.outcome,
            ExecutionOutcome::Completed,
            "{script}: {result:?}"
        );
        assert_eq!(result.shell_exit_code, Some(status), "{script}");
        assert_eq!(result.stdout.retained, stdout.as_bytes(), "{script}");
        assert_eq!(result.stderr.retained, stderr.as_bytes(), "{script}");
        assert!(!result
            .evidence
            .iter()
            .any(|event| event.kind == "capability_resolution"));
    }
    assert_eq!(std::fs::read(root.join("a")).unwrap(), b"a:x\nplain\nb:y");
    assert_eq!(std::fs::read(root.join("-name")).unwrap(), b"d:q\n");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cut_has_one_output_budget_and_cancellation_scope() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let root = workspace.path();
    for name in ["a", "b"] {
        std::fs::write(root.join(name), b"1\n").unwrap();
    }
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let runtime = host.runtime();
    let mut exact = request("cut -c1 a b", root, state.path());
    exact.limits.combined_observed_bytes = 4;
    assert_eq!(
        runtime.execute(exact).await.unwrap().stdout.retained,
        b"1\n1\n"
    );
    let mut overflow = request("cut -c1 a b", root, state.path());
    overflow.limits.combined_observed_bytes = 3;
    assert_eq!(
        runtime
            .execute(overflow)
            .await
            .unwrap()
            .runtime_error
            .unwrap()
            .code,
        ErrorCode::OutputLimitExceeded
    );
    let mut stderr_overflow = request("cut -c1 a missing b", root, state.path());
    stderr_overflow.limits.combined_observed_bytes = 3;
    assert_eq!(
        runtime
            .execute(stderr_overflow)
            .await
            .unwrap()
            .runtime_error
            .unwrap()
            .code,
        ErrorCode::OutputLimitExceeded
    );
    for name in ["a", "b"] {
        std::fs::write(root.join(name), vec![b'x'; 8 * 1024 * 1024]).unwrap();
    }
    let handle = runtime
        .start(request(
            "cut -d: -f1 a b a b; printf finished > next",
            root,
            state.path(),
        ))
        .await
        .unwrap();
    let mut events = handle.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::Evidence(event)
                    if event.kind == "authorization_decision"
                        && event.fields.get("command").and_then(|value| value.as_str())
                            == Some("cut") =>
                {
                    break
                }
                RuntimeEvent::Finished { outcome, .. } => {
                    panic!("cut finished before Stop: {outcome:?}")
                }
                _ => {}
            }
        }
    })
    .await
    .expect("no cut admission marker");
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    handle.cancel();
    let result = handle.wait().await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Cancelled);
    assert_eq!(result.runtime_error.unwrap().code, ErrorCode::Cancelled);
    assert!(!root.join("next").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sort_has_one_output_budget_and_cancellation_scope() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let runtime = host.runtime();
    let mut req = request("sort a b", workspace.path(), state.path());
    for name in ["a", "b"] {
        std::fs::write(workspace.path().join(name), b"1\n").unwrap();
    }
    req.limits.combined_observed_bytes = 3;
    let result = runtime.execute(req).await.unwrap();
    assert_eq!(
        result.runtime_error.unwrap().code,
        ErrorCode::OutputLimitExceeded
    );
    std::fs::write(workspace.path().join("b"), b"xyz\n".repeat(250_000)).unwrap();
    let handle = runtime
        .start(request("sort a b", workspace.path(), state.path()))
        .await
        .unwrap();
    handle.cancel();
    assert_eq!(
        handle.wait().await.unwrap().outcome,
        ExecutionOutcome::Cancelled
    );
}
struct AllowCapabilities;

#[async_trait]
impl CapabilityResolver for AllowCapabilities {
    async fn resolve(
        &self,
        _request: CapabilityRequest,
    ) -> Result<CapabilityResolution, HostError> {
        Ok(CapabilityResolution::Unknown)
    }
}

struct DenyOperand {
    requests: Arc<Mutex<Vec<AuthorizationRequest>>>,
}

#[async_trait]
impl PolicyEngine for DenyOperand {
    async fn evaluate(&self, request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        let deny = matches!(
            &request,
            AuthorizationRequest::FileRead { path, .. } | AuthorizationRequest::FileWrite { path, .. } if path.ends_with("b.txt")
        );
        let deny = deny
            || matches!(&request, AuthorizationRequest::FileWrite { path, .. }
            if path.ends_with("protected-input"));
        self.requests.lock().unwrap().push(request);
        if deny {
            Ok(PolicyDecision::Deny {
                code: ErrorCode::PolicyDenied,
                reason: "operand denied".into(),
                steer: None,
            })
        } else {
            Ok(PolicyDecision::Allow)
        }
    }
}

struct NoopEvidence;

#[async_trait]
impl EvidenceSink for NoopEvidence {
    async fn append(&self, _event: EvidenceEvent) -> Result<(), HostError> {
        Ok(())
    }
}

struct NoopEvents;

#[async_trait]
impl EventSink for NoopEvents {
    async fn emit(&self, _event: RuntimeEvent) -> Result<(), HostError> {
        Ok(())
    }
}

struct NoopMutations;

#[async_trait]
impl WorkspaceMutationSink for NoopMutations {
    async fn append(&self, _event: WorkspaceMutationEvent) -> Result<(), HostError> {
        Ok(())
    }
}

#[tokio::test]
async fn each_operand_requires_its_own_grant() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("a.txt"), "needle-a\n").unwrap();
    std::fs::write(workspace.path().join("b.txt"), "needle-b\n").unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let runtime = FlintRuntime::builder()
        .policy_engine(Arc::new(DenyOperand {
            requests: requests.clone(),
        }))
        .capability_resolver(Arc::new(AllowCapabilities))
        .evidence_sink(Arc::new(NoopEvidence))
        .event_sink(Arc::new(NoopEvents))
        .mutation_sink(Arc::new(NoopMutations))
        .build()
        .unwrap();

    for script in [
        "head a.txt b.txt",
        "tail a.txt b.txt",
        "sort a.txt b.txt",
        "cut -c1 a.txt b.txt",
        "uniq a.txt b.txt",
        "uniq b.txt a.txt",
        "sed 's/a/b/' a.txt b.txt",
        "awk '{print $1}' a.txt b.txt",
    ] {
        requests.lock().unwrap().clear();
        let result = runtime
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Denied, "{script}");
        if script.starts_with("cut ") {
            assert!(
                result.stdout.retained.is_empty(),
                "no operand should execute after policy refusal"
            );
        }
        assert_eq!(result.runtime_error.unwrap().code, ErrorCode::PolicyDenied);
        let seen = requests.lock().unwrap();
        if script == "uniq a.txt b.txt" {
            assert!(seen.iter().any(|r| matches!(r, AuthorizationRequest::FileWrite { path, .. } if path.ends_with("b.txt"))));
        } else {
            assert!(seen.iter().any(|r| matches!(r, AuthorizationRequest::FileRead { path, .. } if path.ends_with("b.txt"))));
        }
        assert_eq!(
            std::fs::read(workspace.path().join("a.txt")).unwrap(),
            b"needle-a\n"
        );
        assert_eq!(
            std::fs::read(workspace.path().join("b.txt")).unwrap(),
            b"needle-b\n"
        );
    }
    // Cut's parsed operands after -- are literal. Selector values and pseudo
    // inputs never become paths; both actual file operands must be authorized.
    std::fs::write(workspace.path().join("-name"), b"name\n").unwrap();
    requests.lock().unwrap().clear();
    let result = runtime
        .execute(request(
            "cut -c 1 -- -name a.txt - /dev/null",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.stdout.retained, b"n\nn\n");
    let seen = requests.lock().unwrap();
    let reads: Vec<_> = seen
        .iter()
        .filter_map(|request| match request {
            AuthorizationRequest::FileRead { path, .. } => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(reads, ["-name", "a.txt"]);
    assert!(!seen
        .iter()
        .any(|request| matches!(request, AuthorizationRequest::FileWrite { .. })));
    drop(seen);

    // A BEGIN-only program never opens a file, and neither should its policy plan.
    requests.lock().unwrap().clear();
    let result = runtime
        .execute(request(
            "awk 'BEGIN{print 1}' b.txt",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.stdout.retained, b"1\n");
    assert!(!requests.lock().unwrap().iter().any(|r| matches!(r,
        AuthorizationRequest::FileRead { path, .. } if path.ends_with("b.txt"))));

    // Reading a name does not authorize writing it through another hard link.
    let protected = workspace.path().join("protected-input");
    let alias = workspace.path().join("permitted-output");
    std::fs::write(&protected, b"preserved\n").unwrap();
    std::fs::hard_link(&protected, &alias).unwrap();
    let result = runtime
        .execute(request(
            "uniq protected-input permitted-output",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    assert_eq!(result.runtime_error.unwrap().code, ErrorCode::PolicyDenied);
    assert_eq!(std::fs::read(protected).unwrap(), b"preserved\n");
    assert_eq!(std::fs::read(alias).unwrap(), b"preserved\n");
}

#[tokio::test]
async fn uniq_output_cannot_change_an_unapproved_alias_outside_the_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let protected = other.path().join("original");
    std::fs::write(&protected, b"original\n").unwrap();
    std::fs::hard_link(&protected, workspace.path().join("out")).unwrap();
    std::fs::write(workspace.path().join("in"), b"x\nx\n").unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let result = host
        .runtime()
        .execute(request("uniq in out", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(std::fs::read(protected).unwrap(), b"original\n");
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(std::fs::read(workspace.path().join("out")).unwrap(), b"x\n");
}
