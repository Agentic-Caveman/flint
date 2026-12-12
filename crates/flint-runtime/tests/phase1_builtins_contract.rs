use flint_core::error::ErrorCode;
use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use std::collections::BTreeMap;

async fn run_with_file(script: &str, contents: &[u8]) -> flint_runtime::ExecutionResult {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("records.bin"), contents).unwrap();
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
async fn printf_consumes_the_option_terminator_before_the_format() {
    let result = run_with_file("printf -- '%s' value", b"").await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"value");
}

#[tokio::test]
async fn dirname_processes_each_operand_and_reports_a_missing_operand() {
    let multiple = run_with_file("dirname /a/b /c/d", b"").await;
    assert_eq!(multiple.outcome, ExecutionOutcome::Completed);
    assert_eq!(multiple.shell_exit_code, Some(0));
    assert_eq!(multiple.stdout.retained, b"/a\n/c\n");

    let missing = run_with_file("dirname", b"").await;
    assert_eq!(missing.outcome, ExecutionOutcome::Completed);
    assert_eq!(missing.shell_exit_code, Some(1));
    assert_eq!(missing.stderr.retained, b"dirname: missing operand\n");
}

#[tokio::test]
async fn bracket_test_requires_its_closing_operand() {
    let result = run_with_file("[ abc", b"").await;
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    let error = result.runtime_error.expect("missing bracket should be refused");
    assert_eq!(error.code, ErrorCode::UnsupportedConstruct);
    assert!(error.message.contains("missing closing ]"), "{error:?}");
}

#[tokio::test]
async fn mutation_builtins_report_missing_operands_as_command_failures() {
    for (script, diagnostic) in [
        (
            "mkdir",
            "mkdir: missing operand\nTry 'mkdir --help' for more information.\n",
        ),
        (
            "touch",
            "touch: missing file operand\nTry 'touch --help' for more information.\n",
        ),
        (
            "rm",
            "rm: missing operand\nTry 'rm --help' for more information.\n",
        ),
    ] {
        let result = run_with_file(script, b"").await;
        assert_eq!(result.outcome, ExecutionOutcome::Completed, "{script}");
        assert_eq!(result.shell_exit_code, Some(1), "{script}");
        assert_eq!(result.stderr.retained, diagnostic.as_bytes(), "{script}");
    }
}

#[tokio::test]
async fn rm_reports_an_ordinary_missing_operand_and_continues_the_script() {
    let result = run_with_file("rm missing-path; printf after", b"").await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"after");
    assert_eq!(
        result.stderr.retained,
        b"rm: cannot remove 'missing-path': No such file or directory\n"
    );
}

#[tokio::test]
async fn copy_fails_at_the_operand_boundary_without_creating_a_parent_or_self_tree() {
    let result = run_with_file(
        "cp records.bin new/target; printf '%s:' $?; test -e new; printf '%s:' $?; cp records.bin records.bin; printf '%s:' $?; mkdir tree; cp -r tree tree/sub; printf '%s' $?",
        b"data",
    ).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.stdout.retained, b"1:1:1:1");
    let stderr = String::from_utf8_lossy(&result.stderr.retained);
    assert!(stderr.contains("same file"), "{stderr}");
    assert!(stderr.contains("into itself"), "{stderr}");
}

#[tokio::test]
async fn copy_and_move_plan_multiple_sources_and_continue_after_missing_operands() {
    let result = run_with_file(
        "mkdir copies moved; printf two > second; cp missing records.bin second copies; printf '%s:' $?; mv copies/records.bin copies/second moved; printf '%s:' $?; cat moved/records.bin moved/second; test -e copies/second",
        b"one",
    ).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(1));
    assert_eq!(result.stdout.retained, b"1:0:onetwo");
    assert_eq!(result.stderr.retained, b"cp: cannot stat 'missing': No such file or directory\n");
}

#[tokio::test]
async fn awk_extended_record_selection_and_stateful_rules_match_the_reference() {
    let result = run_with_file(
        r#"awk '(/^alpha/ || /^gamma/) {print FNR, $NF, length}' records.bin;
           awk '$2 > 10 {sum+=$2; last=$1} END {print last, sum/3, sum%3, -sum+2}' records.bin;
           awk '$2 == "012" {print $1}' records.bin;
           awk '$2 == "12" {print $1}' records.bin"#,
        b"alpha 012 x\nbeta 7 y\ngamma 30 z\n",
    ).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"1 x 11\n3 z 10\ngamma 14 0 -40\nalpha\n");
}

#[tokio::test]
async fn head_and_tail_preserve_crlf_invalid_utf8_and_unterminated_records() {
    let contents = b"first\r\n\xffmiddle\nlast";

    let head = run_with_file("head -n 2 records.bin", contents).await;
    assert_eq!(head.outcome, ExecutionOutcome::Completed);
    assert_eq!(head.shell_exit_code, Some(0));
    assert_eq!(head.stdout.retained, b"first\r\n\xffmiddle\n");

    let tail = run_with_file("tail -n 2 records.bin", contents).await;
    assert_eq!(tail.outcome, ExecutionOutcome::Completed);
    assert_eq!(tail.shell_exit_code, Some(0));
    assert_eq!(tail.stdout.retained, b"\xffmiddle\nlast");
}

#[tokio::test]
async fn grep_uses_gnu_assertions_and_defaults_recursive_search_to_the_workspace() {
    let result = run_with_file(
        r"grep -r '^word$'; grep '^\d$' records.bin; grep '\<word\>' records.bin",
        b"word\n123\nd\nwords\n",
    ).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"records.bin:word\nd\nword\n");
}
