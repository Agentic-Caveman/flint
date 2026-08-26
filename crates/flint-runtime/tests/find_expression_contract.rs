//! Find expression parity with the pinned embedded implementation
//! (Code Dweller @ 03a5761 — certificates find-expression 40/40,
//! find-time-window 52/52). Every expectation below reproduces behavior that
//! was differentially proven against GNU findutils 4.10 there; traversal is
//! Flint-sorted and listings are asserted exactly.

use flint_runtime::{ExecutionRequest, ExecutionLimits, ExecutionOutcome, LocalHost, LocalHostOptions};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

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

async fn host_for(workspace: &Path) -> (LocalHost, tempfile::TempDir) {
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    // The state directory must OUTLIVE the host: the evidence sink appends
    // into it on every execution.
    (host, state)
}

/// The standard tree: two prunable directories and a nested one.
async fn seeded_tree() -> (tempfile::TempDir, tempfile::TempDir, LocalHost) {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    for rel in [
        "vend/z.rs",
        "sub/c.rs",
        "sub/deep.txt",
        "x.rs",
        "y.toml",
    ] {
        let path = workspace.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"").unwrap();
    }
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    (workspace, state, host)
}

#[tokio::test]
async fn or_alternation_implicitly_prints_the_whole_expression() {
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request(
            "find . -name '*.rs' -o -name '*.toml' | sort",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./sub/c.rs\n./vend/z.rs\n./x.rs\n./y.toml\n"
    );
}

#[tokio::test]
async fn and_binds_tighter_than_or() {
    // The precedence trap: the right OR branch carries NO type test, so
    // vend/z.rs matches the LEFT side and y.toml the right.
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request(
            "find . -type f -name '*.rs' -o -name '*.toml' | sort",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./sub/c.rs\n./vend/z.rs\n./x.rs\n./y.toml\n"
    );
}

#[tokio::test]
async fn negation_has_both_spellings_over_files_only() {
    for spelling in ["!", "-not"] {
        let (workspace, state, host) = seeded_tree().await;
        let result = host
            .runtime()
            .execute(request(
                &format!("find . -type f {spelling} -name '*.rs' | sort"),
                workspace.path(),
                state.path(),
            ))
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(result.stdout.retained).unwrap(),
            "./sub/deep.txt\n./y.toml\n"
        );
    }
}

#[tokio::test]
async fn the_prune_idiom_suppresses_the_directory_and_its_descent() {
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request(
            "find . -path ./vend -prune -o -type f -print | sort",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./sub/c.rs\n./sub/deep.txt\n./x.rs\n./y.toml\n"
    );
}

#[tokio::test]
async fn a_prune_at_the_start_point_still_prints_it_once() {
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request("find ./vend -prune", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(String::from_utf8(result.stdout.retained).unwrap(), "./vend\n");
}

#[tokio::test]
async fn explicit_and_spellings_join_like_juxtaposition() {
    for op in ["-a", "-and"] {
        let (workspace, state, host) = seeded_tree().await;
        let result = host
            .runtime()
            .execute(request(
                &format!("find . -name '*.toml' {op} -type f | sort"),
                workspace.path(),
                state.path(),
            ))
            .await
            .unwrap();
        assert_eq!(String::from_utf8(result.stdout.retained).unwrap(), "./y.toml\n");
    }
}

#[tokio::test]
async fn parenthesized_groups_override_precedence() {
    // Quoted parens — the spelling the embedded certificates were earned
    // with. The backslash-escaped spelling `\( … \)` is a separate lexer
    // parity item (flint-core's escape-consumed set does not yet include
    // parentheses); see docs/parity-map.md.
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request(
            "find . '(' -name '*.rs' -o -name '*.toml' ')' -type f | sort",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./sub/c.rs\n./vend/z.rs\n./x.rs\n./y.toml\n"
    );
}

#[tokio::test]
async fn print_placement_is_semantics_not_decoration() {
    // An action inside ONE branch prints only where that branch is reached;
    // the other branch still selects silently.
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("pd")).unwrap();
    std::fs::write(workspace.path().join("pd/r.rs"), b"").unwrap();
    std::fs::write(workspace.path().join("pd/t.toml"), b"").unwrap();
    let (host, _state_guard) = host_for(workspace.path()).await;
    let result = host
        .runtime()
        .execute(request(
            "find pd -type f -name '*.rs' -print -o -type f -name '*.toml'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(String::from_utf8(result.stdout.retained).unwrap(), "pd/r.rs\n");
}

#[tokio::test]
async fn the_default_listing_carries_gnu_path_form() {
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request("find . -maxdepth 1 | sort", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        ".\n./sub\n./vend\n./x.rs\n./y.toml\n"
    );
}

#[tokio::test]
async fn execution_predicates_stay_policy_denied_and_printf_deferred() {
    let (workspace, state, host) = seeded_tree().await;
    // Standalone wraps builtin refusals as a Failed outcome carrying the
    // error, rather than failing the execution future.
    let exec = host
        .runtime()
        .execute(request("find . -name '*.rs' -exec wc -c {} ;", workspace.path(), state.path()))
        .await
        .unwrap();
    assert!(
        exec.runtime_error
            .as_ref()
            .map(|error| error.to_string().contains("only enumerates"))
            .unwrap_or(false),
        "{exec:?}"
    );
    let printf = host
        .runtime()
        .execute(request("find . -printf '%s\\n'", workspace.path(), state.path()))
        .await
        .unwrap();
    assert!(
        printf
            .runtime_error
            .as_ref()
            .map(|error| error.to_string().contains("deferred"))
            .unwrap_or(false),
        "{printf:?}"
    );
}

#[tokio::test]
async fn time_windows_follow_the_pinned_reference_arithmetic() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let now = SystemTime::now();
    let stamp = |name: &str, modified: SystemTime| {
        let path = workspace.path().join(name);
        std::fs::write(&path, b"x").unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(modified).unwrap();
    };
    stamp("old.txt", now - Duration::from_secs(3 * 86_400 + 3_600));
    stamp("fresh.txt", now - Duration::from_secs(30));
    let (host, _state_guard) = host_for(workspace.path()).await;

    // Days truncate FIRST: 3d+1h is 3 whole days. Minutes compare elapsed
    // time at full precision (pinned reference arithmetic).
    for (name, expr, expected) in [
        ("fresh.txt", "-mtime +2", false),
        ("old.txt", "-mtime +2", true),
        ("old.txt", "-mtime +3", false),
        ("fresh.txt", "-mmin -1", true),
        ("fresh.txt", "-mmin +0", true), // any positive elapsed time exceeds 0 minutes
        ("fresh.txt", "-mmin +1", false),
        ("fresh.txt", "-mmin 1", true), // bare n = the whole-minute window ending at n
        ("fresh.txt", "-mmin 2", false),
        ("old.txt", "-mmin +30", true),
    ] {
        let result = host
            .runtime()
            .execute(request(
                &format!("find . -maxdepth 1 -name {name} {expr}"),
                workspace.path(),
                state.path(),
            ))
            .await
            .unwrap();
        let got = String::from_utf8(result.stdout.retained).unwrap();
        assert_eq!(
            got.trim_end().split('\n').count() > 0 && got.contains(name),
            expected,
            "{name} {expr} -> {got:?}"
        );
    }
}

#[tokio::test]
async fn late_global_maxdepth_applies_with_last_occurrence_winning() {
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request(
            "find . -maxdepth 2 -name '*.rs' -o -maxdepth 1 -name '*.toml' | sort",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    // -maxdepth is global wherever it appears and the LAST one wins: depth 1
    // admits both top-level matches (the left branch's *.rs AND the right
    // branch's *.toml); nothing nested survives.
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./x.rs\n./y.toml\n"
    );
}

#[tokio::test]
async fn multiple_start_points_compose_under_one_expression() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("a")).unwrap();
    std::fs::create_dir_all(workspace.path().join("b")).unwrap();
    std::fs::write(workspace.path().join("a/f.json"), b"").unwrap();
    std::fs::write(workspace.path().join("b/g.json"), b"").unwrap();
    std::fs::write(workspace.path().join("h.yaml"), b"").unwrap();
    let (host, _state_guard) = host_for(workspace.path()).await;
    let result = host
        .runtime()
        .execute(request(
            "find a b -name '*.json' -o -path b -prune | sort",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    // Explicit non-dot start points print in their own written form (GNU
    // prints `a/f.json`, not `./a/f.json`); the pruned directory itself is
    // printed once by the implicit print and never descended.
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "a/f.json\nb\n"
    );
}
