//! Find expression parity with the pinned embedded implementation
//! (Code Dweller @ 03a5761 — certificates find-expression 40/40,
//! find-time-window 52/52). Every expectation below reproduces behavior that
//! was differentially proven against GNU findutils 4.10 there; traversal is
//! Flint-sorted and listings are asserted exactly.

use flint_core::ErrorCode;
use flint_runtime::find::{parse_find, FindExpr, FindPredicate};
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Create a Windows directory junction for a fixture.
///
/// `cmd` is resolved through COMSPEC rather than PATH: under the test
/// containment token `cmd` is not on PATH. `/d` disables cmd's Command
/// Processor AutoRun, which here defines `doskey`; doskey is unavailable, and
/// without `/d` cmd exits nonzero even when mklink succeeded. The junction is
/// then verified on disk rather than trusted from an exit status.
fn create_test_junction(link: impl AsRef<str>, target: impl AsRef<str>) {
    let (link, target) = (link.as_ref(), target.as_ref());
    let comspec =
        std::env::var("COMSPEC").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".to_string());
    let output = std::process::Command::new(comspec)
        .args(["/d", "/c", "mklink", "/J", link, target])
        .output()
        .unwrap_or_else(|error| panic!("could not launch cmd to create a test junction: {error}"));
    assert!(
        output.status.success(),
        "could not create test junction {link} -> {target}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    // Verify the fixture itself: a directory junction exists, is a directory,
    // and resolves through to its target.
    let link_path = std::path::Path::new(link);
    assert!(
        link_path.is_dir(),
        "test junction {link} was not created as a directory"
    );
    assert!(
        link_path.join(".").is_dir(),
        "test junction {link} does not resolve through to {target}"
    );
}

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
    for rel in ["vend/z.rs", "sub/c.rs", "sub/deep.txt", "x.rs", "y.toml"] {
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
        .execute(request(
            "find ./vend -prune",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./vend\n"
    );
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
        assert_eq!(
            String::from_utf8(result.stdout.retained).unwrap(),
            "./y.toml\n"
        );
    }
}

#[tokio::test]
async fn parenthesized_groups_override_precedence() {
    // Both paren spellings reach the expression parser: the quoted form the
    // embedded certificates were earned with, and the backslash-escaped form
    // that C03 pinned as ordinary argv characters.
    for script in [
        "find . '(' -name '*.rs' -o -name '*.toml' ')' -type f | sort",
        "find . \\( -name '*.rs' -o -name '*.toml' \\) -type f | sort",
    ] {
        let (workspace, state, host) = seeded_tree().await;
        let result = host
            .runtime()
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(result.stdout.retained).unwrap(),
            "./sub/c.rs\n./vend/z.rs\n./x.rs\n./y.toml\n",
            "{script}"
        );
    }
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
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "pd/r.rs\n"
    );
}

#[tokio::test]
async fn the_default_listing_carries_gnu_path_form() {
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request(
            "find . -maxdepth 1 | sort",
            workspace.path(),
            state.path(),
        ))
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
        .execute(request(
            "find . -name '*.rs' -exec wc -c {} ;",
            workspace.path(),
            state.path(),
        ))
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
        .execute(request(
            "find . -printf '%s\\n'",
            workspace.path(),
            state.path(),
        ))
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
    stamp("future.txt", now + Duration::from_secs(86_400));
    let (host, _state_guard) = host_for(workspace.path()).await;

    // Day tests floor signed age. Minute tests use intervals and exact bounds.
    for (name, expr, expected) in [
        ("fresh.txt", "-mtime 0", true),
        ("fresh.txt", "-mtime +2", false),
        ("old.txt", "-mtime +2", true),
        ("old.txt", "-mtime +3", false),
        ("future.txt", "-mtime 0", false),
        ("future.txt", "-mtime -1", true),
        ("future.txt", "-mtime +0", false),
        ("fresh.txt", "-mmin -1", true),
        ("fresh.txt", "-mmin +0", true),
        ("fresh.txt", "-mmin +1", false),
        ("fresh.txt", "-mmin 0", false),
        ("fresh.txt", "-mmin 1", true),
        ("fresh.txt", "-mmin 2", false),
        ("old.txt", "-mmin +30", true),
        ("future.txt", "-mmin -360", true),
        ("future.txt", "-mmin +360", false),
        ("future.txt", "-mmin 0", false),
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
async fn size_predicates_compare_gnu_rounded_up_units() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    for (name, size) in [
        ("empty", 0),
        ("one", 1),
        ("two", 2),
        ("five", 5),
        ("block", 512),
        ("over-block", 513),
        ("under-kib", 1023),
        ("kib", 1024),
        ("over-kib", 1025),
    ] {
        std::fs::write(workspace.path().join(name), vec![b'x'; size]).unwrap();
    }
    let (host, _state_guard) = host_for(workspace.path()).await;

    for (expr, expected) in [
        ("-size 1c", "./one\n"),
        (
            "-size +1c",
            "./block\n./five\n./kib\n./over-block\n./over-kib\n./two\n./under-kib\n",
        ),
        ("-size -1c", "./empty\n"),
        ("-size 1", "./block\n./five\n./one\n./two\n"),
        ("-size -1", "./empty\n"),
        (
            "-size 1k",
            "./block\n./five\n./kib\n./one\n./over-block\n./two\n./under-kib\n",
        ),
        ("-size 2k", "./over-kib\n"),
    ] {
        let result = host
            .runtime()
            .execute(request(
                &format!("find . -maxdepth 1 -type f {expr} | sort"),
                workspace.path(),
                state.path(),
            ))
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(result.stdout.retained).unwrap(),
            expected,
            "{expr}"
        );
    }
}

#[tokio::test]
async fn find_defaults_to_print_and_preserves_start_path_spelling() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(workspace.path().join("d/sub")).unwrap();
    let (host, _state_guard) = host_for(workspace.path()).await;

    let bare = host
        .runtime()
        .execute(request("find", workspace.path(), state.path()))
        .await
        .unwrap();
    let explicit = host
        .runtime()
        .execute(request("find .", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(bare.shell_exit_code, Some(0), "{bare:?}");
    assert_eq!(bare.stdout.retained, explicit.stdout.retained);

    for (script, expected) in [
        ("find d/ -maxdepth 0", "d/\n"),
        ("find d// -maxdepth 0", "d//\n"),
    ] {
        let result = host
            .runtime()
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(result.stdout.retained).unwrap(),
            expected,
            "{script}"
        );
    }
}

#[cfg(windows)]
#[tokio::test]
async fn find_orders_windows_entries_case_insensitively() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let directory = workspace.path().join("d");
    std::fs::create_dir(&directory).unwrap();
    for name in ["B.TXT", "a.txt", ".hidden", "f"] {
        std::fs::write(directory.join(name), b"x").unwrap();
    }
    let (host, _state_guard) = host_for(workspace.path()).await;
    let result = host
        .runtime()
        .execute(request("find d -type f", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "d/.hidden\nd/a.txt\nd/B.TXT\nd/f\n"
    );
}

#[cfg(windows)]
#[tokio::test]
async fn size_predicates_include_directories_with_zero_reported_size() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let directory = workspace.path().join("d");
    std::fs::create_dir_all(directory.join("sub")).unwrap();
    std::fs::create_dir(directory.join("emptydir")).unwrap();
    for (name, size) in [
        ("a.txt", 5),
        ("empty", 0),
        ("tool.exe", 512),
        ("readonly", 1),
        ("with space", 1025),
        (".hidden", 3),
        ("old.txt", 1024),
        ("future.txt", 513),
        ("recent.txt", 1023),
    ] {
        std::fs::write(directory.join(name), vec![b'x'; size]).unwrap();
    }
    std::fs::write(directory.join("sub/b.txt"), b"xx").unwrap();
    assert_eq!(
        std::fs::metadata(directory.join("emptydir")).unwrap().len(),
        0
    );
    assert!(
        std::fs::metadata(&directory).unwrap().len() > 0,
        "the fixture must expose the Windows directory allocation size"
    );
    let (host, _state_guard) = host_for(workspace.path()).await;
    let result = host
        .runtime()
        .execute(request(
            "find d -maxdepth 1 -size -1 | sort",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "d\nd/empty\nd/emptydir\nd/sub\n"
    );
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

// --- C39: `-newermt` (B-18) and expression/error spellings (D-21) -----------

/// The exact instant `-newermt WALL` resolves to, extracted from the same
/// parse the executor will run. Fixtures stamp files RELATIVE to this
/// instant, mirroring the reference certificate's methodology: `touch -t`
/// there and the parser here both speak the host's local rules, so the
/// comparison stays local-to-local and no absolute UTC offset is trusted.
fn newermt_threshold(wall: &str) -> SystemTime {
    match parse_find(&[".".to_string(), "-newermt".to_string(), wall.to_string()])
        .unwrap()
        .expr
    {
        FindExpr::Predicate(FindPredicate::NewerMt(instant)) => instant,
        other => panic!("expected a -newermt threshold, got {other:?}"),
    }
}

#[tokio::test]
async fn newermt_boundary_is_strict_and_the_listing_stays_ordered() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let threshold = newermt_threshold("2026-08-04 12:00:00");
    for (name, modified) in [
        ("a_before.txt", threshold - Duration::from_secs(1)),
        ("b_exact.txt", threshold),
        ("c_after.txt", threshold + Duration::from_secs(1)),
    ] {
        let path = workspace.path().join(name);
        std::fs::write(&path, b"x").unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(modified).unwrap();
    }
    let (host, _state_guard) = host_for(workspace.path()).await;

    // STRICTLY newer: the exact threshold second is not selected. No `sort`
    // in the pipeline -- traversal order is part of the pinned contract.
    let result = host
        .runtime()
        .execute(request(
            "find . -maxdepth 1 -newermt '2026-08-04 12:00:00'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        ".\n./c_after.txt\n"
    );

    // Date-only means local midnight of that day: every file stamped that
    // afternoon is strictly newer than midnight.
    let result = host
        .runtime()
        .execute(request(
            "find . -maxdepth 1 -type f -newermt 2026-08-04",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./a_before.txt\n./b_exact.txt\n./c_after.txt\n"
    );
}

#[tokio::test]
async fn newermt_composes_with_negation_groups_and_windows() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let threshold = newermt_threshold("2026-08-04 12:00:00");
    for (name, modified) in [
        ("old.txt", threshold - Duration::from_secs(60)),
        ("new.txt", threshold + Duration::from_secs(60)),
    ] {
        let path = workspace.path().join(name);
        std::fs::write(&path, b"x").unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(modified).unwrap();
    }
    let (host, _state_guard) = host_for(workspace.path()).await;

    // Negation flips the window.
    let result = host
        .runtime()
        .execute(request(
            "find . -maxdepth 1 -name '*.txt' ! -newermt '2026-08-04 12:00:00'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./old.txt\n"
    );

    // A group alternation composes with the time test.
    let result = host
        .runtime()
        .execute(request(
            "find . -maxdepth 1 '(' -name 'o*' -o -name 'n*' ')' -newermt '2026-08-04 12:00:00'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./new.txt\n"
    );

    // Two -newermt spellings bound one window (the observed census shape).
    let result = host
        .runtime()
        .execute(request(
            "find . -maxdepth 1 -name '*.txt' -newermt '2026-08-04 00:00' ! -newermt '2026-08-04 13:00'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(result.stdout.retained).unwrap(),
        "./new.txt\n./old.txt\n"
    );
}

#[tokio::test]
async fn newermt_refuses_before_traversal_with_no_partial_listing() {
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request(
            "find . -newermt garbage -name '*.rs'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    let error = result.runtime_error.as_ref().expect("parse refusal");
    assert_eq!(error.code, ErrorCode::ExecutionFailed);
    assert!(
        error.message.contains("cannot interpret 'garbage'"),
        "{error:?}"
    );
    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    // The whole argv is one parse: nothing was traversed, nothing printed.
    assert!(result.stdout.retained.is_empty(), "{result:?}");
}

#[tokio::test]
async fn find_error_spellings_carry_the_reference_classes() {
    let (workspace, state, host) = seeded_tree().await;
    for (script, expected_code, expected_fragment) in [
        (
            "find . -name",
            ErrorCode::ExecutionFailed,
            "missing argument to '-name'",
        ),
        (
            "find . -mtime x",
            ErrorCode::ExecutionFailed,
            "invalid -mtime value x",
        ),
        (
            "find . -mmin x",
            ErrorCode::ExecutionFailed,
            "invalid -mmin value x",
        ),
        (
            "find . -size x",
            ErrorCode::ExecutionFailed,
            "invalid -size value x",
        ),
        (
            "find . -type q",
            ErrorCode::UnsupportedConstruct,
            "find -type supports f and d only, got q",
        ),
        (
            "find . -size 10Z",
            ErrorCode::UnsupportedConstruct,
            "find -size unit Z is not supported",
        ),
        (
            "find . -lname x",
            ErrorCode::UnsupportedConstruct,
            "find does not support -lname",
        ),
        (
            "find . -name a b",
            ErrorCode::UnsupportedConstruct,
            "paths must precede expression: 'b'",
        ),
        (
            "find . -name a ')'",
            ErrorCode::UnsupportedConstruct,
            "unexpected argument ')' after the expression",
        ),
    ] {
        let result = host
            .runtime()
            .execute(request(script, workspace.path(), state.path()))
            .await
            .unwrap();
        let error = result
            .runtime_error
            .as_ref()
            .unwrap_or_else(|| panic!("{script} produced no error"));
        assert_eq!(error.code, expected_code, "{script}");
        assert!(
            error.message.contains(expected_fragment),
            "{script} -> {error:?}"
        );
        assert_eq!(result.outcome, ExecutionOutcome::Failed, "{script}");
    }
    // The unknown-predicate diagnostic names the full owned surface,
    // including the -newermt this batch added.
    let result = host
        .runtime()
        .execute(request("find . -lname x", workspace.path(), state.path()))
        .await
        .unwrap();
    let message = result.runtime_error.as_ref().unwrap().message.clone();
    assert!(message.contains("-newermt"), "{message}");
    assert!(
        message.contains("(pipe into xargs instead of -exec)"),
        "{message}"
    );
}

#[tokio::test]
async fn find_policy_and_formatting_refusals_carry_the_reference_steers() {
    let (workspace, state, host) = seeded_tree().await;
    let exec = host
        .runtime()
        .execute(request(
            "find . -name '*.rs' -exec wc -c {} ;",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    let error = exec.runtime_error.as_ref().expect("policy refusal");
    assert_eq!(error.code, ErrorCode::PolicyDenied);
    assert!(error.message.contains("only enumerates"), "{error:?}");
    assert!(
        !error.message.contains("pipe into"),
        "the guidance lives in the steer, not the message: {error:?}"
    );
    // A builtin policy refusal surfaces as a Failed execution, not a command
    // status.
    assert_eq!(exec.outcome, ExecutionOutcome::Failed);
    let steer = error.steer.as_ref().expect("policy steer");
    assert_eq!(steer.kind, "policy");
    assert_eq!(
        steer.details.get("use").map(String::as_str),
        Some("a pipe into xargs")
    );
    assert!(steer
        .details
        .get("example")
        .is_some_and(|example| example.contains("xargs")));

    let printf = host
        .runtime()
        .execute(request(
            "find . -printf '%s\\n'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    let error = printf.runtime_error.as_ref().expect("formatting refusal");
    assert_eq!(error.code, ErrorCode::UnsupportedConstruct);
    assert!(error.message.contains("deferred"), "{error:?}");
    let steer = error.steer.as_ref().expect("formatting steer");
    assert_eq!(steer.kind, "formatting");
    assert!(steer
        .details
        .get("use")
        .is_some_and(|use_instead| use_instead.contains("ls -l")));
}

#[tokio::test]
async fn find_continues_other_starts_after_ordinary_operand_errors() {
    let (workspace, state, host) = seeded_tree().await;
    let result = host
        .runtime()
        .execute(request(
            "find does-not-exist x.rs/child sub -name '*.rs'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(1));
    assert_eq!(result.stdout.retained, b"sub/c.rs\n");
    assert_eq!(
        result.stderr.retained,
        b"find: 'does-not-exist': No such file or directory\nfind: 'x.rs/child': Not a directory\n"
    );
}

/// The C12-inherited traversal posture find must keep: a junction child that
/// resolves outside the workspace fails the walk closed, and no outside name
/// is ever emitted. Under the C36 model the walk refuses the undeclared
/// out-of-root read as IoDenied (the reference host's policy grants only
/// declared operand effects). Reopening traversal through junctions belongs
/// to the recursive-traversal batch (C54), not to find expression work.
#[cfg(windows)]
#[tokio::test]
async fn an_outside_junction_child_fails_the_find_walk_closed() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), b"outside").unwrap();
    std::fs::write(workspace.path().join("kept.txt"), b"kept").unwrap();
    // Build with per-component joins: a mixed-separator single join breaks mklink.
    let junction = workspace.path().join("Escape");
    let junction_arg = junction.to_string_lossy().into_owned();
    let outside_arg = outside.path().to_string_lossy().into_owned();
    create_test_junction(junction_arg, outside_arg);

    let (host, _state_guard) = host_for(workspace.path()).await;
    let result = host
        .runtime()
        .execute(request(
            "find . -name '*.txt'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    let rendered = String::from_utf8_lossy(&result.stdout.retained).to_string();
    assert!(
        !rendered.contains("secret") && !rendered.contains("outside"),
        "outside bytes leaked into the listing: {rendered:?}"
    );
    let error = result.runtime_error.as_ref().expect("fail-closed refusal");
    assert_eq!(error.code, ErrorCode::IoDenied, "{error:?}");
    // The walk refusal surfaces as a Denied outcome (the builtin maps the
    // undeclared-effect refusal through its plan-error path).
    assert_eq!(result.outcome, ExecutionOutcome::Denied);
}

#[tokio::test]
async fn p206_find_output_is_native_byte_exact_and_only_emits_on_the_taken_branch() {
    let (workspace, state, host) = seeded_tree().await;
    let p = workspace.path().join("sub").join("name space");
    std::fs::write(&p, b"three").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::new(1_009_843_200, 123_456_700))
        .unwrap();
    let future = workspace.path().join("future");
    std::fs::write(&future, b"x").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&future)
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(86_400))
        .unwrap();
    for (cmd, want) in [
        (
            "find 'sub/name space' future -newermt '1 hour ago' -print0",
            "future\0",
        ),
        ("find 'sub/name space' future -newermt '1 hour'", "future\n"),
        ("find 'sub/name space' -print0", "sub/name space\0"),
        (
            r"find sub -name 'name space' -printf '%f\n'",
            "name space\n",
        ),
        (
            r"find sub -name 'name space' -printf '%s\t%p\n'",
            "5\tsub/name space\n",
        ),
        (
            r"find sub -name 'name space' -printf '%T@ %p\n'",
            "1009843200.1234567000 sub/name space\n",
        ),
        ("find sub -name nope -print0 -o -type f", ""),
        ("find sub -name sub -prune -o -print0", ""),
    ] {
        let result = host
            .runtime()
            .execute(request(cmd, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Completed, "{cmd}");
        assert_eq!(result.stdout.retained, want.as_bytes(), "{cmd}");
    }
}

#[cfg(windows)]
#[tokio::test]
async fn p206_find_reparse_size_is_not_reported_as_zero_or_target_size() {
    let (workspace, state, host) = seeded_tree().await;
    let link = workspace.path().join("alias");
    let target = workspace.path().join("sub");
    create_test_junction(link.to_str().unwrap(), target.to_str().unwrap());
    let r = host
        .runtime()
        .execute(request(
            r"find alias -maxdepth 0 -printf '%s\t%p\n'",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    assert!(r.stdout.retained.is_empty());
    assert!(r
        .runtime_error
        .as_ref()
        .is_some_and(|e| e.code == ErrorCode::ExecutionFailed));
}
