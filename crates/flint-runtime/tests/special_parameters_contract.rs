//! End-to-end contracts for shell special parameters and status state,
//! transferred from the proven embedded-Flint contract (the
//! `shell-special-parameter-status` and `shell-special-parameter-positional`
//! certificate matrices). Timing is pinned, not just token recognition: `$?`
//! must see the status of the immediately preceding completed pipeline, and a
//! substitution updates it as it completes, left to right across the words of
//! its command.

use flint_core::ErrorCode;
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::collections::BTreeMap;
use std::time::Duration;

async fn run(script: &str) -> flint_runtime::ExecutionResult {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let mut execution = ExecutionRequest {
        script: script.into(),
        cwd: workspace.path().into(),
        state_root: state.path().into(),
        environment: BTreeMap::new(),
        limits: ExecutionLimits {
            timeout: Duration::from_secs(10),
            ..ExecutionLimits::default()
        },
        correlation: BTreeMap::new(),
    };
    let _ = &mut execution;
    host.runtime().execute(execution).await.unwrap()
}

fn stdout(result: &flint_runtime::ExecutionResult) -> String {
    String::from_utf8_lossy(&result.stdout.retained).into_owned()
}

// --- Status after successful, failing, chained, and pipelined commands. ---

#[tokio::test]
async fn status_starts_at_zero() {
    let result = run(r#"echo "[$?]""#).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "[0]\n");
}

#[tokio::test]
async fn status_after_success_and_failure() {
    let result = run(r"true; echo $?").await;
    assert_eq!(stdout(&result), "0\n");
    let result = run(r"false; echo $?").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "1\n");
    let result = run(r"false; true; echo $?").await;
    assert_eq!(stdout(&result), "0\n");
}

#[tokio::test]
async fn status_across_and_or() {
    // The skipped side of a chain does not disturb the status.
    let result = run(r"false && echo no; echo $?").await;
    assert_eq!(stdout(&result), "1\n");
    let result = run(r"true && echo $?").await;
    assert_eq!(stdout(&result), "0\n");
    let result = run(r"false || echo $?").await;
    assert_eq!(stdout(&result), "1\n");
    let result = run(r"true && echo yes; echo $?").await;
    assert_eq!(stdout(&result), "yes\n0\n");
    let result = run(r"false || echo recovered; echo $?").await;
    assert_eq!(stdout(&result), "recovered\n0\n");
}

#[tokio::test]
async fn status_across_pipelines_is_the_last_command() {
    let result = run(r"printf x | false; echo $?").await;
    assert_eq!(stdout(&result), "1\n");
    let result = run(r"false | true; echo $?").await;
    assert_eq!(stdout(&result), "0\n");
}

// --- Substitution timing. ---

#[tokio::test]
async fn substitution_sees_and_sets_status_within_its_own_script() {
    // The substitution is its own shell evolution: `false; echo $?` inside it
    // yields 1 without touching the outer status beyond the splice.
    let result = run("echo \"$(false; echo $?)\"").await;
    assert_eq!(stdout(&result), "1\n");
}

#[tokio::test]
async fn substitution_inherits_the_outer_completed_status() {
    // The inner `$?` starts at the outer shell's last completed pipeline.
    let result = run("false; echo \"$(echo $?)\"").await;
    assert_eq!(stdout(&result), "1\n");
}

#[tokio::test]
async fn status_ordering_inside_one_word() {
    // `$?` read BEFORE the substitution in the same word sees the older
    // value, exactly as bash sequences the expansion.
    let result = run(r#"false; echo "$? $(true)""#).await;
    assert_eq!(stdout(&result), "1 \n");
}

#[tokio::test]
async fn status_ordering_across_words() {
    // A substitution updates the status for every LATER word of its command.
    let result = run(r#"false; printf '%s|%s\n' "$(true)" "$?""#).await;
    assert_eq!(stdout(&result), "|0\n");
    // ... and the reverse order reads the pre-substitution value.
    let result = run(r#"false; printf '%s|%s\n' "$?" "$(true)""#).await;
    assert_eq!(stdout(&result), "1|\n");
}

#[tokio::test]
async fn outer_status_survives_substitution_consumption() {
    // After an outer command consumes a substitution, `$?` is the outer
    // command's OWN status — a nonzero inner status does not leak out, and
    // does not fail the outer command.
    let result = run(r##"false; echo "$(true)"; echo $?"##).await;
    assert_eq!(stdout(&result), "\n0\n");
    let result = run(r##"echo "$(false)"; echo $?"##).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(stdout(&result), "\n0\n");
}

// --- Positional-parameter companions (proven: there are none). ---

#[tokio::test]
async fn positional_parameters_are_empty_and_count_zero() {
    let result = run(r#"echo "[$#]""#).await;
    assert_eq!(stdout(&result), "[0]\n");
    let result = run(r#"echo "[$@]""#).await;
    assert_eq!(stdout(&result), "[]\n");
    let result = run(r#"echo "[$*]""#).await;
    assert_eq!(stdout(&result), "[]\n");
    let result = run(r#"echo "[$1] [$9]""#).await;
    assert_eq!(stdout(&result), "[] []\n");
}

#[tokio::test]
async fn bare_positional_form_expands_to_zero_words() {
    // `"$@"` as a whole word contributes NO argument at all — visible in
    // argv cardinality. Flint never has positional parameters, so the
    // script simply drops the word.
    let result = run(r#"printf '[%s]\n' a "$@" b"#).await;
    assert_eq!(stdout(&result), "[a]\n[b]\n");
    // Proven embedded printf behavior: no format argument at all -> no output.
    let result = run(r#"printf '[%s]\n' "$@""#).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    // The format still runs ONCE with an empty substitution — argv lost the
    // positional word entirely, which is what `"$@"` proves here.
    assert_eq!(stdout(&result), "[]\n");
}

// --- Deliberate refusals (embedded refuses these honestly). ---

#[tokio::test]
async fn unmodelled_special_parameters_are_refused() {
    for script in [
        r"echo $0",
        r"echo $$",
        r"echo $!",
        r"echo $-",
    ] {
        let result = run(script).await;
        assert_eq!(
            result.outcome,
            ExecutionOutcome::Failed,
            "script {script} must refuse"
        );
        let error = result
            .runtime_error
            .unwrap_or_else(|| panic!("script {script} must carry a refusal"));
        assert_eq!(
            error.code,
            ErrorCode::UnsupportedConstruct,
            "script {script}"
        );
        assert!(
            error.message.contains("does not model"),
            "script {script}: {}",
            error.message
        );
    }
}
