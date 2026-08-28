//! End-to-end contracts for command substitution `$(...)` in the standalone
//! runtime. Every case mirrors proven embedded-Flint behavior (the
//! `shell-command-substitution` certificate matrix plus its bash semantics):
//! a substitution body is a FULL nested execution through the same policy,
//! capability, and evidence path as any outer command.

use async_trait::async_trait;
use flint_core::{ErrorCode, Steer};
use flint_runtime::evidence::EvidenceEvent;
use flint_runtime::{
    AuthorizationRequest, CapabilityRequest, CapabilityResolution, CapabilityResolver,
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, FlintRuntime, HostError, LocalHost,
    LocalHostOptions, PolicyDecision, PolicyEngine, RuntimeEvent, WorkspaceMutationEvent,
    WorkspaceMutationSink,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

async fn host() -> (LocalHost, tempfile::TempDir, tempfile::TempDir) {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    (host, workspace, state)
}

fn request(script: &str, cwd: &Path, state_root: &Path) -> ExecutionRequest {
    ExecutionRequest {
        script: script.into(),
        cwd: cwd.into(),
        state_root: state_root.into(),
        environment: BTreeMap::new(),
        limits: ExecutionLimits {
            timeout: Duration::from_secs(10),
            ..ExecutionLimits::default()
        },
        correlation: BTreeMap::new(),
    }
}

async fn run(script: &str) -> flint_runtime::ExecutionResult {
    let (host, workspace, state) = host().await;
    host.runtime()
        .execute(request(
            script,
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap()
}

fn stdout(result: &flint_runtime::ExecutionResult) -> String {
    String::from_utf8_lossy(&result.stdout.retained).into_owned()
}

// --- The embedded certificate matrix, end to end. ---

#[tokio::test]
async fn quoted_and_unquoted_substitution_capture_stdout() {
    let result = run(r#"echo "$(printf x)""#).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "x\n");
    let result = run(r"echo $(printf x)").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "x\n");
}

#[tokio::test]
async fn quoted_output_is_not_field_split() {
    let result = run(r#"echo "$(printf 'a b')""#).await;
    assert_eq!(stdout(&result), "a b\n");
    // Unquoted output IS field split: printf sees two arguments.
    let result = run(r"printf '[%s]' $(printf 'a b')").await;
    assert_eq!(stdout(&result), "[a][b]");
}

#[tokio::test]
async fn empty_output_yields_one_empty_quoted_field() {
    let result = run(r#"echo "[$(printf '')]""#).await;
    assert_eq!(stdout(&result), "[]\n");
}

#[tokio::test]
async fn trailing_newlines_are_stripped_like_bash() {
    let result = run(r#"printf 'a\nb\n\n\n' > f && echo "$(cat f)""#).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "a\nb\n");
}

#[tokio::test]
async fn substitution_joins_into_ordinary_words() {
    let result = run(r#"echo "pre$(printf mid)post""#).await;
    assert_eq!(stdout(&result), "premidpost\n");
    let result = run(r#"echo "$(printf a)$(printf b)""#).await;
    assert_eq!(stdout(&result), "ab\n");
}

#[tokio::test]
async fn pipelines_and_or_and_separator_inside_substitution() {
    let result = run(r#"echo "$(printf 'b\na\n' | sort)""#).await;
    assert_eq!(stdout(&result), "a\nb\n");
    let result = run(r#"echo "$(true && printf ok)""#).await;
    assert_eq!(stdout(&result), "ok\n");
    // A failing left side of && contributes empty output, not a failed outer.
    let result = run(r#"echo "$(false && printf no)""#).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(stdout(&result), "\n");
    let result = run(r#"echo "$(false; printf ok)""#).await;
    assert_eq!(stdout(&result), "ok\n");
}

#[tokio::test]
async fn nonzero_inner_status_does_not_fail_the_outer_command() {
    let result = run(r"echo $(false)").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(stdout(&result), "\n");
}

#[tokio::test]
async fn variable_and_arithmetic_expansion_compose_with_substitution() {
    let (host, workspace, state) = host().await;
    let mut request = request(
        r#"echo "hello $NAME from $(printf sub) and $((2+3))""#,
        workspace.path(),
        state.path(),
    );
    request
        .environment
        .insert(String::from("NAME"), String::from("flint"));
    let result = host.runtime().execute(request).await.unwrap();
    assert_eq!(stdout(&result), "hello flint from sub and 5\n");
}

#[tokio::test]
async fn nested_command_substitution_runs_inner_bodies() {
    let result = run(r#"echo "$(echo "$(printf deep)")""#).await;
    assert_eq!(stdout(&result), "deep\n");
    // Arithmetic inside a substitution: the lexer's depth tracking keeps the
    // `))` of `$((` from closing the outer `$(`.
    let result = run(r#"echo "$(echo $((1 + 1)))""#).await;
    assert_eq!(stdout(&result), "2\n");
}

#[tokio::test]
async fn unquoted_output_is_globbed() {
    let (host, workspace, state) = host().await;
    std::fs::write(workspace.path().join("b.rs"), "").unwrap();
    std::fs::write(workspace.path().join("a.rs"), "").unwrap();
    std::fs::write(workspace.path().join("c.txt"), "").unwrap();
    let result = host
        .runtime()
        .execute(request(
            r"printf '%s\n' $(printf '*.rs')",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(stdout(&result), "a.rs\nb.rs\n");
}

#[tokio::test]
async fn substitution_can_supply_the_command_name() {
    let result = run("$(printf echo) hello").await;
    assert_eq!(stdout(&result), "hello\n");
}

// --- Suppression and refusal. ---

#[tokio::test]
async fn single_quotes_and_escapes_suppress_substitution() {
    let result = run(r"echo '$(printf x)'").await;
    assert_eq!(stdout(&result), "$(printf x)\n");
    let result = run(r"echo \$(printf x)").await;
    assert_eq!(stdout(&result), "$(printf x)\n");
    let result = run(r#"echo "\$(printf x)""#).await;
    assert_eq!(stdout(&result), "$(printf x)\n");
}

#[tokio::test]
async fn unclosed_substitution_refuses_the_execution() {
    // An unclosed `$(" is a LEX error: the runtime refuses the whole request
    // with a structured parse error before anything can run.
    let (host, workspace, state) = host().await;
    let error = host
        .runtime()
        .execute(request(r"echo $(printf x", workspace.path(), state.path()))
        .await
        .expect_err("unclosed substitution refuses");
    assert_eq!(error.code, ErrorCode::ParseError);
}

#[tokio::test]
async fn redirection_targets_refuse_substitution() {
    let result = run(r"echo hi > $(printf f)").await;
    let error = result.runtime_error.expect("structured refusal");
    assert_eq!(error.code, ErrorCode::UnsupportedConstruct);
    assert_eq!(error.message, "command substitution in redirection targets");
}

#[tokio::test]
async fn unsupported_inner_construct_refuses_the_outer_command() {
    // The inner body is parsed with the same grammar: control flow stays
    // outside the language, even wrapped in a substitution.
    let result = run("echo $(if true; then echo x; fi)").await;
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    let error = result.runtime_error.as_ref().expect("structured refusal");
    assert_eq!(error.code, ErrorCode::UnsupportedConstruct);
}

// --- The substitution goes through the broker. ---

#[tokio::test]
async fn inner_commands_leave_evidence_in_the_outer_run() {
    let (host, workspace, state) = host().await;
    let result = host
        .runtime()
        .execute(request(
            r#"echo "$(printf x)""#,
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    let commands: Vec<&str> = result
        .evidence
        .iter()
        .filter(|event| event.kind == "command_finished")
        .filter_map(|event| event.fields.get("command").and_then(|v| v.as_str()))
        .collect();
    // Both the inner body AND the outer command appear, in execution order,
    // under one execution id with a monotonic sequence.
    assert_eq!(commands, vec!["printf", "echo"]);
    let sequences: Vec<u64> = result.evidence.iter().map(|event| event.sequence).collect();
    let mut sorted = sequences.clone();
    sorted.sort_unstable();
    assert_eq!(sequences, sorted, "evidence sequence stays monotonic");
    assert!(result.evidence.iter().all(|event| event.execution_id
        == result.execution_id));
}

#[tokio::test]
async fn policy_denial_inside_a_substitution_denies_the_whole_command() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let secret = workspace.path().join("secret.txt");
    std::fs::write(&secret, "sensitive").unwrap();

    struct DenySecretRead;
    #[async_trait]
    impl PolicyEngine for DenySecretRead {
        async fn evaluate(
            &self,
            request: AuthorizationRequest,
        ) -> Result<PolicyDecision, HostError> {
            if matches!(&request, AuthorizationRequest::FileRead { path, .. }
                if path.file_name().map(|name| name == "secret.txt").unwrap_or(false))
            {
                return Ok(PolicyDecision::Deny {
                    code: ErrorCode::PolicyDenied,
                    reason: "secret file".into(),
                    steer: Some(Steer::new("avoid_secret")),
                });
            }
            Ok(PolicyDecision::Allow)
        }
    }

    struct NeverAsked;
    #[async_trait]
    impl CapabilityResolver for NeverAsked {
        async fn resolve(&self, _request: CapabilityRequest) -> Result<CapabilityResolution, HostError> {
            Ok(CapabilityResolution::Unknown)
        }
    }
    struct NoopEvidence;
    #[async_trait]
    impl flint_runtime::EvidenceSink for NoopEvidence {
        async fn append(&self, _event: EvidenceEvent) -> Result<(), HostError> {
            Ok(())
        }
    }
    struct NoopEvents;
    #[async_trait]
    impl flint_runtime::EventSink for NoopEvents {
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

    let runtime = FlintRuntime::builder()
        .policy_engine(Arc::new(DenySecretRead))
        .capability_resolver(Arc::new(NeverAsked))
        .evidence_sink(Arc::new(NoopEvidence))
        .event_sink(Arc::new(NoopEvents))
        .mutation_sink(Arc::new(NoopMutations))
        .build()
        .unwrap();
    let request = request(
        r#"echo "$(cat secret.txt)""#,
        workspace.path(),
        state.path(),
    );
    let result = runtime.execute(request).await.unwrap();

    // The inner read was denied through the normal policy path, so the whole
    // command is DENIED and the outer echo never runs: no bypass, no partial
    // execution, no substituted output.
    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    assert_eq!(stdout(&result), "");
    let error = result.runtime_error.as_ref().expect("denial carries the reason");
    assert_eq!(error.code, ErrorCode::PolicyDenied);
}

#[tokio::test]
async fn inner_capability_command_executes_through_the_same_resolver() {
    // `wc` on a real file inside a substitution: the inner builtin's read is
    // authorized against the workspace, and its counted output is spliced.
    let (host, workspace, state) = host().await;
    std::fs::write(workspace.path().join("f.txt"), "one\ntwo\n").unwrap();
    let result = host
        .runtime()
        .execute(request(
            r#"echo "lines=$(wc -l f.txt)""#,
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    let out = stdout(&result);
    assert!(out.starts_with("lines=2"), "got: {out}");
}

#[tokio::test]
async fn inner_cwd_change_does_not_leak_into_the_outer_run() {
    let (host, workspace, state) = host().await;
    let result = host
        .runtime()
        .execute(request(
            "mkdir -p sub && echo \"$(cd sub && true)\" && touch marker && test -f marker && echo present",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    // `touch marker` landed in the OUTER cwd — the inner `cd sub` did not
    // leak out of the substitution.
    assert_eq!(stdout(&result), "\npresent\n");
    assert!(workspace.path().join("marker").exists());
    assert!(!workspace.path().join("sub").join("marker").exists());
}

#[tokio::test]
async fn inner_stderr_is_forwarded_not_captured() {
    let result = run(r#"echo "$(printf boom >&2)""#).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "\n");
    assert_eq!(String::from_utf8_lossy(&result.stderr.retained), "boom");
}
