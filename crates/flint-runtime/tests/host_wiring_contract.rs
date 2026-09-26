use async_trait::async_trait;
use flint_core::{ErrorCode, Steer};
use flint_runtime::evidence::EvidenceEvent;
use flint_runtime::{
    AuthorizationRequest, CapabilityGrant, CapabilityRequest, CapabilityResolution,
    CapabilityResolver, EventSink, EvidenceSink, ExecutionLimits, ExecutionOutcome,
    ExecutionRequest, FlintRuntime, HostError, LocalHost, LocalHostOptions, PolicyDecision,
    PolicyEngine, RuntimeEvent, WorkspaceMutationEvent, WorkspaceMutationSink,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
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

struct RecordingResolver {
    requests: Arc<Mutex<Vec<CapabilityRequest>>>,
    resolution: CapabilityResolution,
}

#[async_trait]
impl CapabilityResolver for RecordingResolver {
    async fn resolve(&self, request: CapabilityRequest) -> Result<CapabilityResolution, HostError> {
        self.requests.lock().unwrap().push(request);
        Ok(self.resolution.clone())
    }
}

struct RecordingPolicy {
    requests: Arc<Mutex<Vec<AuthorizationRequest>>>,
    decision: PolicyDecision,
}

#[async_trait]
impl PolicyEngine for RecordingPolicy {
    async fn evaluate(&self, request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        self.requests.lock().unwrap().push(request);
        Ok(self.decision.clone())
    }
}

struct RecordingEvidence(Arc<Mutex<Vec<EvidenceEvent>>>);

#[async_trait]
impl EvidenceSink for RecordingEvidence {
    async fn append(&self, event: EvidenceEvent) -> Result<(), HostError> {
        self.0.lock().unwrap().push(event);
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

struct RecordingEvents(Arc<Mutex<Vec<RuntimeEvent>>>);

#[async_trait]
impl EventSink for RecordingEvents {
    async fn emit(&self, event: RuntimeEvent) -> Result<(), HostError> {
        self.0.lock().unwrap().push(event);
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

fn runtime(
    policy: RecordingPolicy,
    resolver: RecordingResolver,
    evidence: Arc<Mutex<Vec<EvidenceEvent>>>,
) -> FlintRuntime {
    FlintRuntime::builder()
        .policy_engine(Arc::new(policy))
        .capability_resolver(Arc::new(resolver))
        .evidence_sink(Arc::new(RecordingEvidence(evidence)))
        .event_sink(Arc::new(NoopEvents))
        .mutation_sink(Arc::new(NoopMutations))
        .build()
        .unwrap()
}

#[tokio::test]
async fn unknown_command_consults_the_capability_resolver() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let evidence = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: requests.clone(),
            resolution: CapabilityResolution::Unknown,
        },
        evidence.clone(),
    );

    let result = runtime
        .execute(request("missing-tool", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    let error = result.runtime_error.unwrap();
    assert_eq!(error.code, ErrorCode::CapabilityUnknown);
    assert_eq!(error.steer.unwrap().kind, "unknown_command");
    assert_eq!(requests.lock().unwrap()[0].command, "missing-tool");
    assert_eq!(result.evidence, *evidence.lock().unwrap());
    assert_eq!(result.evidence[0].kind, "capability_resolution");

    let xargs_result = runtime
        .execute(request(
            "printf x | xargs missing-tool",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(xargs_result.outcome, ExecutionOutcome::Denied);
    let error = xargs_result.runtime_error.unwrap();
    assert_eq!(error.code, ErrorCode::CapabilityUnknown);
    assert_eq!(error.steer.unwrap().kind, "unknown_command");
    assert_eq!(requests.lock().unwrap()[1].command, "missing-tool");
}

#[tokio::test]
async fn known_unavailable_host_capabilities_still_request_a_grant() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: Arc::new(Mutex::new(Vec::new())),
            resolution: CapabilityResolution::KnownUnavailable(CapabilityRequest {
                execution_id: String::new(),
                command: "known-tool".into(),
            }),
        },
        Arc::new(Mutex::new(Vec::new())),
    );

    let result = runtime
        .execute(request("known-tool", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    let error = result.runtime_error.unwrap();
    assert_eq!(error.code, ErrorCode::CapabilityRequired);
    assert_eq!(error.steer.unwrap().kind, "request_capability");
}

#[tokio::test]
async fn unsupported_shell_commands_never_reach_capability_resolution() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: requests.clone(),
            resolution: CapabilityResolution::Unknown,
        },
        Arc::new(Mutex::new(Vec::new())),
    );

    for (script, steer_kind, suggested_command) in [
        ("command -v cargo", "rewrite_command", None),
        ("echo ok && read value", "rewrite_command", None),
        ("exit 0", "rewrite_command", None),
        ("eval 'echo ok'", "rewrite_command", None),
        ("set -e", "rewrite_command", None),
        ("source file", "rewrite_command", None),
        ("[[ -f file ]]", "rewrite_command", None),
        ("name=source; $name file", "rewrite_command", None),
        ("echo $(source file)", "rewrite_command", None),
        ("printf x | xargs source file", "rewrite_command", None),
        ("printf x | xargs Get-ChildItem", "use_builtin", Some("ls")),
        ("Get-ChildItem src", "use_builtin", Some("ls")),
        ("get-childitem src", "use_builtin", Some("ls")),
        ("FOREACH-OBJECT", "rewrite_command", None),
        ("GET-CONTENT file", "use_builtin", Some("cat")),
        ("gEt-DaTe", "rewrite_command", None),
        ("GET-LOCATION", "use_builtin", Some("pwd")),
        ("OUT-STRING", "rewrite_command", None),
        ("SELECT-OBJECT", "rewrite_command", None),
        ("select-string needle", "use_builtin", Some("grep")),
        ("START-PROCESS tool", "rewrite_command", None),
        ("echo ok && GET-LOCATION", "use_builtin", Some("pwd")),
        ("printf x | xargs Select-String needle", "use_builtin", Some("grep")),
        ("printf x | xargs ForEach-Object", "rewrite_command", None),
    ] {
        let result = runtime
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "{script}");
        let error = result.runtime_error.unwrap();
        assert_eq!(error.code, ErrorCode::UnsupportedConstruct, "{script}");
        let steer = error.steer.unwrap();
        assert_eq!(steer.kind, steer_kind, "{script}");
        assert_eq!(steer.command.as_deref(), suggested_command, "{script}");
        if suggested_command.is_none() {
            assert_eq!(
                steer.details.get("supportedAlternative").map(String::as_str),
                Some("rewrite using Flint's supported shell subset"),
                "{script}"
            );
        }
        assert!(requests.lock().unwrap().is_empty(), "{script}");
    }
}

#[tokio::test]
async fn unconfigured_local_commands_are_unknown_even_when_capitalized() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    for script in [
        "NewTool",
        "frobnicate-3000",
        "powershell.exe -NoProfile -Command \"Get-ChildItem\"",
        // The PowerShell host is an external candidate whatever its casing or
        // executable suffix; only the cmdlet HEADS are compatibility forms.
        "powershell -NoProfile -Command \"Get-ChildItem\"",
        "POWERSHELL.EXE -NoProfile -Command \"Get-ChildItem\"",
    ] {
        let result = host
            .runtime()
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Denied, "{script}");
        let error = result.runtime_error.unwrap();
        assert_eq!(error.code, ErrorCode::CapabilityUnknown, "{script}");
        assert_eq!(error.steer.unwrap().kind, "unknown_command", "{script}");
    }
}

#[tokio::test]
async fn external_process_denial_preserves_cwd_and_steer() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let policy_requests = Arc::new(Mutex::new(Vec::new()));
    let evidence = Arc::new(Mutex::new(Vec::new()));
    let steer = Steer::new("use_builtin").command("grep");
    let runtime = runtime(
        RecordingPolicy {
            requests: policy_requests.clone(),
            decision: PolicyDecision::Deny {
                code: ErrorCode::PolicyDenied,
                reason: "opaque process denied".into(),
                steer: Some(steer.clone()),
            },
        },
        RecordingResolver {
            requests: Arc::new(Mutex::new(Vec::new())),
            resolution: CapabilityResolution::Granted(CapabilityGrant {
                command: "tool".into(),
                executable: workspace.path().join("tool"),
                sha256: "0".repeat(64),
                environment: BTreeMap::new(),
            }),
        },
        evidence,
    );

    let result = runtime
        .execute(request("tool", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    let error = result.runtime_error.unwrap();
    assert_eq!(error.code, ErrorCode::PolicyDenied);
    assert_eq!(error.steer, Some(steer));
    assert!(matches!(
        &policy_requests.lock().unwrap()[0],
        AuthorizationRequest::ExternalProcess { cwd, .. } if cwd == workspace.path()
    ));
}

#[tokio::test]
async fn local_host_persists_execution_evidence() {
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
        .execute(request("echo ready", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.evidence.len(), 1);
    assert_eq!(result.evidence[0].kind, "command_finished");
    let persisted = std::fs::read_to_string(state.path().join("evidence/events.jsonl")).unwrap();
    let event: EvidenceEvent = serde_json::from_str(persisted.trim()).unwrap();
    assert_eq!(event, result.evidence[0]);
}

#[tokio::test]
async fn host_event_sink_observes_the_complete_execution_lifecycle() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let runtime = FlintRuntime::builder()
        .policy_engine(Arc::new(RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        }))
        .capability_resolver(Arc::new(RecordingResolver {
            requests: Arc::new(Mutex::new(Vec::new())),
            resolution: CapabilityResolution::Unknown,
        }))
        .evidence_sink(Arc::new(RecordingEvidence(Arc::new(
            Mutex::new(Vec::new()),
        ))))
        .event_sink(Arc::new(RecordingEvents(events.clone())))
        .mutation_sink(Arc::new(NoopMutations))
        .build()
        .unwrap();

    runtime
        .execute(request("echo ready", workspace.path(), state.path()))
        .await
        .unwrap();

    let events = events.lock().unwrap();
    assert!(matches!(events[0], RuntimeEvent::Started { .. }));
    assert!(matches!(events[1], RuntimeEvent::Evidence(_)));
    assert!(matches!(events[2], RuntimeEvent::Stdout { .. }));
    assert!(matches!(events[3], RuntimeEvent::Stderr { .. }));
    assert!(matches!(events[4], RuntimeEvent::Finished { .. }));
}

#[tokio::test]
async fn identical_requests_receive_distinct_execution_ids() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let first = host
        .runtime()
        .execute(request("true", workspace.path(), state.path()))
        .await
        .unwrap();
    let second = host
        .runtime()
        .execute(request("true", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_ne!(first.execution_id, second.execution_id);
    for id in [first.execution_id, second.execution_id] {
        assert_eq!(id.len(), 38);
        assert!(id.starts_with("flint-"));
        assert!(id[6..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    }
}

#[tokio::test]
async fn local_capability_registry_runs_a_pinned_external_process() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe().unwrap();
    let registry = serde_json::json!({
        "schemaVersion": 1,
        "commands": {
            "NewTool": {
                "executable": executable,
                "sha256": file_sha256(&executable),
                "environment": { "FLINT_EXTERNAL_PROBE": "1" }
            }
        }
    });
    std::fs::write(
        state.path().join("capabilities-v1.json"),
        serde_json::to_vec(&registry).unwrap(),
    )
    .unwrap();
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
            "NewTool external_process_probe_child --exact --nocapture",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert!(String::from_utf8_lossy(&result.stdout.retained).contains("FLINT_EXTERNAL_PROCESS_OK"));
}

#[tokio::test]
async fn granted_external_process_runs_with_ordered_evidence() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe().unwrap();
    let evidence = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: Arc::new(Mutex::new(Vec::new())),
            resolution: CapabilityResolution::Granted(CapabilityGrant {
                command: "tool".into(),
                executable: executable.clone(),
                sha256: file_sha256(&executable),
                environment: BTreeMap::from([("FLINT_EXTERNAL_PROBE".into(), "1".into())]),
            }),
        },
        evidence,
    );

    let result = runtime
        .execute(request(
            "tool external_process_probe_child --exact --nocapture",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert!(String::from_utf8_lossy(&result.stdout.retained).contains("FLINT_EXTERNAL_PROCESS_OK"));
    assert_eq!(
        result
            .evidence
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(
        result
            .evidence
            .iter()
            .map(|event| event.kind.as_str())
            .collect::<Vec<_>>(),
        [
            "capability_resolution",
            "authorization_decision",
            "command_finished"
        ]
    );
}

#[tokio::test]
async fn capability_digest_drift_fails_before_spawn() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe().unwrap();
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: Arc::new(Mutex::new(Vec::new())),
            resolution: CapabilityResolution::Granted(CapabilityGrant {
                command: "tool".into(),
                executable,
                sha256: "0".repeat(64),
                environment: BTreeMap::from([("FLINT_EXTERNAL_PROBE".into(), "1".into())]),
            }),
        },
        Arc::new(Mutex::new(Vec::new())),
    );

    let result = runtime
        .execute(request(
            "tool external_process_probe_child --exact --nocapture",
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
}

#[tokio::test]
async fn external_output_limit_terminates_the_producer() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe().unwrap();
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: Arc::new(Mutex::new(Vec::new())),
            resolution: CapabilityResolution::Granted(CapabilityGrant {
                command: "tool".into(),
                executable: executable.clone(),
                sha256: file_sha256(&executable),
                environment: BTreeMap::from([("FLINT_OUTPUT_PROBE".into(), "1".into())]),
            }),
        },
        Arc::new(Mutex::new(Vec::new())),
    );
    let mut execution = request(
        "tool external_process_output_flood_child --exact --nocapture",
        workspace.path(),
        state.path(),
    );
    execution.limits.combined_observed_bytes = 1024;

    let result = runtime.execute(execution).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert!(result.stdout.observed_bytes > 1024);
    assert_eq!(
        result.runtime_error.unwrap().code,
        ErrorCode::OutputLimitExceeded
    );
}

#[tokio::test]
async fn cancellation_terminates_the_external_process_tree() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe().unwrap();
    let ready = workspace.path().join("descendant-ready");
    let escaped = workspace.path().join("descendant-escaped");
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: Arc::new(Mutex::new(Vec::new())),
            resolution: CapabilityResolution::Granted(CapabilityGrant {
                command: "tool".into(),
                executable: executable.clone(),
                sha256: file_sha256(&executable),
                environment: BTreeMap::from([(
                    "FLINT_TREE_PROBE".into(),
                    workspace.path().to_string_lossy().into_owned(),
                )]),
            }),
        },
        Arc::new(Mutex::new(Vec::new())),
    );
    let handle = runtime
        .start(request(
            "tool external_process_tree_parent --exact --nocapture",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();

    for _ in 0..100 {
        if ready.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        ready.exists(),
        "process-tree probe did not start its descendant"
    );
    handle.cancel();
    let result = handle.wait().await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Cancelled);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert!(
        !escaped.exists(),
        "descendant survived cancellation and escaped the Flint-owned process tree"
    );
}

#[tokio::test]
async fn timeout_terminates_the_external_process_tree() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe().unwrap();
    let escaped = workspace.path().join("descendant-escaped");
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: Arc::new(Mutex::new(Vec::new())),
            resolution: CapabilityResolution::Granted(CapabilityGrant {
                command: "tool".into(),
                executable: executable.clone(),
                sha256: file_sha256(&executable),
                environment: BTreeMap::from([(
                    "FLINT_TREE_PROBE".into(),
                    workspace.path().to_string_lossy().into_owned(),
                )]),
            }),
        },
        Arc::new(Mutex::new(Vec::new())),
    );
    let mut execution = request(
        "tool external_process_tree_parent --exact --nocapture",
        workspace.path(),
        state.path(),
    );
    execution.limits.timeout = std::time::Duration::from_millis(500);

    let result = runtime.execute(execution).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::TimedOut);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    assert!(
        !escaped.exists(),
        "descendant survived timeout and escaped the Flint-owned process tree"
    );
}

#[test]
fn external_process_probe_child() {
    if std::env::var_os("FLINT_EXTERNAL_PROBE").is_some() {
        println!("FLINT_EXTERNAL_PROCESS_OK");
    }
}

#[test]
fn external_process_output_flood_child() {
    if std::env::var_os("FLINT_OUTPUT_PROBE").is_some() {
        use std::io::Write;
        let _ = std::io::stdout().write_all(&vec![b'x'; 1024 * 1024]);
    }
}

#[test]
#[allow(
    clippy::zombie_processes,
    reason = "the test parent must leave its descendant alive so the supervisor can terminate the tree"
)]
fn external_process_tree_parent() {
    let Some(root) = std::env::var_os("FLINT_TREE_PROBE") else {
        return;
    };
    let child = std::env::current_exe().unwrap();
    let _descendant = std::process::Command::new(child)
        .args(["external_process_tree_descendant", "--exact", "--nocapture"])
        .spawn()
        .unwrap();
    std::fs::write(Path::new(&root).join("descendant-ready"), b"ready").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(60));
}

#[test]
fn external_process_tree_descendant() {
    let Some(root) = std::env::var_os("FLINT_TREE_PROBE") else {
        return;
    };
    std::thread::sleep(std::time::Duration::from_millis(1200));
    std::fs::write(Path::new(&root).join("descendant-escaped"), b"escaped").unwrap();
}

fn file_sha256(path: &Path) -> String {
    let mut file = std::fs::File::open(path).unwrap();
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).unwrap();
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    format!("{:x}", hasher.finalize())
}

#[tokio::test]
async fn unsupported_dos_commands_never_reach_capability_resolution() {
    // cmd.exe internal commands that Code Dweller owns as compatibility
    // aliases are recognized DOS compatibility forms, not arbitrary external
    // capability candidates. C56 owns executing the aliases; until then the
    // boundary is a refusal with the Flint builtin to use instead, and no
    // resolver request may be issued for them. `findstr` is deliberately not
    // in this set: it is a real Windows executable.
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: requests.clone(),
            resolution: CapabilityResolution::Unknown,
        },
        Arc::new(Mutex::new(Vec::new())),
    );

    for (script, suggested_command) in [
        ("del file.txt", "rm"),
        ("DEL file.txt", "rm"),
        ("erase file.txt", "rm"),
        ("copy a.txt b.txt", "cp"),
        ("Copy a.txt b.txt", "cp"),
        ("move a.txt b.txt", "mv"),
        ("ren a.txt b.txt", "mv"),
        ("rename a.txt b.txt", "mv"),
        ("md sub", "mkdir"),
        ("MD sub", "mkdir"),
        ("dir", "ls"),
        ("DiR", "ls"),
        // Classification applies at dispatch, not only to the first literal
        // word of the script.
        ("echo ok && del file.txt", "rm"),
        ("del file.txt | cat", "rm"),
        ("echo $(dir)", "ls"),
        ("verb=move; $verb a.txt b.txt", "mv"),
        ("printf x | xargs erase file.txt", "rm"),
    ] {
        let result = runtime
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "{script}");
        let error = result.runtime_error.unwrap();
        assert_eq!(error.code, ErrorCode::UnsupportedConstruct, "{script}");
        let steer = error.steer.unwrap();
        assert_eq!(steer.kind, "use_builtin", "{script}");
        assert_eq!(steer.command.as_deref(), Some(suggested_command), "{script}");
        assert!(requests.lock().unwrap().is_empty(), "{script}");
    }
}

#[tokio::test]
async fn findstr_remains_an_external_capability_candidate() {
    // Unlike the cmd-internal verbs, `findstr.exe` ships with Windows, so an
    // unconfigured `findstr` is an ordinary unknown command — the resolver is
    // consulted and the honest unknown outcome is returned — and an explicit
    // grant must stay possible (proven by the granted-matrix test below).
    // Ambient PATH containing `findstr.exe` must not change this.
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime(
        RecordingPolicy {
            requests: Arc::new(Mutex::new(Vec::new())),
            decision: PolicyDecision::Allow,
        },
        RecordingResolver {
            requests: requests.clone(),
            resolution: CapabilityResolution::Unknown,
        },
        Arc::new(Mutex::new(Vec::new())),
    );

    for script in ["findstr pattern notes.txt", "FINDSTR /I pattern notes.txt"] {
        let result = runtime
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Denied, "{script}");
        let error = result.runtime_error.unwrap();
        assert_eq!(error.code, ErrorCode::CapabilityUnknown, "{script}");
        assert_eq!(error.steer.unwrap().kind, "unknown_command", "{script}");
    }
    assert_eq!(requests.lock().unwrap()[0].command, "findstr");
    assert_eq!(requests.lock().unwrap()[1].command, "FINDSTR");
}

#[tokio::test]
async fn granted_genuine_externals_run_whatever_their_spelling() {
    // Legitimate external programs stay eligible for explicit capability
    // resolution regardless of casing or executable suffix: `powershell.exe`
    // is a real host (never a refused cmdlet), `sed` is an ordinary utility
    // absent from the builtin registry, `findstr` is a real Windows
    // executable, and `Tool.exe` proves an uppercase, suffixed registry name
    // is not malformed metadata.
    let executable = std::env::current_exe().unwrap();
    for command in ["powershell.exe", "sed", "findstr", "Tool.exe"] {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let registry = serde_json::json!({
            "schemaVersion": 1,
            "commands": {
                command: {
                    "executable": executable,
                    "sha256": file_sha256(&executable),
                    "environment": { "FLINT_EXTERNAL_PROBE": "1" }
                }
            }
        });
        std::fs::write(
            state.path().join("capabilities-v1.json"),
            serde_json::to_vec(&registry).unwrap(),
        )
        .unwrap();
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
                &format!("{command} external_process_probe_child --exact --nocapture"),
                workspace.path(),
                state.path(),
            ))
            .await
            .unwrap();

        assert_eq!(result.outcome, ExecutionOutcome::Completed, "{command}");
        assert!(
            String::from_utf8_lossy(&result.stdout.retained).contains("FLINT_EXTERNAL_PROCESS_OK"),
            "{command}"
        );
    }
}

#[tokio::test]
async fn malformed_capability_records_still_fail_validation() {
    // Structural registry validation must survive the classification work:
    // a non-lowercase digest is a genuinely malformed record and still
    // refuses to load. Name spelling is not validation — the granted-matrix
    // test proves uppercase and .exe-suffixed names load and run.
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let executable = std::env::current_exe().unwrap();
    let registry = serde_json::json!({
        "schemaVersion": 1,
        "commands": {
            "tool": {
                "executable": executable,
                "sha256": file_sha256(&executable).to_ascii_uppercase(),
            }
        }
    });
    std::fs::write(
        state.path().join("capabilities-v1.json"),
        serde_json::to_vec(&registry).unwrap(),
    )
    .unwrap();

    let error = match LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    {
        Ok(_) => panic!("a registry with an uppercase digest must fail validation"),
        Err(error) => error,
    };
    assert_eq!(error.code, flint_core::ErrorCode::InternalError);
    assert!(error.message.contains("lowercase SHA-256"), "{}", error.message);
}
