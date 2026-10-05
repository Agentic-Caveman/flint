use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

const CASES: &str = include_str!("../../../corpus/convergence/cases-v1.json");

fn safe_relative(raw: &str) -> &Path {
    let path = Path::new(raw);
    assert!(!path.as_os_str().is_empty() && path.components().all(|part| matches!(part, Component::Normal(_))), "unsafe fixture path: {raw}");
    path
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_else(|| panic!("missing {key}: {value}"))
}

fn fixture_bytes(file: &Value) -> Vec<u8> {
    if let Some(bytes) = file["contentBytes"].as_array() {
        bytes.iter().map(|byte| u8::try_from(byte.as_u64().unwrap()).unwrap()).collect()
    } else {
        text(file, "contentUtf8").as_bytes().to_vec()
    }
}

fn tar_octal(field: &[u8]) -> u64 {
    let value = std::str::from_utf8(field).unwrap().trim_matches('\0').trim();
    if value.is_empty() { 0 } else { u64::from_str_radix(value, 8).unwrap() }
}

fn assert_tar_profile(workspace: &Path, profile: &Value, id: &str) {
    let archive = std::fs::read(workspace.join(safe_relative(text(profile, "output"))))
        .unwrap_or_else(|error| panic!("{id}: archive output missing: {error}"));
    assert_eq!(format!("{:x}", Sha256::digest(&archive)), text(profile, "sha256"), "{id}: archive bytes");
    let record_multiple = profile["recordMultiple"].as_u64().unwrap() as usize;
    assert_eq!(archive.len() % record_multiple, 0, "{id}: tar record size");

    let mut names = Vec::new();
    for entry in tar::Archive::new(archive.as_slice()).entries().unwrap() {
        let entry = entry.unwrap();
        let header = entry.header();
        let raw = header.as_bytes();
        assert_eq!(tar_octal(&raw[108..116]), profile["uid"].as_u64().unwrap(), "{id}: uid");
        assert_eq!(tar_octal(&raw[116..124]), profile["gid"].as_u64().unwrap(), "{id}: gid");
        assert_eq!(tar_octal(&raw[136..148]), profile["mtime"].as_u64().unwrap(), "{id}: mtime");
        let mode_field = if header.entry_type().is_dir() { "directoryMode" } else { "fileMode" };
        let expected_mode = u32::from_str_radix(text(profile, mode_field).trim_start_matches('0'), 8).unwrap();
        assert_eq!(tar_octal(&raw[100..108]) as u32, expected_mode, "{id}: {mode_field}");
        names.push(entry.path().unwrap().to_string_lossy().into_owned());
    }
    let expected_names = profile["entryNames"].as_array().unwrap().iter()
        .map(|name| name.as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(names, expected_names, "{id}: archive entries");
}

#[tokio::test]
async fn t01_exact_safe_cases_run_through_standalone() {
    let bank: Value = serde_json::from_str(CASES).unwrap();
    assert_eq!(bank["schemaVersion"], 1);
    assert_eq!(bank["safety"], "curated-inert");
    assert_eq!(bank["hostEvidence"], "none");
    let cases = bank["cases"].as_array().unwrap();
    let mut ids = BTreeSet::new();
    let mut batches = BTreeSet::new();
    let mut incomplete = Vec::new();
    for case in cases {
        let id = text(case, "id");
        assert!(ids.insert(id), "duplicate case ID: {id}");
        batches.insert(text(case, "batch"));
        let platform = case["platform"].as_str().unwrap();
        assert!(matches!(platform, "all" | "windows"), "{id}");
        assert_eq!(case["workspace"]["cwd"], ".", "{id}");
        assert_eq!(case["invocation"]["stdinBase64"], "", "{id}: top-level stdin is not exposed by this adapter");
        assert_eq!(case["authority"]["policy"], "default", "{id}");
        assert!(case["authority"]["grants"].as_array().unwrap().is_empty(), "{id}");
        assert!(case["limits"].as_object().unwrap().is_empty(), "{id}");
        assert!(case["expected"]["evidenceOrder"].is_array(), "{id}");
        for directory in case["workspace"]["directories"].as_array().unwrap() {
            safe_relative(directory.as_str().unwrap());
        }
        for file in case["workspace"]["files"].as_array().unwrap()
            .iter().chain(case["expected"]["files"].as_array().unwrap()) {
            safe_relative(text(file, "path"));
        }
        for kind in ["reads", "writes"] {
            for path in case["expected"]["effects"][kind].as_array().unwrap() {
                safe_relative(path.as_str().unwrap());
            }
        }
        if let Some(state) = case["developmentState"].as_str() {
            assert!(state.starts_with("expected-incomplete:"), "{id}: {state}");
            incomplete.push(id);
            continue;
        }
        if platform == "windows" && !cfg!(windows) { continue; }
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        for directory in case["workspace"]["directories"].as_array().unwrap() {
            std::fs::create_dir_all(workspace.path().join(safe_relative(directory.as_str().unwrap()))).unwrap();
        }
        for file in case["workspace"]["files"].as_array().unwrap() {
            let path = workspace.path().join(safe_relative(text(file, "path")));
            if let Some(parent) = path.parent() { std::fs::create_dir_all(parent).unwrap(); }
            std::fs::write(path, fixture_bytes(file)).unwrap();
        }
        let environment = case["environment"].as_object().unwrap().iter()
            .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_string()))
            .collect::<BTreeMap<_, _>>();
        let host = LocalHost::open(LocalHostOptions {
            workspace_root: workspace.path().into(), state_root: state.path().into(), noninteractive: true,
        }).await.unwrap();
        let result = host.runtime().execute(ExecutionRequest {
            script: text(&case["invocation"], "script").into(),
            cwd: workspace.path().into(),
            state_root: state.path().into(),
            environment,
            limits: ExecutionLimits::default(),
            correlation: BTreeMap::new(),
        }).await.unwrap();
        let expected = &case["expected"];
        if text(expected, "resultClass") == "completed" {
            assert_eq!(result.outcome, ExecutionOutcome::Completed, "{id}: {result:?}");
            assert_eq!(result.shell_exit_code.map(i64::from), expected["shellStatus"].as_i64(), "{id}");
            assert_eq!(result.stdout.retained, text(expected, "stdoutUtf8").as_bytes(), "{id}");
            assert_eq!(result.stderr.retained, text(expected, "stderrUtf8").as_bytes(), "{id}");
        } else {
            assert_ne!(result.outcome, ExecutionOutcome::Completed, "{id}");
            let error = result.runtime_error.as_ref().unwrap_or_else(|| panic!("{id}: missing error"));
            assert_eq!(error.code.to_string(), text(expected, "resultClass"), "{id}: {error:?}");
            assert_eq!(error.steer.as_ref().map(|steer| steer.kind.as_str()), expected["steerKind"].as_str(), "{id}");
        }
        for file in expected["files"].as_array().unwrap() {
            assert_eq!(std::fs::read(workspace.path().join(safe_relative(text(file, "path")))).unwrap(),
                fixture_bytes(file), "{id}");
        }
        if let Some(profile) = expected.get("archiveProfile") {
            assert_tar_profile(workspace.path(), profile, id);
        }
    }
    for batch in ["C01","C02","C03","C04","C05","C06","C07","C08","C09","C10","C14","C15","C32"] {
        assert!(batches.contains(batch), "missing starter batch {batch}");
    }
    // C32 converged: `xargs -r`/`--no-run-if-empty` now suppresses the child on
    // empty input, so `t01-p02-xargs-empty` executes and no case is left
    // expected-incomplete.
    assert!(incomplete.is_empty(), "still expected-incomplete: {incomplete:?}");
    for (id, script, key) in [
        ("t01-c14-cmdlet-literal", "Get-ChildItem .", "get-childitem"),
        ("t01-c15-unknown-uppercase", "FROBNICATE-3000.EXE --version", "frobnicate-3000"),
        ("t01-c15-powershell-suffix", "powershell.exe -NoProfile -Command Get-ChildItem", "powershell"),
    ] {
        let case = cases.iter().find(|case| case["id"] == id).unwrap();
        assert_eq!(case["invocation"]["script"], script);
        assert_eq!(case["inventoryKey"], key);
    }
}
