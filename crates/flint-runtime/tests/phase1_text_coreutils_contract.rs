use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, ExecutionResult, LocalHost,
    LocalHostOptions,
};
use std::collections::BTreeMap;
use std::path::Path;

async fn execute(workspace: &Path, state_root: &Path, script: &str) -> ExecutionResult {
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.to_path_buf(),
        state_root: state_root.to_path_buf(),
        noninteractive: true,
    })
    .await
    .unwrap();
    host.runtime()
        .execute(ExecutionRequest {
            script: script.to_string(),
            cwd: workspace.to_path_buf(),
            state_root: state_root.to_path_buf(),
            environment: BTreeMap::new(),
            limits: ExecutionLimits::default(),
            correlation: BTreeMap::new(),
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn cut_character_positions_preserve_selected_input_bytes() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("input.bin"), [b'a', 0xff, b'b', b'\n']).unwrap();

    let result = execute(workspace.path(), state.path(), "cut -c2 input.bin").await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, [0xff, b'\n']);
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn cut_missing_operand_is_reported_as_a_command_failure() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();

    let result = execute(workspace.path(), state.path(), "cut -f1 missing.txt").await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(1));
    assert!(result.stdout.retained.is_empty());
    assert_eq!(
        result.stderr.retained,
        b"cut: missing.txt: No such file or directory\n"
    );
}

#[tokio::test]
async fn head_accepts_attached_short_counts() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("lines.txt"), b"1\n2\n3\n4\n").unwrap();

    let result = execute(
        workspace.path(),
        state.path(),
        "head -n3 lines.txt; head -c5 lines.txt",
    )
    .await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"1\n2\n3\n1\n2\n3");
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn head_and_tail_accept_attached_long_counts() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("lines.txt"), b"a\nb\nc\n").unwrap();

    let result = execute(
        workspace.path(),
        state.path(),
        "head --lines=2 lines.txt; tail --bytes=3 lines.txt",
    )
    .await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"a\nb\n\nc\n");
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn head_negative_and_tail_positive_line_counts_select_from_the_opposite_end() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("lines.txt"), b"1\n2\n3\n4\n").unwrap();

    let result = execute(
        workspace.path(),
        state.path(),
        "head -n -2 lines.txt; tail -n +2 lines.txt",
    )
    .await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"1\n2\n2\n3\n4\n");
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn tr_complement_delete_uses_printable_bytes_and_keeps_byte_semantics() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("input.bin"), [0xff, b' ', b'A', b'\n']).unwrap();

    let result = execute(
        workspace.path(),
        state.path(),
        "cat input.bin | tr -cd '[:print:]'",
    )
    .await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b" A");
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn tr_octal_set_translation_matches_high_input_bytes() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("input.bin"), [0xff, b'A']).unwrap();

    let result = execute(
        workspace.path(),
        state.path(),
        r"cat input.bin | tr '\377' X",
    )
    .await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"XA");
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn sort_numeric_uses_numeric_prefixes_and_orders_nonnumeric_rows_as_zero() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("numbers.txt"), b"10tail\nx\n2tail\n-2tail\n").unwrap();

    let result = execute(workspace.path(), state.path(), "sort -n numbers.txt").await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"-2tail\nx\n2tail\n10tail\n");
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn sort_preserves_invalid_utf8_records() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("input.bin"), [0xff, b'\n', b'a', b'\n']).unwrap();

    let result = execute(workspace.path(), state.path(), "sort input.bin").await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, [b'a', b'\n', 0xff, b'\n']);
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn uniq_compares_and_preserves_invalid_utf8_records() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(
        workspace.path().join("input.bin"),
        [0xff, b'\n', 0xff, b'\n', b'a', b'\n'],
    )
    .unwrap();

    let result = execute(workspace.path(), state.path(), "uniq input.bin").await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, [0xff, b'\n', b'a', b'\n']);
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn tee_keeps_writing_after_an_output_target_fails() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("directory")).unwrap();

    let result = execute(
        workspace.path(),
        state.path(),
        "printf payload | tee directory good.txt",
    )
    .await;

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(1));
    assert_eq!(result.stdout.retained, b"payload");
    assert!(String::from_utf8_lossy(&result.stderr.retained).contains("tee: directory:"));
    assert_eq!(std::fs::read(workspace.path().join("good.txt")).unwrap(), b"payload");
}
