//! F05 public host handoff example.
//!
//! Executable form of `docs/embedding/host-handoff.md`. It demonstrates the
//! documented embedding path end to end against the real production servers:
//!
//! 1. The harness supplies its own `HostPolicyConfig` — here `TrustedWorkspace`,
//!    which permits workspace writes and denies network egress. This is not the
//!    operator profile and is not derived from a TTY, flag, or environment.
//! 2. Flint enforces that policy at its effect boundaries: a workspace write is
//!    allowed, a public network connect is denied.
//! 3. A rename is prepared, then applied only after the *host's* approval
//!    broker authorizes the exact plan. There is no bypass.
//!
//! Run:
//!   FLINT_RUN_REAL_SEMANTICS=1 FLINT_TEST_SYMBOL_STATE=<prepared state> \
//!     cargo test -p flint-cli --test symbol_host_handoff_example \
//!     -- --ignored --nocapture --test-threads=1
use flint_cli::open_symbols_context_with_policy;
use flint_runtime::host::{AuthorizationRequest, PolicyDecision};
use flint_runtime::production_host::{HostPolicyConfig, PolicyProfile};
use flint_symbols::{
    RenameSymbolRequest, SymbolApprovalControl, SymbolCancellation, SymbolError, SymbolErrorCode,
    SymbolTarget,
};
use std::path::PathBuf;
use std::sync::Arc;

/// The only refusal this example re-prepares for: the plan was bound to a
/// mutation epoch that moved before the host approved it. Any other conflict,
/// any other code, and the same wording under a different code must fail the
/// example rather than be retried.
fn is_stale_plan_conflict(error: &SymbolError) -> bool {
    error.code == SymbolErrorCode::RenameConflict
        && error.message == "project identity or mutation epoch changed"
}

#[test]
fn stale_plan_retry_is_narrow() {
    let stale = SymbolError::new(
        SymbolErrorCode::RenameConflict,
        "project identity or mutation epoch changed",
    );
    assert!(is_stale_plan_conflict(&stale));

    // Same code, different reason: not retryable.
    let other_conflict = SymbolError::new(SymbolErrorCode::RenameConflict, "overlapping edit");
    assert!(!is_stale_plan_conflict(&other_conflict));

    // Same wording, different code: not retryable.
    for code in [
        SymbolErrorCode::SourceUnreadable,
        SymbolErrorCode::ComponentMissing,
        SymbolErrorCode::ServerCrashed,
        SymbolErrorCode::RequestTimedOut,
    ] {
        let error = SymbolError::new(code, "project identity or mutation epoch changed");
        assert!(
            !is_stale_plan_conflict(&error),
            "{code:?} must not be retried"
        );
    }
}

/// language, file, definition line, definition column, old name, new name
const FIXTURES: &[(&str, &str, u32, u32, &str, &str)] = &[
    ("go", "main.go", 3, 6, "Greeting", "Renamed"),
    ("typescript", "main.ts", 1, 17, "Greeting", "Renamed"),
    ("python", "main.py", 1, 5, "greeting", "renamed"),
    ("rust", "lib.rs", 1, 8, "greeting", "renamed"),
];

fn fixture_files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("go.mod", "module example.com/f05\n\ngo 1.26.0\n"),
        (
            "main.go",
            "package f05\n\nfunc Greeting(name string) string { return \"Hello \" + name }\n\nfunc Use() string { return Greeting(\"world\") }\n",
        ),
        ("package.json", "{\"name\":\"f05-fixture\",\"private\":true}\n"),
        (
            "tsconfig.json",
            "{\"compilerOptions\":{\"target\":\"ES2020\",\"strict\":true},\"include\":[\"main.ts\"]}\n",
        ),
        (
            "main.ts",
            "export function Greeting(name: string): string { return \"Hello \" + name; }\nexport function Use(): string { return Greeting(\"world\"); }\n",
        ),
        (
            "pyproject.toml",
            "[project]\nname = \"f05-fixture\"\nversion = \"0.1.0\"\n",
        ),
        (
            "main.py",
            "def greeting(name: str) -> str:\n    return \"Hello \" + name\n\n\ndef use() -> str:\n    return greeting(\"world\")\n",
        ),
        (
            // Its own workspace root: the fixture is created inside the flint
            // workspace tree, and cargo refuses to load a package that inherits
            // a workspace it is not a member of. Without this, rust-analyzer
            // degrades to syntactic analysis and rename reports no references.
            "Cargo.toml",
            "[package]\nname = \"f05_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\npath = \"lib.rs\"\n\n[workspace]\n",
        ),
        (
            "lib.rs",
            "pub fn greeting(name: &str) -> String { format!(\"Hello {name}\") }\n\npub fn use_it() -> String { greeting(\"world\") }\n",
        ),
    ]
}

#[tokio::test]
#[ignore = "requires FLINT_RUN_REAL_SEMANTICS=1 and a prepared component state"]
async fn host_supplied_policy_and_approval_govern_a_real_rename() {
    assert_eq!(
        std::env::var("FLINT_RUN_REAL_SEMANTICS").as_deref(),
        Ok("1"),
        "set FLINT_RUN_REAL_SEMANTICS=1 to run the host handoff example"
    );

    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let state = std::env::var_os("FLINT_TEST_SYMBOL_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("target/f05-state"));
    assert!(
        state.is_dir(),
        "prepared component state missing at {}; run the F05 conformance fixture first",
        state.display()
    );

    // A fresh project each run: the rename below is a real mutation.
    let project = repo.join("target/f05-handoff-project");
    std::fs::create_dir_all(&project).unwrap();
    for (path, bytes) in fixture_files() {
        std::fs::write(project.join(path), bytes).unwrap();
    }

    // 1. The harness chooses the policy. TrustedWorkspace = workspace writes,
    //    no network. Nothing here consults operator defaults.
    let policy = HostPolicyConfig::load(PolicyProfile::TrustedWorkspace, None, &project, &state)
        .expect("host policy config");

    let context = open_symbols_context_with_policy(&project, state.clone(), false, None, policy)
        .await
        .expect("open symbols context with host policy");

    // 2. Both allowed and denied behavior are enforced by the supplied policy.
    let allowed = context
        .network_policy
        .evaluate(AuthorizationRequest::FileWrite {
            execution_id: "f05-handoff".into(),
            path: project.join("main.go"),
        })
        .await
        .expect("policy evaluates a workspace write");
    assert!(
        matches!(allowed, PolicyDecision::Allow),
        "harness policy should allow a workspace write: {allowed:?}"
    );

    let denied = context
        .network_policy
        .evaluate(AuthorizationRequest::NetworkConnect {
            execution_id: "f05-handoff".into(),
            url: "https://example.com/".into(),
        })
        .await
        .expect("policy evaluates a network connect");
    assert!(
        matches!(denied, PolicyDecision::Deny { .. }),
        "harness policy must deny public network egress: {denied:?}"
    );
    eprintln!("host policy: workspace write allowed, public network denied");

    // 3. Activate the four servers under that policy.
    let status = context
        .symbols
        .activate(vec![
            flint_symbols::LanguageKey::Go,
            flint_symbols::LanguageKey::TypeScript,
            flint_symbols::LanguageKey::Python,
            flint_symbols::LanguageKey::Rust,
        ])
        .await
        .expect("activate four servers");
    for language in &status.languages {
        assert!(
            language.error.is_none(),
            "activation failed for {:?}: {:?}",
            language.language,
            language.error
        );
    }

    // 4. Prepare and apply a real rename per language, approved by the host.
    for (language, file, line, column, old_name, new_name) in FIXTURES {
        // A plan is bound to the mutation epoch it was prepared against, and the
        // runtime refuses a stale plan rather than writing over a workspace that
        // moved. With four real servers and a live watcher, the previous
        // language's rename can be observed inside this window, so that refusal
        // is expected here. Re-prepare against the current epoch; the rename must
        // still land, and any other refusal still fails the example.
        let mut attempts = 0;
        let commit = loop {
            attempts += 1;
            let request = RenameSymbolRequest {
                target: SymbolTarget::Position {
                    path: PathBuf::from(file),
                    line: *line,
                    column: *column,
                },
                new_name: (*new_name).to_string(),
                preview_only: false,
            };
            request.validate().expect("valid rename request");

            let plan = context
                .symbols
                .prepare_rename(request, SymbolCancellation::new())
                .await
                .unwrap_or_else(|error| panic!("{language} prepare_rename: {error:?}"));
            assert!(
                plan.edit_count >= 1,
                "{language} plan carried no edits: {plan:?}"
            );

            // Nothing is applied until the host approves this exact plan.
            let before = std::fs::read_to_string(project.join(file)).unwrap();
            assert!(
                before.contains(old_name),
                "{language} fixture missing {old_name}"
            );

            let broker = Arc::clone(&context.broker);
            let plan_id = plan.plan_id.clone();
            let responder = tokio::spawn(async move {
                for _ in 0..600 {
                    for pending in broker.pending().await {
                        if pending.plan_id == plan_id {
                            let _ = broker.respond(&pending.approval_id, true).await;
                            return;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            });
            let commit = context.symbols.apply_rename(&plan.plan_id).await;
            responder.abort();
            match commit {
                Ok(commit) => break commit,
                Err(error) if is_stale_plan_conflict(&error) && attempts < 3 => {
                    eprintln!("{language} plan went stale (attempt {attempts}); re-preparing");
                }
                Err(error) => panic!("{language} apply_rename: {error:?}"),
            }
        };

        let after = std::fs::read_to_string(project.join(file)).unwrap();
        assert!(
            after.contains(new_name),
            "{language} rename did not write {new_name}: {after}"
        );
        assert!(
            !after.contains(old_name),
            "{language} rename left {old_name} behind: {after}"
        );
        eprintln!(
            "host-approved rename via {language}: {} file(s), epoch {}",
            commit.files.len(),
            commit.mutation_epoch
        );
    }

    context.symbols.deactivate().await.expect("deactivate");
    eprintln!("host handoff example: policy enforcement + four real renames OK");
}
