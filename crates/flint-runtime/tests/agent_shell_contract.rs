//! Exercise the same policy host and public profile selector as the CLI.
use flint_core::{check_profile, ErrorCode, LanguageProfile};
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, HostPolicyConfig, LocalHostOptions,
    PolicyProfile, ProductionHost,
};
use std::{collections::BTreeSet, fs, time::Duration};
use tempfile::TempDir;

const AGENT: LanguageProfile = LanguageProfile::AgentShell;

struct Fixture {
    root: TempDir,
    state: TempDir,
    host: ProductionHost,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let policy = HostPolicyConfig::load(
            PolicyProfile::TrustedWorkspace,
            None,
            root.path(),
            state.path(),
        )
        .unwrap();
        let host = ProductionHost::open(
            LocalHostOptions {
                workspace_root: root.path().into(),
                state_root: state.path().into(),
                noninteractive: true,
            },
            policy,
        )
        .await
        .unwrap();
        Self { root, state, host }
    }
    fn request(&self, script: &str) -> ExecutionRequest {
        ExecutionRequest {
            script: script.into(),
            cwd: self.root.path().into(),
            state_root: self.state.path().into(),
            environment: Default::default(),
            correlation: Default::default(),
            limits: ExecutionLimits {
                timeout: Duration::from_secs(5),
                ..Default::default()
            },
        }
    }
}

#[tokio::test]
async fn profile_pin_and_preflight_precede_all_effects() {
    let f = Fixture::new().await;
    let script = "for x in a b; do echo \"$x\"; done";
    assert!(check_profile(script, LanguageProfile::Foundation).is_err());
    assert!(check_profile(script, AGENT).is_ok());
    let malformed = "echo bad > prior; if false; then echo \"$(for x in a; do echo bad)\"; fi";
    let error = check_profile(malformed, AGENT).unwrap_err();
    let result = f
        .host
        .runtime()
        .execute_profile(f.request(malformed), AGENT)
        .await
        .unwrap();
    assert_eq!(error.code, ErrorCode::ParseError);
    assert_eq!(result.runtime_error.unwrap().span, error.span);
    assert!(!f.root.path().join("prior").exists());
}

#[tokio::test]
async fn loops_and_subshell_exit_are_supported_only_by_agent_shell_profile() {
    let f = Fixture::new().await;
    let loop_script = "for x in a b; do echo \"$x\"; done";
    let subshell_script = "(exit 3); printf 'subshell:%s\\n' \"$?\"; for x in a b; do printf '<%s>' \"$x\"; done; echo";

    assert!(check_profile(loop_script, LanguageProfile::Foundation).is_err());
    assert!(check_profile(subshell_script, LanguageProfile::Foundation).is_err());

    let result = f
        .host
        .runtime()
        .execute_profile(f.request(subshell_script), AGENT)
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"subshell:3\n<a><b>\n");
    assert!(result.runtime_error.is_none());
}

#[tokio::test]
async fn initial_pwd_uses_the_request_only_once_and_never_moves_the_shell() {
    let f = Fixture::new().await;
    let cwd = f.root.path().to_string_lossy();
    let script = r#"echo "$PWD"; unset PWD; (echo "${PWD-unset}"); echo "$(echo "${PWD-unset}")"; pwd; cd .; echo "$PWD"; pwd"#;
    for initial in [None, Some("explicit")] {
        let mut request = f.request(script);
        if let Some(value) = initial {
            request.environment.insert("PWD".into(), value.into());
        }
        let result = f
            .host
            .runtime()
            .execute_profile(request, AGENT)
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
        assert_eq!(
            result.stdout.retained,
            format!(
                "{}\nunset\nunset\n{cwd}\n{cwd}\n{cwd}\n",
                initial.unwrap_or(&cwd)
            )
            .as_bytes()
        );
    }
}

#[tokio::test]
async fn nested_substitution_owns_its_heredoc_quotes_and_original_offsets() {
    let f = Fixture::new().await;
    let script = r#"printf '%s\n' "$(cat <<'LITERAL'
`done`
LITERAL
)" "$(cat <<EXPAND
`printf expanded`
EXPAND
)" "$(echo '`printf literal`')" "`printf sibling`""#;
    let result = f
        .host
        .runtime()
        .execute_profile(f.request(script), AGENT)
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(
        result.stdout.retained,
        b"`done`\nexpanded\n`printf literal`\nsibling\n"
    );

    // An unquoted body is still checked before earlier operations. The error
    // must point at the initial script, not its decoded ANSI-C prefix.
    let bad = r#"echo $'prefix\n' > earlier; echo "$(cat <<EXPAND
`done`
EXPAND
)""#;
    let failure = f
        .host
        .runtime()
        .execute_profile(f.request(bad), AGENT)
        .await
        .unwrap();
    let error = failure.runtime_error.unwrap();
    assert_eq!(error.code, ErrorCode::ParseError);
    let span = error.span.unwrap();
    assert_eq!(&bad[span.start..span.end], "done");
    assert!(!f.root.path().join("earlier").exists());
}

#[tokio::test]
async fn included_function_preserves_arguments_state_redirects_and_occurrence_identity() {
    let f = Fixture::new().await;
    fs::write(
        f.root.path().join("lib.sh"),
        r#"emit() {
        local tag=inner
        for value in "$@"; do
            case "$value" in skip) continue;; *) printf '%s:%s\n' "$tag" "$value";; esac
        done
        return 7
    }"#,
    )
    .unwrap();
    let script = r#"tag=outer; . ./lib.sh; emit "a b" skip "" > out; echo "$?:$tag"; cat out"#;
    let result = f
        .host
        .runtime()
        .execute_profile(f.request(script), AGENT)
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.stdout.retained, b"7:outer\ninner:a b\ninner:\n");
    let include = result
        .evidence
        .iter()
        .find(|e| e.kind == "source_loaded")
        .unwrap();
    assert!(include.fields["path"].as_str().unwrap().ends_with("lib.sh"));
    assert_eq!(include.fields["astSha256"].as_str().unwrap().len(), 64);
    let mut ids = BTreeSet::new();
    for (i, event) in result.evidence.iter().enumerate() {
        assert_eq!(event.sequence, (i + 1) as u64);
        if event.kind == "command_finished" {
            assert!(ids.insert(event.fields["operationId"].as_str().unwrap()));
        }
    }
}

#[tokio::test]
async fn guarded_source_reenters_with_fresh_evidence_and_lexical_return() {
    let f = Fixture::new().await;
    fs::write(
        f.root.path().join("self.sh"),
        r#"if [ "$1" = outer ]; then
  source ./self.sh inner
  printf 'outer:%s:%s\n' "$?" "$1"
  return 4
fi
printf 'inner:%s\n' "$1"
return 7"#,
    )
    .unwrap();
    fs::write(
        f.root.path().join("a.sh"),
        r#"if [ "$1" = outer ]; then
  . ./b.sh passing
  printf 'a:%s:%s\n' "$?" "$1"
  return 4
fi
printf 'inner:%s\n' "$1"
return 7"#,
    )
    .unwrap();
    fs::write(
        f.root.path().join("b.sh"),
        r#". ./a.sh leaf
printf 'b:%s:%s\n' "$?" "$1"
return 5"#,
    )
    .unwrap();
    for (script, expected, names) in [
        (
            "set -- parent; source ./self.sh outer; printf 'parent:%s:%s\\n' \"$?\" \"$1\"",
            "inner:inner\nouter:7:outer\nparent:4:parent\n",
            &["self.sh", "self.sh"][..],
        ),
        (
            "set -- parent; . ./a.sh outer; printf 'parent:%s:%s\\n' \"$?\" \"$1\"",
            "inner:leaf\nb:7:passing\na:5:outer\nparent:4:parent\n",
            &["a.sh", "b.sh", "a.sh"][..],
        ),
    ] {
        let result = f
            .host
            .runtime()
            .execute_profile(f.request(script), AGENT)
            .await
            .unwrap();
        assert_eq!(
            result.outcome,
            ExecutionOutcome::Completed,
            "{:?}",
            result.runtime_error
        );
        assert_eq!(result.stdout.retained, expected.as_bytes());
        assert!(result.stderr.retained.is_empty());
        let loads: Vec<_> = result
            .evidence
            .iter()
            .filter(|e| e.kind == "source_loaded")
            .collect();
        assert_eq!(loads.len(), names.len());
        let mut ids = BTreeSet::new();
        for (load, name) in loads.iter().zip(names) {
            assert!(load.fields["path"].as_str().unwrap().ends_with(name));
            let id = load.fields["operationId"].as_str().unwrap();
            assert!(ids.insert(id));
            assert_eq!(load.fields["sourceSha256"].as_str().unwrap().len(), 64);
            assert_eq!(load.fields["astSha256"].as_str().unwrap().len(), 64);
            assert!(result.evidence.iter().any(|e| {
                e.kind == "authorization_decision"
                    && e.sequence < load.sequence
                    && e.fields["operationId"] == id
                    && e.fields["effect"] == "read"
            }));
        }
        assert_eq!(
            loads[0].fields["sourceSha256"],
            loads.last().unwrap().fields["sourceSha256"]
        );
        assert_eq!(
            loads[0].fields["astSha256"],
            loads.last().unwrap().fields["astSha256"]
        );
    }
}

#[tokio::test]
async fn lazy_conditions_heredoc_queue_pipeline_and_deliberate_errexit_rule() {
    let f = Fixture::new().await;
    let script="x=ok; if [[ \"$x\" == o* ]]; then\nwhile read -r line; do printf '<%s>\\n' \"$line\"; done <<A <<-'B' | cat\n$x\nA\n\t$x\n\tB\nfi\ncat <<U\n$x $(printf done)\nU\n";
    let result = f
        .host
        .runtime()
        .execute_profile(f.request(script), AGENT)
        .await
        .unwrap();
    assert_eq!(result.stdout.retained, b"<$x>\nok done\n", "{result:?}");
    let failure =
        "set -e; if false; then echo no; fi; f(){ local x=$(false); echo wrong; }; f; echo wrong";
    let result = f
        .host
        .runtime()
        .execute_profile(f.request(failure), AGENT)
        .await
        .unwrap();
    assert_eq!(result.shell_exit_code, Some(1));
    assert!(result.stdout.retained.is_empty());
    assert!(result
        .evidence
        .iter()
        .any(|event| event.kind == "language_divergence"
            && event.fields["id"] == "flint-unconsumed-errexit"));
}

#[tokio::test]
async fn cancel_and_deadline_unwind_an_unpublished_compound_redirect() {
    let f = Fixture::new().await;
    let output = f.root.path().join("result");
    fs::write(&output, "previous").unwrap();
    for cancel in [false, true] {
        let mut request = f.request("{ echo partial; while true; do :; done; } > result");
        if !cancel {
            request.limits.timeout = Duration::from_millis(80);
        }
        let handle = f
            .host
            .runtime()
            .start_profile(request, AGENT)
            .await
            .unwrap();
        if cancel {
            let mut events = handle.subscribe();
            tokio::time::timeout(Duration::from_secs(2), async {
                while let Ok(event) = events.recv().await {
                    if matches!(event, flint_runtime::RuntimeEvent::Evidence { .. }) {
                        break;
                    }
                }
            })
            .await
            .unwrap();
            handle.cancel();
        }
        let result = tokio::time::timeout(Duration::from_secs(3), handle.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            result.outcome,
            if cancel {
                ExecutionOutcome::Cancelled
            } else {
                ExecutionOutcome::TimedOut
            }
        );
        assert_eq!(fs::read(&output).unwrap(), b"previous");
    }
}
