//! Plain `ls` layout and operand contracts transferred from embedded Flint.
//!
//! These cases mirror the source snapshot's 13 `lsLayout` differential cases:
//! names are byte-ordered and newline-delimited, file operands are listed
//! before directory sections, and ordinary missing operands produce status 2.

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
    host.runtime()
        .execute(ExecutionRequest {
            script: script.into(),
            cwd: workspace.path().into(),
            state_root: state.path().into(),
            environment: BTreeMap::new(),
            limits: ExecutionLimits {
                timeout: Duration::from_secs(10),
                ..ExecutionLimits::default()
            },
            correlation: BTreeMap::new(),
        })
        .await
        .unwrap()
}

fn stdout(result: &flint_runtime::ExecutionResult) -> String {
    String::from_utf8_lossy(&result.stdout.retained).into_owned()
}

fn stderr(result: &flint_runtime::ExecutionResult) -> String {
    String::from_utf8_lossy(&result.stderr.retained).into_owned()
}

const SETUP: &str =
    "printf 'hello\\n' > b.txt; printf '' > e.txt; mkdir -p sub two; printf 'x' > sub/a.txt";

#[tokio::test]
async fn plain_listing_is_sorted_and_newline_delimited() {
    let result = run("touch b.txt a.txt; ls").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "a.txt\nb.txt\n");
}

#[tokio::test]
async fn all_and_almost_all_have_the_embedded_dot_entry_rules() {
    let result = run(&format!("{SETUP}; printf 'hidden\\n' > .hidden; ls -a")).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), ".\n..\n.hidden\nb.txt\ne.txt\nsub\ntwo\n");

    let result = run(&format!("{SETUP}; printf 'hidden\\n' > .hidden; ls -A")).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), ".hidden\nb.txt\ne.txt\nsub\ntwo\n");
}

#[tokio::test]
async fn file_directory_and_one_per_line_operands_match() {
    let result = run(&format!("{SETUP}; ls sub")).await;
    assert_eq!(stdout(&result), "a.txt\n");

    let result = run(&format!("{SETUP}; ls b.txt")).await;
    assert_eq!(stdout(&result), "b.txt\n");

    let result = run(&format!("{SETUP}; ls -1")).await;
    assert_eq!(stdout(&result), "b.txt\ne.txt\nsub\ntwo\n");
}

#[tokio::test]
async fn multiple_operands_list_files_first_and_label_directories() {
    let result = run(&format!("{SETUP}; ls b.txt e.txt")).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "b.txt\ne.txt\n");

    let result = run(&format!("{SETUP}; ls sub b.txt")).await;
    assert_eq!(stdout(&result), "b.txt\n\nsub:\na.txt\n");

    let result = run(&format!("{SETUP}; ls sub two")).await;
    assert_eq!(stdout(&result), "sub:\na.txt\n\ntwo:\n");
}

#[tokio::test]
async fn directory_self_and_empty_directory_are_distinct() {
    let result = run(&format!("{SETUP}; ls -d sub")).await;
    assert_eq!(stdout(&result), "sub\n");

    let result = run(&format!("{SETUP}; ls two")).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "");
}

#[tokio::test]
async fn missing_operands_are_status_two_results_and_do_not_abort_the_list() {
    let result = run(&format!("{SETUP}; ls nope.txt; echo exit=$?")).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "exit=2\n");
    assert_eq!(
        stderr(&result),
        "ls: cannot access 'nope.txt': No such file or directory\n"
    );

    let result = run(&format!("{SETUP}; ls b.txt nope.txt; echo exit=$?")).await;
    assert_eq!(stdout(&result), "b.txt\nexit=2\n");
    assert_eq!(
        stderr(&result),
        "ls: cannot access 'nope.txt': No such file or directory\n"
    );
}

#[tokio::test]
async fn unsupported_ls_modes_remain_honest_refusals() {
    // C38: ls -l is now supported (the executed CD reference observes long
    // rows, status 0), so it left the refusal list; the unsupported modes
    // remain honest refusals.
    for script in ["ls -Z", "ls --unknown=target", "ls --ignore"] {
        let result = run(script).await;
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "script: {script}");
        assert!(result.runtime_error.is_some(), "script: {script}");
    }
}

#[tokio::test]
async fn p210_ls_recursive_filters_order_and_flag_terminator() {
    let result = run("mkdir -p tree/sub tree/omit; printf xx > tree/a; printf xxxxx > tree/z; printf q > tree/sub/q; touch tree/.dot tree/omit/hide; ls -RS --ignore=omit tree").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(stdout(&result), "tree:\nz\na\nsub\n\ntree/sub:\nq\n");
    let result = run("mkdir -- -R; touch -- -R/x; ls -- -R").await;
    assert_eq!(stdout(&result), "x\n", "{result:?}");
}
#[tokio::test]
async fn p210_ls_ignore_dot_and_wrapped_recursive_keep_file_visibility() {
    let result = run("mkdir -p d/sub; touch d/.a d/a d/sub/f; env ls -aR --ignore='*' d").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(stdout(&result), "d:\n.\n..\n.a\n");
}
