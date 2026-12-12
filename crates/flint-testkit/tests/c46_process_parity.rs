//! C46 ps/kill parity against Code Dweller's executed receipt.
//!
//! Pinned reference: `the_cave/convergence_reference/c45_c46_c47/`
//! `CD_C45_C46_C47_EXECUTION_RECEIPT.md` (10,662 B,
//! sha256 079c10bbd9c2c9a072140d0c62f255b63171f220455df825f49de553c7242748).
//! CD's children group spawned real processes and checked liveness before and
//! after the kill; this replay does the same — no mocks.
//!
//! All steps run in ONE ordered test so the process-global registry state is
//! deterministic: the `ps` rows observe the empty registry before any child
//! is registered.
use flint_runtime::{
    process::registry, ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost,
    LocalHostOptions,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

async fn run_script(script: &str) -> flint_runtime::ExecutionResult {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    host.runtime()
        .execute(ExecutionRequest {
            script: script.to_string(),
            cwd: root.path().into(),
            state_root: state.path().into(),
            environment: BTreeMap::new(),
            limits: ExecutionLimits::default(),
            correlation: BTreeMap::new(),
        })
        .await
        .unwrap()
}

fn completed(result: &flint_runtime::ExecutionResult) -> (i32, String, String) {
    assert_eq!(
        result.outcome,
        ExecutionOutcome::Completed,
        "expected a completed shell result; got error {:?}",
        result.runtime_error
    );
    (
        result.shell_exit_code.unwrap_or(-1),
        String::from_utf8_lossy(&result.stdout.retained).into_owned(),
        String::from_utf8_lossy(&result.stderr.retained).into_owned(),
    )
}

#[tokio::test]
async fn c46_ps_and_kill_match_the_executed_reference() {
    // t01-c46-ps-empty-registry: header only while nothing Flint started is
    // running.
    let (status, stdout, stderr) = completed(&run_script("ps").await);
    assert_eq!(status, 0);
    assert_eq!(stdout, "  PID ELAPSED CMD\n");
    assert_eq!(stderr, "");

    let unsupported = run_script("ps zzz").await;
    assert_eq!(unsupported.outcome, ExecutionOutcome::Failed);
    let error = unsupported.runtime_error.expect("ps refused unrelated operands");
    assert_eq!(error.code, flint_core::ErrorCode::UnsupportedConstruct);

    // kill with no operand: status 1 + the reference diagnostic.
    let (status, stdout, stderr) = completed(&run_script("kill").await);
    assert_eq!(status, 1);
    assert_eq!(stdout, "");
    assert_eq!(stderr, "kill: missing pid operand\n");

    // kill with a non-numeric operand: status 1 + the invalid-pid form.
    let (status, stdout, stderr) = completed(&run_script("kill not-a-pid").await);
    assert_eq!(status, 1);
    assert_eq!(stdout, "");
    assert_eq!(stderr, "kill: invalid pid: not-a-pid\n");

    // Foreign pid: the fixture child is spawned by THIS probe (not by
    // Flint), never registered, and must survive the refused kill — the
    // executed reference verified the foreign process ALIVE afterwards.
    let fixture = env!("CARGO_BIN_EXE_flint-fixture-child");
    let mut foreign = std::process::Command::new(fixture)
        .args(["sleep-ms", "60000"])
        .spawn()
        .expect("spawn foreign sleeper");
    let foreign_pid = foreign.id();
    assert!(!registry::is_registered(foreign_pid), "precondition");
    let script = format!("kill {foreign_pid}");
    let (status, stdout, stderr) = completed(&run_script(&script).await);
    assert_eq!(status, 1);
    assert_eq!(stdout, "");
    assert_eq!(
        stderr,
        format!(
            "kill: pid {foreign_pid} is not a running Flint child; kill is scoped to processes Flint started\n"
        )
    );
    assert!(
        foreign.try_wait().unwrap().is_none(),
        "the foreign process must SURVIVE a refused kill"
    );
    let _ = foreign.kill();
    let _ = foreign.wait();

    // Registered Flint child: the probe spawns the sleeper and records it in
    // Flint's own registry exactly as the spawn choke point does; the kill
    // then terminates it (status 0) and the executed reference verified the
    // child EXITED afterwards.
    let mut child = std::process::Command::new(fixture)
        .args(["sleep-ms", "60000"])
        .spawn()
        .expect("spawn registered sleeper");
    let child_pid = child.id();
    registry::register(child_pid, "flint-fixture-child.exe".to_string());
    assert!(registry::is_registered(child_pid), "precondition");
    let script = format!("kill {child_pid}");
    let (status, stdout, stderr) = completed(&run_script(&script).await);
    assert_eq!(status, 0);
    assert_eq!(stdout, "");
    assert_eq!(stderr, "");
    // TerminateProcess requests termination asynchronously. Observe actual
    // exit on the fixture's handle within a bounded interval.
    let deadline = Instant::now() + Duration::from_secs(3);
    let exited = loop {
        if child.try_wait().unwrap().is_some() {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(exited, "the registered child must exit after the kill");
    assert!(
        !registry::is_registered(child_pid),
        "the terminated child leaves the registry"
    );
}
