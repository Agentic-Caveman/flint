use flint_core::{check, ErrorCode};
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
enum SnapshotEntry {
    Directory,
    File(Vec<u8>),
    Symlink(PathBuf),
}

#[derive(Debug, PartialEq, Eq)]
struct ReferenceObservation {
    exit_code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    workspace: BTreeMap<String, SnapshotEntry>,
}

#[derive(Debug)]
struct FlintObservation {
    outcome: ExecutionOutcome,
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    runtime_error: Option<flint_core::FlintError>,
    workspace: BTreeMap<String, SnapshotEntry>,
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

fn git_bash() -> Result<PathBuf, String> {
    // An explicitly configured reference is authoritative. Never fall back to
    // another Bash installation when the requested executable is missing.
    if let Some(path) = std::env::var_os("FLINT_GIT_BASH") {
        let path = PathBuf::from(path);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(format!(
                "FLINT_GIT_BASH does not point to a file: {}",
                path.display()
            ))
        };
    }

    if cfg!(windows) {
        let roots = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)", "LOCALAPPDATA"];
        for root in roots.into_iter().filter_map(std::env::var_os).map(PathBuf::from) {
            for relative in [
                PathBuf::from("Git").join("bin").join("bash.exe"),
                PathBuf::from("Git").join("usr").join("bin").join("bash.exe"),
            ] {
                let path = root.join(relative);
                if path.is_file() {
                    return Ok(path);
                }
            }
        }

        Command::new("where.exe")
            .arg("bash.exe")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| {
                String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .map(PathBuf::from)
                    .find(|path| path.is_file())
            })
            .ok_or_else(|| {
                "Bash reference unavailable: install Git for Windows or set FLINT_GIT_BASH to bash.exe"
                    .to_string()
            })
    } else {
        Ok(PathBuf::from("bash"))
    }
}

fn check_bash_reference(bash: &Path) -> Result<(), String> {
    // Check that it executes Bash syntax, not just that the path exists or a
    // process can be spawned. This must succeed before the audit can pass.
    let output = Command::new(&bash)
        .args([
            "--noprofile",
            "--norc",
            "-c",
            "printf '%s' FLINT_BASH_REFERENCE_READY",
        ])
        .output()
        .map_err(|error| format!("cannot execute Bash reference {}: {error}", bash.display()))?;
    if !output.status.success() || output.stdout != b"FLINT_BASH_REFERENCE_READY" {
        return Err(format!(
            "Bash reference {} failed its execution check (exit status: {})",
            bash.display(),
            output.status
        ));
    }
    Ok(())
}

fn require_bash_reference() -> Result<PathBuf, String> {
    let bash = git_bash()?;
    check_bash_reference(&bash)?;
    Ok(bash)
}

#[test]
fn missing_bash_reference_fails_instead_of_skipping() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("bash-does-not-exist");
    let error = check_bash_reference(&missing).expect_err("unavailable Bash must be an error");
    assert!(error.contains("cannot execute Bash reference"));
}

#[test]
fn existing_file_that_is_not_bash_fails_instead_of_skipping() {
    let temp = tempfile::tempdir().unwrap();
    let fake = temp.path().join("not-really-bash.exe");
    std::fs::write(&fake, b"this is not a Bash executable").unwrap();
    let error = check_bash_reference(&fake).expect_err("invalid Bash must be an error");
    assert!(
        error.contains("cannot execute Bash reference")
            || error.contains("failed its execution check")
    );
}

fn snapshot(root: &Path) -> BTreeMap<String, SnapshotEntry> {
    fn visit(root: &Path, current: &Path, entries: &mut BTreeMap<String, SnapshotEntry>) {
        let mut children = std::fs::read_dir(current)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        children.sort();
        for path in children {
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.file_type().is_symlink() {
                entries.insert(
                    relative,
                    SnapshotEntry::Symlink(std::fs::read_link(&path).unwrap()),
                );
            } else if metadata.is_dir() {
                entries.insert(relative.clone(), SnapshotEntry::Directory);
                visit(root, &path, entries);
            } else if metadata.is_file() {
                entries.insert(relative, SnapshotEntry::File(std::fs::read(&path).unwrap()));
            }
        }
    }

    let mut entries = BTreeMap::new();
    visit(root, root, &mut entries);
    entries
}

fn run_reference(bash: &Path, script: &str, workspace: &Path) -> ReferenceObservation {
    let output = Command::new(bash)
        .args(["--noprofile", "--norc", "-c", script])
        .current_dir(workspace)
        .output()
        .unwrap();
    ReferenceObservation {
        exit_code: output.status.code().unwrap_or(1),
        stdout: output.stdout,
        stderr: output.stderr,
        workspace: snapshot(workspace),
    }
}

async fn run_flint(script: &str, workspace: &Path, state: &Path) -> FlintObservation {
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.into(),
        state_root: state.into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let result = host
        .runtime()
        .execute(request(script, workspace, state))
        .await
        .unwrap();
    FlintObservation {
        outcome: result.outcome,
        exit_code: result.shell_exit_code,
        stdout: result.stdout.retained,
        stderr: result.stderr.retained,
        runtime_error: result.runtime_error,
        workspace: snapshot(workspace),
    }
}

fn byte_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn mismatch_categories(flint: &FlintObservation, bash: &ReferenceObservation) -> Vec<&'static str> {
    let mut categories = Vec::new();
    if flint.exit_code != Some(bash.exit_code) {
        categories.push("exit_status");
    }
    if flint.stdout != bash.stdout {
        categories.push("stdout");
    }
    if flint.stderr != bash.stderr {
        categories.push("stderr");
    }
    if flint.workspace != bash.workspace {
        categories.push("filesystem");
    }
    categories
}

fn is_refusal(error: &flint_core::FlintError) -> bool {
    matches!(
        error.code,
        ErrorCode::UnsupportedConstruct
            | ErrorCode::UnsupportedOption
            | ErrorCode::CapabilityRequired
            | ErrorCode::CapabilityUnknown
            | ErrorCode::PolicyDenied
            | ErrorCode::ApprovalRequired
            | ErrorCode::NetworkDenied
            | ErrorCode::SecretEgressDenied
            | ErrorCode::ParseError
    )
}

fn false_success_layer(id: &str) -> &'static str {
    match id {
        "quote-dollar-in-single" | "arithmetic-precedence" | "awk-field" | "awk-separator" => {
            "expansion"
        }
        "pipeline-wc" | "find-name" | "find-type-dir" | "ls-sorted" => "builtin",
        _ => "other",
    }
}

fn false_success_severity(id: &str) -> &'static str {
    match id {
        "quote-dollar-in-single" | "arithmetic-precedence" | "awk-field" | "awk-separator" => {
            "high"
        }
        "pipeline-wc" | "find-name" | "find-type-dir" | "ls-sorted" => "medium",
        _ => "medium",
    }
}

#[tokio::test]
#[ignore = "manual Bash differential audit; intentionally measures compatibility outcomes"]
async fn real_corpus_false_success_audit() {
    let bash = require_bash_reference()
        .unwrap_or_else(|error| panic!("Bash differential audit cannot run: {error}"));

    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../../corpus/fixtures/cases-v1.json")).unwrap();
    let mut pass = 0usize;
    let mut honest_refusal = 0usize;
    let mut false_acceptance = 0usize;
    let mut false_execution_success = 0usize;
    let mut non_replayable = 0usize;
    let mut documented_divergence = 0usize;
    let mut findings = Vec::new();

    for case in &cases {
        if let Some(divergence) = case.get("divergence") {
            documented_divergence += 1;
            findings.push(json!({
                "id": case["id"],
                "source": "curated_oracle",
                "classification": "DOCUMENTED_DIVERGENCE",
                "families": case["families"],
                "divergence": divergence,
                "boundary": "only an explicit fixture divergence field exempts a case from Bash-equivalence grading",
            }));
            continue;
        }
        let id = case["id"].as_str().unwrap();
        let script = case["command"].as_str().unwrap();
        let families = case["families"].clone();

        let parsed = match check(script) {
            Ok(parsed) => parsed,
            Err(error) => {
                honest_refusal += 1;
                findings.push(json!({
                    "id": id,
                    "source": "curated_oracle",
                    "classification": "HONEST_REFUSAL",
                    "families": families,
                    "layer": "lexer_parser_or_foundation_validation",
                    "flintError": error,
                }));
                continue;
            }
        };
        drop(parsed);

        let bash_workspace = tempfile::tempdir().unwrap();
        let flint_workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let bash_observation = run_reference(&bash, script, bash_workspace.path());
        let flint_observation = run_flint(script, flint_workspace.path(), state.path()).await;

        if flint_observation.outcome != ExecutionOutcome::Completed {
            let error = flint_observation.runtime_error.as_ref();
            if error.is_some_and(is_refusal) {
                honest_refusal += 1;
                findings.push(json!({
                    "id": id,
                    "source": "curated_oracle",
                    "classification": "HONEST_REFUSAL",
                    "families": families,
                    "layer": "builtin_or_external_capability",
                    "flintOutcome": format!("{:?}", flint_observation.outcome),
                    "flintError": error,
                    "bashExit": bash_observation.exit_code,
                }));
            } else {
                false_acceptance += 1;
                findings.push(json!({
                    "id": id,
                    "source": "curated_oracle",
                    "classification": "FALSE_ACCEPTANCE",
                    "families": families,
                    "layer": false_success_layer(id),
                    "severity": false_success_severity(id),
                    "mismatch": ["runtime_outcome"],
                    "sanitizedExample": script,
                    "flint": {
                        "outcome": format!("{:?}", flint_observation.outcome),
                        "exit": flint_observation.exit_code,
                        "runtimeError": error,
                        "stdout": byte_text(&flint_observation.stdout),
                        "stderr": byte_text(&flint_observation.stderr),
                    },
                    "bash": {
                        "exit": bash_observation.exit_code,
                        "stdout": byte_text(&bash_observation.stdout),
                        "stderr": byte_text(&bash_observation.stderr),
                    },
                    "existingTestCoverage": false,
                }));
            }
            continue;
        }

        let categories = mismatch_categories(&flint_observation, &bash_observation);
        if categories.is_empty() {
            pass += 1;
        } else {
            // A byte-for-byte filesystem mismatch is only useful evidence if the
            // reference shell reproduces its own result. Archive formats, for
            // example, may embed wall-clock metadata even when the extracted
            // filesystem and command output are semantically equivalent.
            if categories.contains(&"filesystem") {
                std::thread::sleep(std::time::Duration::from_millis(1100));
                let replay_workspace = tempfile::tempdir().unwrap();
                let replay = run_reference(&bash, script, replay_workspace.path());
                if replay != bash_observation {
                    non_replayable += 1;
                    findings.push(json!({
                        "id": id,
                        "source": "curated_oracle",
                        "classification": "NON_REPLAYABLE",
                        "families": families,
                        "reason": "reference filesystem result is not deterministic across isolated replays",
                        "candidateMismatch": categories,
                    }));
                    continue;
                }
            }
            false_execution_success += 1;
            findings.push(json!({
                "id": id,
                "source": "curated_oracle",
                "classification": "FALSE_EXECUTION_SUCCESS",
                "families": families,
                "layer": false_success_layer(id),
                "severity": false_success_severity(id),
                "mismatch": categories,
                "sanitizedExample": script,
                "flint": {
                    "exit": flint_observation.exit_code,
                    "stdout": byte_text(&flint_observation.stdout),
                    "stderr": byte_text(&flint_observation.stderr),
                },
                "bash": {
                    "exit": bash_observation.exit_code,
                    "stdout": byte_text(&bash_observation.stdout),
                    "stderr": byte_text(&bash_observation.stderr),
                },
                "existingTestCoverage": false,
            }));
        }
    }

    // Mandatory control from observed SWE-bench demand. This is a safe inert
    // projection of the real `diff <(...) <(...)` shape; no historical raw
    // command or repository data is executed.
    let process_substitution = "diff <(printf a) <(printf b)";
    let parsed = check(process_substitution).expect(
        "known control must demonstrate the current false acceptance rather than a refusal",
    );
    let command = &parsed.lists[0].first.commands[0];
    assert_eq!(
        command
            .words
            .iter()
            .map(|word| word.raw.as_str())
            .collect::<Vec<_>>(),
        vec!["diff", "a)", "b)"],
        "audit control must catch the currently wrong process-substitution AST"
    );
    assert_eq!(command.redirections.len(), 2);
    assert_eq!(command.redirections[0].target.raw, "(printf");
    assert_eq!(command.redirections[1].target.raw, "(printf");

    let bash_workspace = tempfile::tempdir().unwrap();
    let flint_workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let bash_observation = run_reference(&bash, process_substitution, bash_workspace.path());
    let flint_observation =
        run_flint(process_substitution, flint_workspace.path(), state.path()).await;
    false_acceptance += 1;
    findings.push(json!({
        "id": "swebench-process-substitution-control",
        "source": "swebench",
        "classification": "FALSE_ACCEPTANCE",
        "families": ["processSubstitution", "redirection"],
        "layer": "lexer_parser",
        "severity": "critical",
        "mismatch": ["false_acceptance", "wrong_ast"],
        "sanitizedExample": process_substitution,
        "flint": {
            "outcome": format!("{:?}", flint_observation.outcome),
            "exit": flint_observation.exit_code,
            "runtimeError": flint_observation.runtime_error,
            "stdout": byte_text(&flint_observation.stdout),
            "stderr": byte_text(&flint_observation.stderr),
        },
        "bash": {
            "exit": bash_observation.exit_code,
            "stdout": byte_text(&bash_observation.stdout),
            "stderr": byte_text(&bash_observation.stderr),
        },
        "existingTestCoverage": false,
    }));

    let safely_replayed = pass + honest_refusal + false_acceptance + false_execution_success;
    let completed_replays = pass + false_execution_success;
    let audited = safely_replayed + non_replayable + documented_divergence;
    let mut false_result_register = findings
        .iter()
        .filter(|finding| {
            finding["classification"] == "FALSE_ACCEPTANCE"
                || finding["classification"] == "FALSE_EXECUTION_SUCCESS"
        })
        .cloned()
        .collect::<Vec<_>>();
    false_result_register.sort_by_key(|finding| match finding["severity"].as_str() {
        Some("critical") => 0,
        Some("high") => 1,
        Some("medium") => 2,
        Some("low") => 3,
        _ => 4,
    });
    let report = json!({
        "bash": bash.display().to_string(),
        "fixtureCases": cases.len(),
        "documentedDivergenceBoundary": "only cases with an explicit divergence field are exempt from Bash-equivalence grading",
        "audited": audited,
        "safelyReplayed": safely_replayed,
        "completedReplays": completed_replays,
        "counts": {
            "PASS": pass,
            "HONEST_REFUSAL": honest_refusal,
            "FALSE_ACCEPTANCE": false_acceptance,
            "FALSE_EXECUTION_SUCCESS": false_execution_success,
            "NON_REPLAYABLE": non_replayable,
            "DOCUMENTED_DIVERGENCE": documented_divergence,
        },
        "falseAcceptanceRate": false_acceptance as f64 / safely_replayed as f64,
        "falseAcceptanceRateDenominator": safely_replayed,
        "silentSemanticCorruptionRate": false_execution_success as f64 / completed_replays as f64,
        "silentSemanticCorruptionRateDenominator": completed_replays,
        "silentSemanticCorruptionRateAcrossSafelyReplayed": false_execution_success as f64 / safely_replayed as f64,
        "falseResults": false_result_register,
        "findings": findings,
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());

    assert_eq!(audited, cases.len() + 1);
    assert!(
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|finding| {
                finding["id"] == "swebench-process-substitution-control"
                    && finding["classification"] == "FALSE_ACCEPTANCE"
            }),
        "known process substitution false acceptance must remain visible to the audit"
    );
}
