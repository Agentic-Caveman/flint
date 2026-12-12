//! End-to-end contracts for the braced parameter subset transferred from the
//! embedded Flint implementation.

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

#[tokio::test]
async fn colon_operators_distinguish_unset_empty_and_nonempty() {
    for (script, expected) in [
        ("echo \"${X:-fallback}\"", "fallback\n"),
        ("X=; echo \"${X:-fallback}\"", "fallback\n"),
        ("X=value; echo \"${X:-fallback}\"", "value\n"),
        ("echo \"${X:+present}\"", "\n"),
        ("X=; echo \"${X:+present}\"", "\n"),
        ("X=value; echo \"${X:+present}\"", "present\n"),
    ] {
        let result = run(script).await;
        assert_eq!(result.outcome, ExecutionOutcome::Completed, "script: {script}");
        assert_eq!(stdout(&result), expected, "script: {script}");
    }
}

#[tokio::test]
async fn assignment_default_mutates_at_expansion_time_and_persists() {
    for (script, expected) in [
        (
            "echo \"${X:=fallback}\"; echo \"$X\"",
            "fallback\nfallback\n",
        ),
        (
            "X=; echo \"${X:=fallback}\"; echo \"$X\"",
            "fallback\nfallback\n",
        ),
        (
            "X=value; echo \"${X:=fallback}\"; echo \"$X\"",
            "value\nvalue\n",
        ),
    ] {
        let result = run(script).await;
        assert_eq!(result.outcome, ExecutionOutcome::Completed, "script: {script}");
        assert_eq!(stdout(&result), expected, "script: {script}");
    }
}

#[tokio::test]
async fn assignment_default_is_visible_to_later_expansions_in_the_same_word() {
    let result = run("echo \"${X:=one} $X\"").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "one one\n");

    let result = run("echo \"${X:=$(printf two)} $X\"; echo $?").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "two two\n0\n");

    let result = run("X=${Y:=one}; printf '%s:%s\\n' \"$X\" \"$Y\"").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "one:one\n");
}

#[tokio::test]
async fn assignment_default_does_not_change_shell_status() {
    let result = run("false; echo \"${X:=one} $?\"; echo \"$X\"").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "one 1\none\n");
}

#[tokio::test]
async fn length_counts_unicode_scalars_and_ignores_outer_field_splitting() {
    let result = run(
        "echo \"${#MISSING}\"; X=; echo \"${#X}\"; X=abc; echo \"${#X}\"; X='a b'; echo ${#X}; X='é'; echo \"${#X}\"",
    )
    .await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "0\n0\n3\n3\n1\n");
}

#[tokio::test]
async fn replacement_words_expand_in_outer_quote_context() {
    let result = run(
        "X=; printf '<%s>\\n' \"${X:-a b}\"; echo \"${X:-$Y}\"; echo '${X:-fallback}'",
    )
    .await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "<a b>\n\n${X:-fallback}\n");

    let result = run("X=; touch match.rs; printf '<%s>\\n' ${X:-*.rs}").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "<match.rs>\n");
}

#[tokio::test]
async fn selected_replacement_command_substitution_runs_once() {
    let result = run("echo \"${X:=$(printf two)}\"; echo \"$X\"").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "two\ntwo\n");
    let commands: Vec<&str> = result
        .evidence
        .iter()
        .filter(|event| event.kind == "command_finished")
        .filter_map(|event| event.fields.get("command").and_then(|value| value.as_str()))
        .collect();
    assert_eq!(commands, vec!["printf", "echo", "echo"]);
}

#[tokio::test]
async fn nested_braced_assignment_is_isolated_from_the_outer_shell() {
    let result = run("X=; echo \"$(echo \"${X:=inner}\"; echo \"$X\")\"; echo \"$X\"").await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&result), "inner\ninner\n\n");
}

#[tokio::test]
async fn phase1_expands_braces_custom_ifs_and_selected_parameter_words() {
    let result = run(concat!(
        "printf '<%s>\\n' file{01..03}.txt; ",
        "X=':one::two:'; IFS=:; printf '<%s>\\n' $X; ",
        "X=present; printf '<%s>\\n' \"${X:-$(printf unwanted)}\" \"${Y:-two words}\"; ",
        "X='dir/sub/file.txt'; printf '<%s>\\n' \"${X##*/}\" \"${X%.txt}\" \"${X//\\//-}\"; ",
        "printf '<%s>\\n' \"$(X=inner; printf %s \"$X\")$(printf %s \"${X:+outer}\")\""
    )).await;
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(
        stdout(&result),
        "<file01.txt>\n<file02.txt>\n<file03.txt>\n<>\n<one>\n<>\n<two>\n<present>\n<two words>\n<file.txt>\n<dir/sub/file>\n<dir-sub-file.txt>\n<innerouter>\n",
    );
}

#[tokio::test]
async fn phase1_required_parameter_stops_shell_with_diagnostic_and_status() {
    let result = run("echo before; echo \"${MISSING:?need a value}\"; echo after").await;
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert_eq!(result.shell_exit_code, Some(127));
    assert_eq!(stdout(&result), "before\n");
    assert_eq!(
        String::from_utf8_lossy(&result.stderr.retained),
        "flint: MISSING: need a value\n",
    );
}

#[tokio::test]
async fn phase1_required_parameter_terminates_only_its_subshell_or_pipeline_stage() {
    let nested = run(r#"X="$(printf before; printf '%s' "${MISSING:?required}")"; printf '%s:%s' "$?" "$X""#).await;
    assert_eq!(nested.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&nested), "1:before");
    assert_eq!(nested.stderr.retained, b"flint: MISSING: required\n");

    let pipeline = run(r#"printf '${not_expanded}' | printf '%s' "${MISSING:?required}"; printf '%s' "$?""#).await;
    assert_eq!(pipeline.outcome, ExecutionOutcome::Completed);
    assert_eq!(stdout(&pipeline), "1");
    assert_eq!(pipeline.stderr.retained, b"flint: MISSING: required\n");
}

#[tokio::test]
async fn c06_invalid_name_refuses_before_command_execution() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let execute = |script: &str| ExecutionRequest {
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

    let result = host
        .runtime()
        .execute(execute("printf '%s' ${1X:=value} > marker.txt"))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert_eq!(
        result.runtime_error.as_ref().map(|error| &error.code),
        Some(&flint_core::ErrorCode::InvalidExpansion)
    );
    assert!(!workspace.path().join("marker.txt").exists());

    let result = host
        .runtime()
        .execute(execute("printf '%s' \"$(printf '%s' \"${1X}\")\""))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert_eq!(
        result.runtime_error.as_ref().map(|error| &error.code),
        Some(&flint_core::ErrorCode::InvalidExpansion)
    );
}
