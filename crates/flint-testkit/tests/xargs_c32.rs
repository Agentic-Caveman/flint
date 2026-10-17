//! C32 -- `xargs` semantics converge with the pinned reference.
//!
//! Reference: Git for Windows Bash 5.3.9 / GNU xargs 4.10.0. Every
//! (status, stdout, effect) triple below is the reference's *observed* result,
//! recorded by the P02 probe (`docs/convergence/P02-xargs-empty-input-probe.md`)
//! and extended there for the `-I`/`-0`/`-n` empty-input forms.
//!
//! The load-bearing invariant is that `-r`/`--no-run-if-empty` suppresses the
//! child *completely*: no dispatch, no stdout, no mutation, no child capability
//! work, and no process budget. Without `-r`, empty input still runs the child
//! exactly once, defaulting to `echo`.

use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug)]
struct Observed {
    outcome: ExecutionOutcome,
    exit: Option<i64>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    marker: bool,
}

async fn open(workspace: &Path, state: &Path) -> LocalHost {
    LocalHost::open(LocalHostOptions {
        workspace_root: workspace.into(),
        state_root: state.into(),
        noninteractive: true,
    })
    .await
    .unwrap()
}

async fn exec(workspace: &Path, state: &Path, script: &str, limits: ExecutionLimits) -> Observed {
    let result = open(workspace, state)
        .await
        .runtime()
        .execute(ExecutionRequest {
            script: script.into(),
            cwd: workspace.into(),
            state_root: state.into(),
            environment: BTreeMap::new(),
            limits,
            correlation: BTreeMap::new(),
        })
        .await
        .unwrap();
    Observed {
        outcome: result.outcome,
        exit: result.shell_exit_code.map(i64::from),
        stdout: result.stdout.retained.clone(),
        stderr: result.stderr.retained.clone(),
        marker: workspace.join("marker").exists(),
    }
}

async fn observe(script: &str) -> Observed {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    exec(workspace.path(), state.path(), script, ExecutionLimits::default()).await
}

/// Assert the full reference contract for one row: outcome, status, stdout, and
/// whether the child was allowed to mutate the workspace.
async fn assert_row(script: &str, exit: i64, stdout: &str, effect: bool) {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let observed = exec(workspace.path(), state.path(), script, ExecutionLimits::default()).await;
    assert_eq!(observed.outcome, ExecutionOutcome::Completed, "{script}: {observed:?}");
    assert_eq!(observed.exit, Some(exit), "{script}: status");
    assert_eq!(observed.stdout, stdout.as_bytes(), "{script}: stdout");
    assert_eq!(observed.marker, effect, "{script}: filesystem effect");
}
#[tokio::test]
async fn c32_xargs_matches_the_pinned_reference_matrix() {
    // Empty input, `-r`: zero children, status 0, no stdout, no effect. This
    // holds for the default command and for an explicit child alike -- the
    // option suppresses the *command*, not just the arguments.
    for script in [
        "printf '' | xargs -r",
        "printf '' | xargs -r echo",
        "printf '' | xargs -r false",
        "printf '' | xargs -r touch marker",
        "printf '' | xargs --no-run-if-empty echo",
    ] {
        assert_row(script, 0, "", false).await;
    }

    // Empty input without `-r`: the child still runs exactly once. An omitted
    // command means `echo`, which prints one newline.
    assert_row("printf '' | xargs", 0, "\n", false).await;
    assert_row("printf '' | xargs echo", 0, "\n", false).await;
    // A failing child aggregates to 123 even though it ran exactly once.
    assert_row("printf '' | xargs false", 123, "", false).await;
    assert_row("printf '' | xargs -n 1 false", 123, "", false).await;
    // An explicit child keeps its effect on that one default invocation.
    assert_row("printf '' | xargs touch marker", 0, "", true).await;

    // `-r` composes with the batching options; each form still suppresses.
    assert_row("printf '' | xargs -n 1 -r echo", 0, "", false).await;
    assert_row("printf '' | xargs -0 -r echo", 0, "", false).await;
    assert_row("printf '' | xargs -n 1 -r touch marker", 0, "", false).await;
    assert_row("printf '' | xargs -I {} -r echo X{}Y", 0, "", false).await;
    assert_row("printf '' | xargs -I {} -r touch marker", 0, "", false).await;

    // `-I` is line-oriented: empty input runs zero children even without `-r`.
    assert_row("printf '' | xargs -I {} echo X{}Y", 0, "", false).await;

    // Empty input with a batching option and no explicit command still defaults
    // to `echo` and runs once.
    assert_row("printf '' | xargs -n 1", 0, "\n", false).await;

    // Non-empty input.
    assert_row("printf 'one two' | xargs -r echo", 0, "one two\n", false).await;
    assert_row("printf 'one two three' | xargs -n 1 echo", 0, "one\ntwo\nthree\n", false).await;
    assert_row("printf 'a\\nb\\n' | xargs -I {} echo X{}Y", 0, "XaY\nXbY\n", false).await;
    assert_row("printf 'a\\0b\\0' | xargs -0 echo", 0, "a b\n", false).await;
    assert_row("printf 'a b' | xargs -n 1 -r false", 123, "", false).await;
}

#[tokio::test]
async fn c32_xargs_runs_every_batch_then_reports_one_aggregate_status() {
    // GNU xargs does not stop at the first failing child. Two batches each read
    // a missing file, so the stderr carries one report per child -- proof both
    // dispatched -- while the status collapses to the single aggregate 123.
    let observed = observe("printf 'a b' | xargs -n 1 cat").await;
    assert_eq!(observed.outcome, ExecutionOutcome::Completed);
    assert_eq!(observed.exit, Some(123));
    let stderr = String::from_utf8(observed.stderr).unwrap();
    assert!(stderr.contains("cat: a:"), "first batch must still run: {stderr}");
    assert!(stderr.contains("cat: b:"), "second batch must still run: {stderr}");
}

#[tokio::test]
async fn c32_xargs_no_run_if_empty_consumes_no_child_process_budget() {
    // C17: the suppressed form resolves no child capability and debits no
    // process budget, so it completes even with a zero process allowance and no
    // child installed. The same request without `-r` does dispatch a child.
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let limits = ExecutionLimits { process_count: 0, ..ExecutionLimits::default() };
    let observed = exec(workspace.path(), state.path(), "printf '' | xargs -r fixture echo", limits).await;
    assert_eq!(observed.outcome, ExecutionOutcome::Completed, "{observed:?}");
    assert_eq!(observed.exit, Some(0));
    assert_eq!(observed.stdout, b"");
}

#[tokio::test]
async fn c32_xargs_rejects_unknown_options_before_dispatch() {
    // Fails closed: an unrecognised option is a parse/unsupported failure, not a
    // silently ignored flag that could widen what the child does.
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = open(workspace.path(), state.path()).await;
    for script in ["printf x | xargs --bad echo", "printf x | xargs -I"] {
        let result = host
            .runtime()
            .execute(ExecutionRequest {
                script: script.into(),
                cwd: workspace.path().into(),
                state_root: state.path().into(),
                environment: BTreeMap::new(),
                limits: ExecutionLimits::default(),
                correlation: BTreeMap::new(),
            })
            .await
            .unwrap();
        assert_ne!(result.outcome, ExecutionOutcome::Completed, "{script}");
    }
}
