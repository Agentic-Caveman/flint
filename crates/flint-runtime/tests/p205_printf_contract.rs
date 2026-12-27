use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::{collections::BTreeMap, path::Path};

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
#[tokio::test]
async fn p205_native_printf_bash_bytes_status_and_unsupported_controls() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let bank: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/p205_printf_bash.json")).unwrap();
    for row in bank["cases"].as_array().unwrap() {
        let id = row["id"].as_str().unwrap();
        let script = format!("printf -- {}", row["argv"].as_str().unwrap());
        let r = host
            .runtime()
            .execute(request(&script, root.path(), state.path()))
            .await
            .unwrap();
        match row["expect"].as_str().unwrap() {
            "retained-unsupported" => assert!(
                r.runtime_error
                    .is_some_and(|e| e.code == flint_core::ErrorCode::UnsupportedOption),
                "{id}"
            ),
            kind => {
                assert_eq!(r.outcome, ExecutionOutcome::Completed, "{id}");
                if kind == "retained-terminal-percent" {
                    assert_eq!(r.shell_exit_code, Some(0));
                    assert_eq!(r.stdout.retained, b"bad %");
                    continue;
                }
                assert_eq!(
                    r.shell_exit_code.map(i64::from),
                    row["status"].as_i64(),
                    "{id}"
                );
                let hex = r
                    .stdout
                    .retained
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                assert_eq!(hex, row["stdoutHex"].as_str().unwrap(), "{id}");
                assert_eq!(
                    r.stderr.retained.as_slice(),
                    row["stderr"].as_str().unwrap().as_bytes(),
                    "{id}"
                );
            }
        }
    }
    for script in ["printf '%33s' x", "env printf '%33s' x"] {
        let mut req = request(script, root.path(), state.path());
        req.limits.combined_observed_bytes = 32;
        let result = host.runtime().execute(req).await.unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "{script}");
        assert_eq!(
            result.runtime_error.unwrap().code,
            flint_core::ErrorCode::OutputLimitExceeded,
            "{script}"
        );
    }
}

#[tokio::test]
async fn p205_printf_xargs_uses_remaining_combined_budget() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    for (script, prior_output) in [
        ("xargs -n 1 printf '%12s' <<< 'x y z'", 0),
        ("env xargs -n 1 printf '%12s' <<< 'x y z'", 0),
        ("timeout 30 xargs -n 1 printf '%12s' <<< 'x y z'", 0),
        ("printf '12345'; xargs -n 1 printf '%14s' <<< 'x y'", 5),
    ] {
        let mut req = request(script, root.path(), state.path());
        req.limits.combined_observed_bytes = 32;
        let result = host.runtime().execute(req).await.unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "{script}");
        assert_eq!(
            result.runtime_error.unwrap().code,
            flint_core::ErrorCode::OutputLimitExceeded,
            "{script}"
        );
        assert_eq!(
            result.stdout.observed_bytes, prior_output,
            "refuse before collecting the oversized aggregate: {script}"
        );
        assert_eq!(result.stderr.observed_bytes, 0, "{script}");
    }

    let mut req = request(
        "env xargs -n 1 printf '%8s' <<< 'x y z w'",
        root.path(),
        state.path(),
    );
    req.limits.combined_observed_bytes = 32;
    let result = host.runtime().execute(req).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"       x       y       z       w");
    assert_eq!(result.stdout.observed_bytes, 32);

    let mut req = request(
        "xargs -n 1 printf '%8d' <<< 'x y'",
        root.path(),
        state.path(),
    );
    req.limits.combined_observed_bytes = 67; // Two 8-byte fields and two 26-byte diagnostics.
    let result = host.runtime().execute(req).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert_eq!(
        result.runtime_error.unwrap().code,
        flint_core::ErrorCode::OutputLimitExceeded
    );
    assert_eq!(result.stdout.observed_bytes, 0, "refuse before collecting");
    assert_eq!(result.stderr.observed_bytes, 0, "refuse before collecting");
}

#[tokio::test]
async fn p205_printf_inherits_pending_output_across_shell_frames() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    for (template, limit, exact_width, stdout, stderr) in [
        (
            "printf abcdefghijkl; { printf 12345678; { printf '%WIDTHs' x; }; }",
            32,
            12,
            "abcdefghijkl12345678           x",
            "",
        ),
        (
            r#"printf abcdefghijkl; unused="$(printf '%WIDTHs' x)""#,
            32,
            20,
            "abcdefghijkl",
            "",
        ),
        (
            r#"printf abcdefgh; unused="$(printf 12345678; other="$(printf '%WIDTHs' x)")""#,
            32,
            16,
            "abcdefgh",
            "",
        ),
        (
            r#"unused="$(printf '%d' x)$(printf '%WIDTHs' y)""#,
            64,
            11,
            "",
            "printf: x: invalid number\n",
        ),
        (
            r#"for ignored in "$(printf '%d' x)$(printf '%WIDTHs' y)"; do :; done"#,
            64,
            11,
            "",
            "printf: x: invalid number\n",
        ),
        (
            r#": <<< "$(printf '%d' x)$(printf '%WIDTHs' y)""#,
            64,
            11,
            "",
            "printf: x: invalid number\n",
        ),
    ] {
        for width in [exact_width, exact_width + 1] {
            let script = template.replace("WIDTH", &width.to_string());
            let mut req = request(&script, root.path(), state.path());
            req.limits.combined_observed_bytes = limit;
            let result = host
                .runtime()
                .execute_profile(req, flint_core::LanguageProfile::AgentShell)
                .await
                .unwrap();
            if width == exact_width {
                assert_eq!(
                    result.outcome,
                    ExecutionOutcome::Completed,
                    "{script}: {result:?}"
                );
                assert_eq!(result.shell_exit_code, Some(0), "{script}");
                assert_eq!(result.stdout.retained, stdout.as_bytes(), "{script}");
                assert_eq!(result.stderr.retained, stderr.as_bytes(), "{script}");
            } else {
                assert_eq!(result.outcome, ExecutionOutcome::Failed, "{script}");
                assert_eq!(
                    result.runtime_error.unwrap().code,
                    flint_core::ErrorCode::OutputLimitExceeded,
                    "{script}"
                );
                assert!(
                    !result.evidence.iter().any(|event| {
                        event.kind == "command_finished"
                            && event.fields["command"] == "printf"
                            && event.fields["stdoutBytes"].as_u64() == Some(width)
                    }),
                    "oversized leaf completed before refusal: {script}"
                );
            }
        }
    }
}
