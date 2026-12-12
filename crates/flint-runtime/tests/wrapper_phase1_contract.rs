use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use std::collections::BTreeMap;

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
    host.runtime()
        .execute(ExecutionRequest {
            script: script.to_string(),
            cwd: workspace.path().into(),
            state_root: state.path().into(),
            environment: BTreeMap::new(),
            limits: ExecutionLimits::default(),
            correlation: BTreeMap::new(),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn xargs_accepts_attached_batch_size_and_option_terminator() {
    let result = run("printf '%s\\n' 'one two' | xargs -n1 -- echo").await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"one\ntwo\n");
}

#[tokio::test]
async fn xargs_groups_quoted_and_backslash_escaped_input() {
    let result = run(r#"printf '%s\n' '"one two" three\ four' | xargs -n1 echo"#).await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"one two\nthree four\n");
}

#[cfg(windows)]
#[tokio::test]
async fn xargs_preserves_drive_and_unc_path_backslashes() {
    let result = run(
        r#"printf '%s\n' 'C:\phase1\folder\item' '\\server\share\item' | xargs echo"#,
    )
    .await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(
        result.stdout.retained,
        b"C:\\phase1\\folder\\item \\\\server\\share\\item\n"
    );
}

#[tokio::test]
async fn xargs_reports_unmatched_quotes_after_running_prior_items() {
    let result = run(r#"printf '%s\n' 'first "unfinished' | xargs echo"#).await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(1));
    assert_eq!(result.stdout.retained, b"first\n");
    assert_eq!(
        result.stderr.retained,
        b"xargs: unmatched double quote; by default quotes are special to xargs unless you use the -0 option\n"
    );
}

#[tokio::test]
async fn timeout_deadline_reaches_xargs_sleep_children() {
    let result = run("printf '0.20\\n' | timeout 0.05 xargs sleep").await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(124));
    assert!(result.stdout.retained.is_empty());
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn xargs_and_timeout_keep_capability_evidence_for_wrapped_children() {
    for script in [
        "printf value | xargs phase1-unknown-child",
        "timeout 5 phase1-unknown-child",
    ] {
        let result = run(script).await;

        assert_eq!(result.outcome, ExecutionOutcome::Denied, "{script}");
        assert!(
            result.evidence.iter().any(|event| {
                event.kind == "capability_resolution"
                    && event.fields.get("command").and_then(serde_json::Value::as_str)
                        == Some("phase1-unknown-child")
            }),
            "{script} lost the child capability resolution evidence: {:?}",
            result.evidence
        );
    }
}
