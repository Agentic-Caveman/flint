//! C28 / D-15 â€” `cat` stdin, special-input, and per-operand failure behavior.
//!
//! Code Dweller's `cat` is the only reader that accepts more than one operand,
//! so it is the only one that can show multi-operand continuation at all. Its
//! contract, measured through `flint::executor::execute` at
//! `3bacd37ebfd9780ff4389eb304ded3d899d974a4`, reproduced verbatim here:
//!
//! ```text
//!   cat                   -> stdin, status 0
//!   cat -                 -> stdin, status 0
//!   cat /dev/stdin        -> stdin, status 0
//!   cat /dev/null         -> nothing, status 0
//!   cat a.txt             -> a.txt, status 0
//!   cat a.txt missing.txt -> a.txt + "cat: missing.txt: No such fileâ€¦", status 1
//!   cat a.txt d b.txt     -> a.txt + b.txt + "cat: d: Is a directory", status 1
//!   cat -X a.txt          -> refusal, request aborts
//!   cat -- a.txt          -> a.txt, status 0
//!   cat -- -a.txt         -> operand named "-a.txt", status 1 if absent
//! ```
//!
//! Three operand spellings are INPUTS rather than paths, and the difference is
//! load-bearing: `-` and `/dev/stdin` re-emit stdin at that operand's position,
//! and `/dev/null` contributes nothing. An interpreter that only recorded
//! "were there operands" would lose both orderings.
//!
//! The authorization side is part of the same contract. Standalone models those
//! three spellings as pseudo-inputs instead of filesystem paths, so they must
//! produce NO filesystem grant â€” a grant for `/dev/null` would authorize a
//! Windows path that is never read. Only real operands are authorized, and each
//! one before it is read (C11/C12, unchanged here).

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
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const MISSING: &str = "cat: missing.txt: No such file or directory\n";

fn request(script: &str, cwd: &Path, state: &Path) -> ExecutionRequest {
    ExecutionRequest {
        script: script.into(),
        cwd: cwd.into(),
        state_root: state.into(),
        environment: BTreeMap::new(),
        limits: ExecutionLimits::default(),
        correlation: BTreeMap::new(),
    }
}

fn stdout(result: &flint_runtime::ExecutionResult) -> &[u8] {
    &result.stdout.retained
}

fn stderr(result: &flint_runtime::ExecutionResult) -> &[u8] {
    &result.stderr.retained
}

/// The shell result a `cat` invocation produced, reduced to what a caller sees.
#[derive(Debug, PartialEq, Eq)]
struct CatRun {
    outcome: ExecutionOutcome,
    status: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl From<flint_runtime::ExecutionResult> for CatRun {
    fn from(result: flint_runtime::ExecutionResult) -> Self {
        Self {
            outcome: result.outcome,
            status: result.shell_exit_code,
            stdout: result.stdout.retained,
            stderr: result.stderr.retained,
        }
    }
}

/// A workspace holding the controlled fixtures every case below shares. No case
/// depends on a machine file: each temp root is created by the test itself.
struct Fixture {
    /// Held only so the temp root outlives the tests that read its fixtures.
    _workspace: tempfile::TempDir,
    state: tempfile::TempDir,
    host: LocalHost,
    root: PathBuf,
}

impl Fixture {
    async fn new() -> Self {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let root = workspace.path().to_path_buf();
        std::fs::write(root.join("a.txt"), b"A\n").unwrap();
        std::fs::write(root.join("b.txt"), b"B\n").unwrap();
        std::fs::write(root.join("empty.txt"), b"").unwrap();
        // Embedded NUL and a non-UTF-8 byte: `cat` copies bytes and does not
        // decode text, so a reader that round-tripped through a String would
        // lose both of these.
        std::fs::write(root.join("bin.dat"), [0x00u8, 0xff, 0x00, b'\n']).unwrap();
        std::fs::create_dir(root.join("d")).unwrap();
        let host = LocalHost::open(LocalHostOptions {
            workspace_root: root.clone(),
            state_root: state.path().to_path_buf(),
            noninteractive: true,
        })
        .await
        .unwrap();
        Self {
            _workspace: workspace,
            state,
            host,
            root,
        }
    }

    async fn run(&self, script: &str) -> flint_runtime::ExecutionResult {
        self.host
            .runtime()
            .execute(request(script, &self.root, self.state.path()))
            .await
            .expect("a `cat` operand failure is a shell result, not a refusal")
    }
}

// --- Stdin and the special input spellings. ---

/// The three ways to ask for stdin all mean stdin, and none of them is a path.
#[tokio::test]
async fn c28_stdin_spellings_all_read_the_commands_own_stdin() {
    let fixture = Fixture::new().await;
    for script in [
        "printf 'S\\n' | cat",
        "printf 'S\\n' | cat -",
        "printf 'S\\n' | cat /dev/stdin",
    ] {
        let run = CatRun::from(fixture.run(script).await);
        assert_eq!(
            run,
            CatRun {
                outcome: ExecutionOutcome::Completed,
                status: Some(0),
                stdout: b"S\n".to_vec(),
                stderr: Vec::new(),
            },
            "{script}"
        );
    }
}

/// `/dev/null` is an input that is always empty â€” and it is NOT "no operand".
///
/// That distinction is why the interpreter keeps a plan rather than a flag:
/// `cat` with no operand re-emits stdin, while `cat /dev/null` with a full
/// stdin pending emits nothing.
#[tokio::test]
async fn c28_dev_null_is_empty_input_not_missing_stdin() {
    let fixture = Fixture::new().await;
    let run = CatRun::from(fixture.run("printf 'S\\n' | cat /dev/null").await);
    assert_eq!(run.outcome, ExecutionOutcome::Completed);
    assert_eq!(run.status, Some(0));
    assert!(run.stdout.is_empty(), "stdin must NOT leak into /dev/null");
    assert!(run.stderr.is_empty());
}

/// stdin appears at the operand's written position, not first and not last.
#[tokio::test]
async fn c28_stdin_appears_at_its_operand_position() {
    let fixture = Fixture::new().await;
    for (script, expected) in [
        ("printf 'S\\n' | cat - a.txt", "S\nA\n"),
        ("printf 'S\\n' | cat a.txt -", "A\nS\n"),
        ("printf 'S\\n' | cat a.txt - b.txt", "A\nS\nB\n"),
    ] {
        let run = CatRun::from(fixture.run(script).await);
        assert_eq!(String::from_utf8_lossy(&run.stdout), expected, "{script}");
        assert_eq!(run.status, Some(0), "{script}");
        assert!(run.stderr.is_empty(), "{script}");
    }
}

/// Binary payloads survive: `cat` copies bytes, embedded NUL included.
#[tokio::test]
async fn c28_binary_and_empty_files_are_copied_verbatim() {
    let fixture = Fixture::new().await;
    let binary = CatRun::from(fixture.run("cat bin.dat").await);
    assert_eq!(binary.stdout, [0x00u8, 0xff, 0x00, b'\n']);
    assert_eq!(binary.status, Some(0));

    let empty = CatRun::from(fixture.run("cat empty.txt").await);
    assert!(empty.stdout.is_empty());
    assert_eq!(empty.status, Some(0));
}

// --- Per-operand failure behavior. ---

/// A failed operand is a shell status, and the operands around it still run.
///
/// This is the case that motivated the batch: a reader that stopped at the
/// first failure would emit only `A\n` and discard the rest, and one that kept
/// going but reported success would let `cat f missing && next` proceed.
#[tokio::test]
async fn c28_failed_operand_is_a_status_and_later_operands_still_run() {
    let fixture = Fixture::new().await;
    for script in [
        "cat a.txt missing.txt",
        "cat missing.txt a.txt",
        "cat a.txt d b.txt",
    ] {
        let run = CatRun::from(fixture.run(script).await);
        assert_eq!(run.outcome, ExecutionOutcome::Completed, "{script}");
        assert_eq!(run.status, Some(1), "{script}");
        assert!(run.stderr.starts_with(b"cat: "), "{script}");
    }
    // Bytes from successful operands survive on both sides of a failure.
    assert_eq!(
        stdout(&fixture.run("cat a.txt missing.txt b.txt").await),
        b"A\nB\n"
    );
    assert_eq!(stdout(&fixture.run("cat a.txt d b.txt").await), b"A\nB\n");
    assert_eq!(
        stderr(&fixture.run("cat a.txt d b.txt").await),
        b"cat: d: Is a directory\n"
    );
}

/// Diagnostics are per-operand and appear in operand order, repeatably.
#[tokio::test]
async fn c28_multiple_failures_produce_deterministic_ordered_diagnostics() {
    let fixture = Fixture::new().await;
    let expected = b"cat: missing1.txt: No such file or directory\n\
                    cat: missing2.txt: No such file or directory\n\
                    cat: d: Is a directory\n";
    for _ in 0..3 {
        let run = CatRun::from(fixture.run("cat missing1.txt missing2.txt d").await);
        assert_eq!(run.status, Some(1));
        assert_eq!(run.stderr, expected);
        assert!(run.stdout.is_empty());
    }
}

/// The final status is nonzero if ANY operand failed, and `$?` sees it.
#[tokio::test]
async fn c28_final_status_is_nonzero_when_any_operand_failed() {
    let fixture = Fixture::new().await;
    let result = fixture
        .run("cat a.txt missing.txt; printf 'status=%s\\n' $?")
        .await;
    assert_eq!(stdout(&result), b"A\nstatus=1\n");
    assert_eq!(stderr(&result), MISSING.as_bytes());
}

/// An ordinary operand failure is never promoted into an aborting FlintError.
///
/// `cat missing.txt || echo fallback` is an ordinary recovery idiom. If a miss
/// aborted the request it would be unreachable, and this is the boundary that
/// keeps the shell's own failure machinery â€” not the interpreter â€” in charge.
#[tokio::test]
async fn c28_ordinary_operand_failures_stay_shell_results() {
    let fixture = Fixture::new().await;
    let result = fixture
        .run("cat missing.txt || printf 'recovered:%s\\n' $?")
        .await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert!(result.runtime_error.is_none());
    assert_eq!(stdout(&result), b"recovered:1\n");
    assert_eq!(stderr(&result), MISSING.as_bytes());

    let skipped = fixture
        .run("cat missing.txt && printf 'SHOULD_NOT_RUN'")
        .await;
    assert!(stdout(&skipped).is_empty());
}

/// An unsupported flag is refused rather than silently dropped.
#[tokio::test]
async fn c28_unsupported_flags_are_refused_not_discarded() {
    let fixture = Fixture::new().await;
    for script in ["cat -X a.txt", "cat --bogus a.txt", "cat -nX a.txt"] {
        let result = fixture.run(script).await;
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "{script}");
        let code = result
            .runtime_error
            .as_ref()
            .expect("an unsupported flag is a structured refusal")
            .code
            .clone();
        // Standalone's established option-refusal class; Code Dweller names the
        // same refusal UnsupportedConstruct. Both abort the request, which is
        // the shared contract â€” the class label is C09/C15 territory, not C28.
        assert_eq!(code, ErrorCode::UnsupportedOption, "{script}");
        assert!(stdout(&result).is_empty(), "{script}");
    }
}

/// `--` ends option parsing, so a `-`-named file is a file and not a flag.
#[tokio::test]
async fn c28_double_dash_ends_option_parsing() {
    let fixture = Fixture::new().await;
    let result = fixture.run("cat -- a.txt").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), b"A\n");
    assert_eq!(result.shell_exit_code, Some(0));

    // The operand is the NAME "-a.txt" â€” not an option, and not a refusal.
    let absent = fixture.run("cat -- -a.txt").await;
    assert_eq!(absent.outcome, ExecutionOutcome::Completed);
    assert_eq!(absent.shell_exit_code, Some(1));
    assert_eq!(stderr(&absent), b"cat: -a.txt: No such file or directory\n");
}

// --- The authorization invariant. ---

struct RecordingPolicy(Arc<Mutex<Vec<AuthorizationRequest>>>);
#[async_trait]
impl PolicyEngine for RecordingPolicy {
    async fn evaluate(&self, request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        self.0.lock().unwrap().push(request);
        Ok(PolicyDecision::Allow)
    }
}

struct NoCapabilities;
#[async_trait]
impl CapabilityResolver for NoCapabilities {
    async fn resolve(
        &self,
        _request: CapabilityRequest,
    ) -> Result<CapabilityResolution, HostError> {
        Err(HostError {
            code: "unavailable".into(),
            message: "this contract exercises builtins only".into(),
        })
    }
}

struct Discard;
#[async_trait]
impl EvidenceSink for Discard {
    async fn append(&self, _event: EvidenceEvent) -> Result<(), HostError> {
        Ok(())
    }
}
#[async_trait]
impl EventSink for Discard {
    async fn emit(&self, _event: RuntimeEvent) -> Result<(), HostError> {
        Ok(())
    }
}
#[async_trait]
impl WorkspaceMutationSink for Discard {
    async fn append(&self, _event: WorkspaceMutationEvent) -> Result<(), HostError> {
        Ok(())
    }
}

/// Run `script` and return the workspace root alongside every filesystem path
/// the runtime asked to authorize. The root travels with the list so a caller
/// can prove the grants stayed inside it.
async fn authorizations(script: &str) -> (tempfile::TempDir, Vec<PathBuf>) {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let root = workspace.path().to_path_buf();
    std::fs::write(root.join("a.txt"), b"A\n").unwrap();
    std::fs::write(root.join("b.txt"), b"B\n").unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let runtime = FlintRuntime::builder()
        .policy_engine(Arc::new(RecordingPolicy(recorded.clone())))
        .capability_resolver(Arc::new(NoCapabilities))
        .evidence_sink(Arc::new(Discard))
        .event_sink(Arc::new(Discard))
        .mutation_sink(Arc::new(Discard))
        .build()
        .unwrap();
    runtime
        .execute(request(script, &root, state.path()))
        .await
        .expect("builtin-only script");
    // The runtime holds a clone of `recorded` for its own lifetime, so the
    // recorded set is read back while the guard is still alive.
    let decisions = recorded.lock().unwrap();
    let paths: Vec<PathBuf> = decisions
        .iter()
        .map(|entry| match entry {
            AuthorizationRequest::FileRead { path, .. }
            | AuthorizationRequest::FileWrite { path, .. }
            | AuthorizationRequest::FileDelete { path, .. } => path.clone(),
            other => panic!("cat declared an unexpected effect: {other:?}"),
        })
        .collect();
    (workspace, paths)
}

/// A pseudo-input is not a filesystem path, so it must not be authorized as one.
#[tokio::test]
async fn c28_pseudo_inputs_receive_no_filesystem_authorization() {
    for script in ["cat", "cat -", "cat /dev/stdin", "cat /dev/null"] {
        let (_root, requested) = authorizations(script).await;
        assert!(
            requested.is_empty(),
            "{script} must not declare a filesystem effect, got {requested:?}"
        );
    }
}

/// Every real operand is authorized, in operand order, and nothing else is.
#[tokio::test]
async fn c28_authorization_targets_exactly_the_real_operands_in_order() {
    let (workspace, requested) = authorizations("cat - a.txt /dev/null b.txt missing.txt").await;
    let root = workspace.path().canonicalize().expect("workspace resolves");
    let names: Vec<String> = requested
        .iter()
        .map(|path| {
            Path::new(path)
                .file_name()
                .expect("an authorized cat operand names a file")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    // `missing.txt` is authorized too: an operand that turns out to be absent is
    // still an operand, and authorizing it up front is what keeps its read
    // inside the broker path instead of around it. A failure on one operand
    // therefore cannot push a later one outside the authorized set.
    assert_eq!(names, ["a.txt", "b.txt", "missing.txt"]);
    // Resolve the real parent while the temporary directory is alive.
    // This handles Windows 8.3 aliases and macOS /var aliases without
    // accepting any different directory or weakening the ordered operand set.
    for (path, name) in requested.iter().zip(["a.txt", "b.txt", "missing.txt"]) {
        assert!(
            path.is_absolute(),
            "authorization must name an absolute target: {path:?}"
        );
        let parent = path.parent().expect("authorized operand has a parent");
        assert_eq!(
            parent.canonicalize().expect("authorized parent resolves"),
            root,
            "{path:?} escaped the workspace root"
        );
        assert_eq!(path.file_name().unwrap(), name);
        if name != "missing.txt" {
            assert_eq!(
                path.canonicalize().unwrap(),
                root.join(name).canonicalize().unwrap()
            );
        } else {
            assert!(!path.exists(), "missing operand unexpectedly exists");
        }
    }
}

fn p204_write_inputs(root: &std::path::Path) {
    for (name, bytes) in [
        ("x", &b"X\r\n\n\tY\0\x7f\x80\xff"[..]),
        ("join", b"!\n"),
        ("lf", b"\n"),
        ("empty", b""),
        ("-n", b"weird\n"),
    ] {
        std::fs::write(root.join(name), bytes).unwrap();
    }
    std::fs::write(root.join("binary"), (0..=255u8).collect::<Vec<_>>()).unwrap();
    let mut seam = vec![b'p'; 65535];
    seam.extend_from_slice(b"\r\nq");
    std::fs::write(root.join("seam"), seam).unwrap();
}
fn p204_feed(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[tokio::test]
async fn p204_real_local_host_matches_gnu_output_and_existing_controlled_refusals() {
    use sha2::{Digest, Sha256};
    let fixture = Fixture::new().await;
    let root = &fixture.root;
    p204_write_inputs(root);
    let data: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/p204_cat_gnu.json")).unwrap();
    for row in data["cases"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        std::fs::write(root.join("feed"), p204_feed(row["feed"].as_str().unwrap())).unwrap();
        let command = format!("cat {} < feed", row["argv"].as_str().unwrap());
        let result = fixture.run(&command).await;
        if matches!(id, "unknown" | "n-value") {
            assert_eq!(
                result.runtime_error.unwrap().code,
                ErrorCode::UnsupportedOption,
                "{id}"
            );
        } else {
            assert_eq!(
                result.outcome,
                ExecutionOutcome::Completed,
                "{id}: {:?}",
                result.runtime_error
            );
            assert_eq!(
                result.shell_exit_code.map(i64::from),
                row["status"].as_i64(),
                "{id}"
            );
            assert_eq!(
                result.stdout.sha256,
                row["sha256"].as_str().unwrap(),
                "{id}"
            );
            if !result.stdout.truncated {
                assert_eq!(
                    format!("{:x}", Sha256::digest(stdout(&result))),
                    result.stdout.sha256,
                    "{id}"
                );
            }
            if id == "multi-error" {
                assert!(String::from_utf8_lossy(stderr(&result)).contains("absent"));
            } else {
                assert!(stderr(&result).is_empty(), "{id}");
            }
        }
    }
}
#[tokio::test]
async fn p204_formatting_does_not_add_grants_and_retention_counts_expanded_bytes() {
    let (root, reads) = authorizations("cat -nAv a.txt - /dev/null b.txt").await;
    assert_eq!(
        reads,
        vec![
            root.path().join("a.txt").canonicalize().unwrap(),
            root.path().join("b.txt").canonicalize().unwrap()
        ]
    );
    let fixture = Fixture::new().await;
    let mut r = request("cat -n a.txt", &fixture.root, fixture.state.path());
    r.limits.stdout_retained_bytes = 3;
    let r = fixture.host.runtime().execute(r).await.unwrap();
    assert_eq!(r.outcome, ExecutionOutcome::Completed);
    assert_eq!(r.stdout.retained, b"   ");
    assert!(r.stdout.truncated);
    assert_eq!(r.stdout.observed_bytes, 9);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn p204_standalone_actual_authorized_stop_and_no_later_command() {
    use std::time::Duration;
    let f = Fixture::new().await;
    std::fs::write(f.root.join("large"), b"line\n".repeat(2_000_000)).unwrap();
    // Reuse the same inert input so the command unquestionably outlasts the
    // authorization + 3ms handoff; cancellation is still cooperatively owned.
    let cmd = "cat -nA large large large large; printf finished > next";
    let h = f
        .host
        .runtime()
        .start(request(cmd, &f.root, f.state.path()))
        .await
        .unwrap();
    let mut events = h.subscribe();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::Evidence(e)
                    if e.kind == "authorization_decision"
                        && e.fields.get("command").and_then(|v| v.as_str()) == Some("cat") =>
                {
                    break
                }
                RuntimeEvent::Finished { outcome, .. } => {
                    panic!("finished before Stop: {outcome:?}")
                }
                _ => {}
            }
        }
    })
    .await
    .expect("no cat admission marker");
    tokio::time::sleep(Duration::from_millis(3)).await;
    let start = std::time::Instant::now();
    h.cancel();
    let r = h.wait().await.unwrap();
    eprintln!("p204 STOP {:?} in {:?}", r.outcome, start.elapsed());
    assert_eq!(r.outcome, ExecutionOutcome::Cancelled);
    assert_eq!(r.runtime_error.unwrap().code, ErrorCode::Cancelled);
    assert!(!f.root.join("next").exists());
}

#[tokio::test]
async fn p204_denied_formatted_read_never_launches_or_publishes_output() {
    struct DenyRead;
    #[async_trait]
    impl PolicyEngine for DenyRead {
        async fn evaluate(&self, r: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
            Ok(
                if matches!(r, AuthorizationRequest::FileRead{ref path,..} if path.ends_with("closed"))
                {
                    PolicyDecision::Deny {
                        code: ErrorCode::PolicyDenied,
                        reason: "inert fixture".into(),
                        steer: None,
                    }
                } else {
                    PolicyDecision::Allow
                },
            )
        }
    }
    let f = Fixture::new().await;
    std::fs::write(f.root.join("closed"), b"fixture").unwrap();
    let runtime = FlintRuntime::builder()
        .policy_engine(Arc::new(DenyRead))
        .capability_resolver(Arc::new(NoCapabilities))
        .evidence_sink(Arc::new(Discard))
        .event_sink(Arc::new(Discard))
        .mutation_sink(Arc::new(Discard))
        .build()
        .unwrap();
    let r = runtime
        .execute(request("cat -nAv a.txt closed", &f.root, f.state.path()))
        .await
        .unwrap();
    assert_eq!(r.outcome, ExecutionOutcome::Denied);
    assert!(r.stdout.retained.is_empty());
}
