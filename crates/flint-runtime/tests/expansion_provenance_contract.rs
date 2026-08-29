use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

fn request(
    script: &str,
    cwd: &Path,
    state: &Path,
    environment: BTreeMap<String, String>,
) -> ExecutionRequest {
    ExecutionRequest {
        script: script.into(),
        cwd: cwd.into(),
        state_root: state.into(),
        environment,
        limits: ExecutionLimits {
            timeout: Duration::from_secs(2),
            ..ExecutionLimits::default()
        },
        correlation: BTreeMap::new(),
    }
}

#[tokio::test]
async fn c04_glob_provenance_is_per_character() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    for name in ["aa", "ab", "alpha.txt", "beta.txt", "pre-alpha.txt", "literal-star.txt", "other.bin"] {
        std::fs::write(workspace.path().join(name), name).unwrap();
    }
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let environment = BTreeMap::from([
        (String::from("X"), String::from("a")),
        (String::from("G"), String::from("*.txt")),
        (String::from("STAR"), String::from("*")),
    ]);
    let cases = [
        ("$G", "<alpha.txt>\n<beta.txt>\n<literal-star.txt>\n<pre-alpha.txt>\n"),
        ("\"$G\"", "<*.txt>\n"),
        ("pre$G", "<pre-alpha.txt>\n"),
        ("\"pre-\"$G", "<pre-alpha.txt>\n"),
        ("$STAR\".txt\"", "<alpha.txt>\n<beta.txt>\n<literal-star.txt>\n<pre-alpha.txt>\n"),
        ("$STAR\"literal*\"", "<*literal*>\n"),
        ("\"literal*\"$STAR", "<literal**>\n"),
        ("'literal*'$STAR", "<literal**>\n"),
        ("\\*$G", "<**.txt>\n"),
        ("$G\\*", "<*.txt*>\n"),
        ("$X?", "<aa>\n<ab>\n"),
        ("\"$X\"*", "<aa>\n<ab>\n<alpha.txt>\n"),
        ("$X\"*\"", "<a*>\n"),
        ("\"$X*\"", "<a*>\n"),
        ("\"$X\"[ab]", "<aa>\n<ab>\n"),
        ("$(printf '*.txt')", "<alpha.txt>\n<beta.txt>\n<literal-star.txt>\n<pre-alpha.txt>\n"),
        ("\"pre-\"$(printf '*.txt')", "<pre-alpha.txt>\n"),
    ];
    for (word, expected) in cases {
        let result = host
            .runtime()
            .execute(request(
                &format!("printf '<%s>\\n' {word}"),
                workspace.path(),
                state.path(),
                environment.clone(),
            ))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Completed, "word={word}");
        assert_eq!(result.stdout.retained, expected.as_bytes(), "word={word}");
    }
}
