use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

const CASES: &str = include_str!("../../../corpus/convergence/cases-v1.json");

// ---------------------------------------------------------------------------
// E-05: one mismatch taxonomy, defined once in the fixture.
//
// The fixture owns the vocabulary (`mismatchTaxonomy.axes`). This adapter reads
// it, refuses to grade at all if its compiled-in axis set has drifted from the
// fixture's, and can only emit a code the fixture declares. That is what makes
// a divergence nameable identically from either repository, instead of
// surfacing as bespoke assertion prose on whichever side tripped first.
//
// `REQUIRED_AXES` is explicit rather than derived on purpose: an axis silently
// dropped here would mean this side grades fewer dimensions than Code Dweller
// and could report green while the other side reports red.
// ---------------------------------------------------------------------------
const TAXONOMY_VERSION: u64 = 1;
const AXIS_FIXTURE_CONTRACT: &str = "fixture_contract";
const AXIS_INVOCATION_IDENTITY: &str = "invocation_identity";
const AXIS_RESULT_CLASS: &str = "result_class";
const AXIS_SHELL_STATUS: &str = "shell_status";
const AXIS_STDOUT_BYTES: &str = "stdout_bytes";
const AXIS_STDERR_BYTES: &str = "stderr_bytes";
const AXIS_FILE_BYTES: &str = "file_bytes";
const AXIS_ARCHIVE_BYTES: &str = "archive_bytes";
const REQUIRED_AXES: [&str; 8] = [
    AXIS_FIXTURE_CONTRACT,
    AXIS_INVOCATION_IDENTITY,
    AXIS_RESULT_CLASS,
    AXIS_SHELL_STATUS,
    AXIS_STDOUT_BYTES,
    AXIS_STDERR_BYTES,
    AXIS_FILE_BYTES,
    AXIS_ARCHIVE_BYTES,
];

struct Taxonomy {
    codes: BTreeSet<String>,
}

impl Taxonomy {
    fn load(bank: &Value) -> Self {
        let block = &bank["mismatchTaxonomy"];
        let version = block["version"].as_u64()
            .unwrap_or_else(|| panic!("fixture_contract: mismatchTaxonomy.version is missing"));
        assert_eq!(version, TAXONOMY_VERSION, "fixture_contract: unsupported mismatchTaxonomy version {version}");
        let axes = block["axes"].as_array()
            .unwrap_or_else(|| panic!("fixture_contract: mismatchTaxonomy.axes is missing"));
        let mut codes = BTreeSet::new();
        for axis in axes {
            let code = axis["code"].as_str()
                .unwrap_or_else(|| panic!("fixture_contract: taxonomy axis without a code: {axis}"));
            assert!(codes.insert(code.to_string()), "fixture_contract: duplicate taxonomy axis {code}");
        }
        let required = REQUIRED_AXES.iter().map(|code| code.to_string()).collect::<BTreeSet<_>>();
        assert_eq!(codes, required,
            "fixture_contract: fixture taxonomy {codes:?} does not match this adapter's required axes {required:?}");
        Taxonomy { codes }
    }

    /// Gate every emission on the fixture having declared the code. Returning
    /// the `&'static` token keeps emitted codes compile-time known while still
    /// making an undeclared axis a hard failure rather than a new dialect.
    fn axis(&self, code: &'static str) -> &'static str {
        assert!(self.codes.contains(code), "fixture_contract: adapter emitted undeclared taxonomy axis {code}");
        code
    }
}

/// One classified divergence. `code` is always drawn from the fixture taxonomy
/// via [`Taxonomy::axis`], never written literally at a call site.
struct Mismatch {
    case_id: String,
    code: &'static str,
    detail: String,
}

impl Mismatch {
    fn new(case_id: &str, code: &'static str, detail: impl Into<String>) -> Self {
        Mismatch { case_id: case_id.to_string(), code, detail: detail.into() }
    }
}

/// One report shape for both repositories, so the same divergence reads the
/// same way whichever side observed it.
fn report(mismatches: &[Mismatch]) -> String {
    let lines = mismatches.iter()
        .map(|mismatch| format!("  {} [{}] {}", mismatch.case_id, mismatch.code, mismatch.detail))
        .collect::<Vec<_>>().join("\n");
    format!("convergence divergence classified by mismatchTaxonomy v{TAXONOMY_VERSION}: {} mismatch(es)\n{lines}",
        mismatches.len())
}

fn is_safe_relative(raw: &str) -> bool {
    let path = Path::new(raw);
    !path.as_os_str().is_empty() && path.components().all(|part| matches!(part, Component::Normal(_)))
}

fn safe_relative(raw: &str) -> &Path {
    let path = Path::new(raw);
    assert!(is_safe_relative(raw), "fixture_contract: unsafe fixture path: {raw}");
    path
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_else(|| panic!("fixture_contract: missing {key}: {value}"))
}

/// Key *existence*, deliberately not "is not null". `expected.steerKind: null`
/// and `expected.shellStatus: null` are meaningful pinned values -- a refusal
/// pins no steer kind and no shell status -- so treating null as absent would
/// make the pre-flight reject every refusal case in the fixture.
fn present(value: &Value, key: &str) -> bool {
    value.get(key).is_some()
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


/// Rendered lossily but always with a length, so a divergence caused by invalid
/// UTF-8 cannot hide behind a replacement character.
fn render_bytes(bytes: &[u8]) -> String {
    format!("{} byte(s) {:?}", bytes.len(), String::from_utf8_lossy(bytes))
}

/// Grade the deterministic-archive profile. Returns every divergence rather
/// than asserting on the first, so a re-encoded archive reports all of its
/// metadata drift in one classified line set.
fn grade_archive(workspace: &Path, profile: &Value, id: &str, axis: &'static str) -> Vec<Mismatch> {
    let mut out = Vec::new();
    let archive = match std::fs::read(workspace.join(safe_relative(text(profile, "output")))) {
        Ok(archive) => archive,
        Err(error) => {
            out.push(Mismatch::new(id, axis, format!("archive output missing: {error}")));
            return out;
        }
    };
    if format!("{:x}", Sha256::digest(&archive)) != text(profile, "sha256") {
        out.push(Mismatch::new(id, axis, format!("archive is {} bytes, digest is not the pinned sha256", archive.len())));
    }
    let record_multiple = profile["recordMultiple"].as_u64().unwrap() as usize;
    if archive.len() % record_multiple != 0 {
        out.push(Mismatch::new(id, axis, format!("archive is {} bytes, not a multiple of the tar record size {record_multiple}", archive.len())));
    }

    let mut names = Vec::new();
    for entry in tar::Archive::new(archive.as_slice()).entries().unwrap() {
        let entry = entry.unwrap();
        let header = entry.header();
        let raw = header.as_bytes();
        let name = entry.path().unwrap().to_string_lossy().into_owned();
        for (range, want, label) in [
            (108..116, profile["uid"].as_u64(), "uid"),
            (116..124, profile["gid"].as_u64(), "gid"),
            (136..148, profile["mtime"].as_u64(), "mtime"),
        ] {
            if tar_octal(&raw[range]) != want.unwrap() {
                out.push(Mismatch::new(id, axis, format!("archive entry {name:?} {label} differs from the pinned profile")));
            }
        }
        let mode_field = if header.entry_type().is_dir() { "directoryMode" } else { "fileMode" };
        let expected_mode = u32::from_str_radix(text(profile, mode_field).trim_start_matches('0'), 8).unwrap();
        if tar_octal(&raw[100..108]) as u32 != expected_mode {
            out.push(Mismatch::new(id, axis, format!("archive entry {name:?} {mode_field} differs from the pinned profile")));
        }
        names.push(name);
    }
    let expected_names = profile["entryNames"].as_array().unwrap().iter()
        .map(|name| name.as_str().unwrap()).collect::<Vec<_>>();
    if names != expected_names {
        out.push(Mismatch::new(id, axis, format!("archive entries {names:?} differ from the pinned profile {expected_names:?}")));
    }
    out
}

/// What one adapter observed for a literal invocation, normalized so the grading
/// rules below read identically on both sides even though the two runtimes
/// return unrelated result types.
struct Observation {
    completed: bool,
    result_class: String,
    steer_kind: Option<String>,
    shell_status: Option<i64>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Grade one observation against one case's expectations. Every axis that
/// diverged is returned and classified, instead of panicking on the first -- so
/// a single run reports the whole divergence under the shared vocabulary rather
/// than one bespoke assertion message.
fn grade(case: &Value, observed: &Observation, taxonomy: &Taxonomy) -> Vec<Mismatch> {
    let id = text(case, "id");
    let script = text(&case["invocation"], "script");
    let expected = &case["expected"];
    let mut out = Vec::new();
    let completed = text(expected, "resultClass") == "completed";
    if completed != observed.completed {
        out.push(Mismatch::new(id, taxonomy.axis(AXIS_RESULT_CLASS), format!(
            "script {script:?}: expected resultClass {}, observed {}", text(expected, "resultClass"), observed.result_class)));
    }
    // A refusal has no shell status and no retained streams to compare. Grading
    // them there would compare two different kinds of thing and could pass for
    // the wrong reason, so the outcome axes split on the class, not on presence.
    if completed && observed.completed {
        if observed.shell_status != expected["shellStatus"].as_i64() {
            out.push(Mismatch::new(id, taxonomy.axis(AXIS_SHELL_STATUS), format!(
                "script {script:?}: expected shellStatus {:?}, observed {:?}", expected["shellStatus"], observed.shell_status)));
        }
        let want_stdout = text(expected, "stdoutUtf8").as_bytes();
        if observed.stdout != want_stdout {
            out.push(Mismatch::new(id, taxonomy.axis(AXIS_STDOUT_BYTES), format!(
                "script {script:?}: expected {}, observed {}", render_bytes(want_stdout), render_bytes(&observed.stdout))));
        }
        let want_stderr = text(expected, "stderrUtf8").as_bytes();
        if observed.stderr != want_stderr {
            out.push(Mismatch::new(id, taxonomy.axis(AXIS_STDERR_BYTES), format!(
                "script {script:?}: expected {}, observed {}", render_bytes(want_stderr), render_bytes(&observed.stderr))));
        }
    }
    if !completed && !observed.completed {
        if observed.result_class != text(expected, "resultClass") {
            out.push(Mismatch::new(id, taxonomy.axis(AXIS_RESULT_CLASS), format!(
                "script {script:?}: expected refusal class {}, observed {}", text(expected, "resultClass"), observed.result_class)));
        }
        if observed.steer_kind.as_deref() != expected["steerKind"].as_str() {
            out.push(Mismatch::new(id, taxonomy.axis(AXIS_RESULT_CLASS), format!(
                "script {script:?}: expected steerKind {:?}, observed {:?}", expected["steerKind"].as_str(), observed.steer_kind)));
        }
    }
    out
}

/// Expected final-file bytes, graded independently of the outcome axes so a
/// missing or rewritten file is named even when the run also refused.
fn grade_files(workspace: &Path, case: &Value, taxonomy: &Taxonomy) -> Vec<Mismatch> {
    let id = text(case, "id");
    let script = text(&case["invocation"], "script");
    let mut out = Vec::new();
    for file in case["expected"]["files"].as_array().unwrap() {
        let raw = text(file, "path");
        let want = fixture_bytes(file);
        match std::fs::read(workspace.join(safe_relative(raw))) {
            Err(error) => out.push(Mismatch::new(id, taxonomy.axis(AXIS_FILE_BYTES),
                format!("script {script:?}: expected file {raw:?} missing after the run: {error}"))),
            Ok(got) if got != want => out.push(Mismatch::new(id, taxonomy.axis(AXIS_FILE_BYTES),
                format!("script {script:?}: file {raw:?} expected {}, observed {}", render_bytes(&want), render_bytes(&got)))),
            Ok(_) => {}
        }
    }
    out
}

/// Everything decidable without executing a case. A fixture that cannot be
/// graded at all is reported under `fixture_contract` rather than aborting on
/// an ad-hoc message from whichever helper tripped first -- that is what makes
/// a broken fixture nameable on both sides with one code.
///
/// Returns the case IDs that are legitimately parked as `expected-incomplete`.
fn preflight(bank: &Value, taxonomy: &Taxonomy) -> (Vec<Mismatch>, BTreeSet<String>, BTreeSet<String>) {
    let contract = taxonomy.axis(AXIS_FIXTURE_CONTRACT);
    let identity = taxonomy.axis(AXIS_INVOCATION_IDENTITY);
    let mut out = Vec::new();
    let mut batches = BTreeSet::new();
    let mut incomplete = BTreeSet::new();

    // schemaVersion is a JSON number; safety and hostEvidence are strings.
    if bank["schemaVersion"] != 1 {
        out.push(Mismatch::new("<bank>", contract, format!("schemaVersion is {}, expected 1", bank["schemaVersion"])));
    }
    for (key, want) in [("safety", "curated-inert"), ("hostEvidence", "none")] {
        if bank[key].as_str() != Some(want) {
            out.push(Mismatch::new("<bank>", contract, format!("{key} is {}, expected {want}", bank[key])));
        }
    }
    let cases = bank["cases"].as_array().map(Vec::as_slice).unwrap_or_else(|| {
        out.push(Mismatch::new("<bank>", contract, "cases is not an array".to_string()));
        &[]
    });

    let mut ids = BTreeSet::new();
    let mut scripts = BTreeSet::new();
    for case in cases {
        let id = case["id"].as_str().unwrap_or("<case without an id>").to_string();
        let mut flag = |detail: String, code: &'static str| out.push(Mismatch::new(&id, code, detail));
        for key in ["id", "batch", "platform", "inventoryKey", "invocation", "workspace", "authority", "limits", "expected"] {
            if !present(case, key) { flag(format!("missing {key}"), contract); }
        }
        if !ids.insert(id.clone()) { flag(format!("duplicate case ID {id}"), contract); }
        if let Some(batch) = case["batch"].as_str() { batches.insert(batch.to_string()); }

        // `invocation_identity`: the literal script is the case's identity. A
        // script that had been normalized down to its inventoryKey, or shared
        // with another case, would let two different invocations collapse into
        // one verdict -- exactly the surrogate E-05 forbids.
        match case["invocation"]["script"].as_str() {
            None => flag("missing invocation.script".to_string(), identity),
            Some(script) => {
                if Some(script) == case["inventoryKey"].as_str() {
                    flag(format!("script {script:?} equals its inventoryKey; the graded invocation must stay literal"), identity);
                }
                if !scripts.insert(script.to_string()) {
                    flag(format!("script {script:?} is already the graded invocation of another case"), identity);
                }
            }
        }

        let platform = case["platform"].as_str().unwrap_or_default();
        if !matches!(platform, "all" | "windows") { flag(format!("platform {platform:?} is neither all nor windows"), contract); }
        if case["workspace"]["cwd"] != "." { flag(format!("workspace.cwd is {}, expected \".\"", case["workspace"]["cwd"]), contract); }
        if !present(&case["invocation"], "stdinBase64") || case["invocation"]["stdinBase64"] != "" {
            flag("top-level stdin is not exposed by this adapter".to_string(), contract);
        }
        if case["authority"]["policy"] != "default" { flag(format!("authority.policy is {}, expected default", case["authority"]["policy"]), contract); }
        if !case["authority"]["grants"].as_array().is_some_and(|grants| grants.is_empty()) {
            flag("authority.grants must be an empty array for this adapter".to_string(), contract);
        }
        if !case["limits"].as_object().is_some_and(|limits| limits.is_empty()) {
            flag("limits must be an empty object for this adapter".to_string(), contract);
        }
        if !case["expected"]["evidenceOrder"].is_array() { flag("expected.evidenceOrder is not an array".to_string(), contract); }
        for key in ["resultClass", "shellStatus", "stdoutUtf8", "stderrUtf8", "steerKind"] {
            if !present(&case["expected"], key) { flag(format!("missing expected.{key}"), contract); }
        }
        if !case["expected"]["files"].is_array() { flag("expected.files is not an array".to_string(), contract); }

        for kind in ["reads", "writes"] {
            match case["expected"]["effects"][kind].as_array() {
                None => flag(format!("expected.effects.{kind} is not an array"), contract),
                Some(paths) => for path in paths {
                    let raw = path.as_str().unwrap_or_default();
                    if !is_safe_relative(raw) { flag(format!("unsafe expected.effects.{kind} path {raw:?}"), contract); }
                },
            }
        }
        for file in case["workspace"]["files"].as_array().into_iter().flatten()
            .chain(case["expected"]["files"].as_array().into_iter().flatten()) {
            let raw = file["path"].as_str().unwrap_or_default();
            if !is_safe_relative(raw) { flag(format!("unsafe fixture file path {raw:?}"), contract); }
            if !present(file, "contentUtf8") && !present(file, "contentBytes") {
                flag(format!("fixture file {raw:?} declares neither contentUtf8 nor contentBytes"), contract);
            }
        }
        for directory in case["workspace"]["directories"].as_array().into_iter().flatten() {
            let raw = directory.as_str().unwrap_or_default();
            if !is_safe_relative(raw) { flag(format!("unsafe workspace directory {raw:?}"), contract); }
        }
        if let Some(profile) = case["expected"].get("archiveProfile") {
            let raw = profile["output"].as_str().unwrap_or_default();
            if !is_safe_relative(raw) { flag(format!("unsafe archiveProfile.output {raw:?}"), contract); }
            for key in ["sha256", "recordMultiple", "entryNames", "fileMode", "directoryMode", "uid", "gid", "mtime"] {
                if !present(profile, key) { flag(format!("missing expected.archiveProfile.{key}"), contract); }
            }
        }
        if let Some(state) = case["developmentState"].as_str() {
            if !state.starts_with("expected-incomplete:") {
                flag(format!("developmentState {state:?} is not an expected-incomplete marker"), contract);
            } else {
                incomplete.insert(id.clone());
            }
        }
    }
    (out, batches, incomplete)
}

#[tokio::test]
async fn t01_exact_safe_cases_run_through_standalone() {
    let bank: Value = serde_json::from_str(CASES).unwrap();
    let taxonomy = Taxonomy::load(&bank);
    let (contract_mismatches, batches, incomplete) = preflight(&bank, &taxonomy);
    // A fixture that cannot be graded is not worth executing: report it whole,
    // under one code, instead of tripping halfway through a case.
    assert!(contract_mismatches.is_empty(), "{}", report(&contract_mismatches));
    let cases = bank["cases"].as_array().unwrap();
    let mut executed = Vec::new();
    for case in cases {
        let id = text(case, "id");
        if incomplete.contains(id) { continue; }
        let platform = case["platform"].as_str().unwrap();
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
        // The literal script, read from the case. Never `inventoryKey`: that is
        // the normalized grouping label, and grading it would make this a
        // surrogate oracle rather than an execution oracle.
        let result = host.runtime().execute(ExecutionRequest {
            script: text(&case["invocation"], "script").into(),
            cwd: workspace.path().into(),
            state_root: state.path().into(),
            environment,
            limits: ExecutionLimits::default(),
            correlation: BTreeMap::new(),
        }).await.unwrap();
        let completed = result.outcome == ExecutionOutcome::Completed;
        let observation = Observation {
            completed,
            result_class: if completed { "completed".to_string() }
                else { result.runtime_error.as_ref().unwrap_or_else(|| panic!("{id}: missing error")).code.to_string() },
            steer_kind: result.runtime_error.as_ref().and_then(|error| error.steer.as_ref()).map(|steer| steer.kind.clone()),
            shell_status: result.shell_exit_code.map(i64::from),
            stdout: result.stdout.retained.clone(),
            stderr: result.stderr.retained.clone(),
        };
        let mut mismatches = grade(case, &observation, &taxonomy);
        mismatches.extend(grade_files(workspace.path(), case, &taxonomy));
        if let Some(profile) = case["expected"].get("archiveProfile") {
            mismatches.extend(grade_archive(workspace.path(), profile, id, taxonomy.axis(AXIS_ARCHIVE_BYTES)));
        }
        executed.push(id);
        // Defer the failure: collect every case's classification so one run
        // names the whole divergence set under the shared vocabulary.
        assert!(mismatches.is_empty(), "{}", report(&mismatches));
    }
    // The negative half of grading: rerun the witness with one deliberately
    // wrong expectation and confirm the divergence is named under the shared
    // vocabulary. The wrong expectation is applied after the run, to the
    // recorded `expected` block only -- the executed script stays literal and
    // the observation is the runtimes, not a fabrication.
    {
        let case = cases.iter().find(|case| case["id"] == "t01-c01-comment").unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let host = LocalHost::open(LocalHostOptions {
            workspace_root: workspace.path().into(), state_root: state.path().into(), noninteractive: true,
        }).await.unwrap();
        let result = host.runtime().execute(ExecutionRequest {
            script: text(&case["invocation"], "script").into(),
            cwd: workspace.path().into(),
            state_root: state.path().into(),
            environment: BTreeMap::new(),
            limits: ExecutionLimits::default(),
            correlation: BTreeMap::new(),
        }).await.unwrap();
        let observation = Observation {
            completed: result.outcome == ExecutionOutcome::Completed,
            result_class: if result.outcome == ExecutionOutcome::Completed { "completed".to_string() }
                else { result.runtime_error.as_ref().unwrap().code.to_string() },
            steer_kind: result.runtime_error.as_ref().and_then(|error| error.steer.as_ref()).map(|steer| steer.kind.clone()),
            shell_status: result.shell_exit_code.map(i64::from),
            stdout: result.stdout.retained.clone(),
            stderr: result.stderr.retained.clone(),
        };
        let mut wrong = case.clone();
        wrong["expected"]["stdoutUtf8"] = Value::String("deliberately-wrong".to_string());
        let mismatches = grade(&wrong, &observation, &taxonomy);
        assert_eq!(mismatches.len(), 1, "one wrong expectation must yield one named mismatch, got {}", report(&mismatches));
        assert_eq!(mismatches[0].code, taxonomy.axis(AXIS_STDOUT_BYTES));
        assert_eq!(mismatches[0].case_id, "t01-c01-comment");
    }
    assert!(!executed.is_empty(), "no case executed");
    for batch in ["C01","C02","C03","C04","C05","C06","C07","C08","C09","C10","C14","C15","C32"] {
        assert!(batches.contains(batch), "fixture_contract: missing starter batch {batch}");
    }
    // C32 converged: `xargs -r`/`--no-run-if-empty` now suppresses the child on
    // empty input, so `t01-p02-xargs-empty` executes and no case is left
    // expected-incomplete.
    assert!(incomplete.is_empty(), "fixture_contract: still expected-incomplete: {incomplete:?}");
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

/// E-05's "grade literal invocation outcomes, not normalized-head surrogates",
/// as a test rather than a claim.
///
/// `inventoryKey` collapses distinct scripts onto one label: the fixture's
/// eleven `printf` cases and its two `false` cases are exactly that collapse.
/// A surrogate grader keyed on the label would report those thirteen cases as
/// thirteen copies of one invocation, so any behavioural divergence between two
/// same-key scripts would be invisible.
///
/// This test pins the property directly, in two halves:
///
/// 1. Structural — the fixture still contains same-key/different-script pairs,
///    so the surrogate would actually lose information here. If a future edit
///    deduplicated the fixture, this half fails and the guarantee would
///    otherwise become vacuous.
/// 2. Behavioural — grading is keyed on the script. Each witness is graded
///    twice: once against its own expectations (clean), then against the
///    expectations of a same-key sibling (a classified `result_class`
///    mismatch). A key-keyed grader would find the sibling's expectations
///    indistinguishable and report no mismatch at all, so the second half goes
///    green exactly when grading has collapsed onto the label.
#[test]
fn t02_same_inventory_key_never_collapses_two_distinct_scripts() {
    let bank: Value = serde_json::from_str(CASES).unwrap();
    let taxonomy = Taxonomy::load(&bank);
    let cases = bank["cases"].as_array().unwrap();

    // Half 1: the fixture must retain same-key/different-script pairs. The
    // powershell witness is the sharp one -- the same `Get-ChildItem` cmdlet
    // word is reachable both as a bare script (unsupported_construct) and as an
    // argument to another program (capability_unknown). Only the literal script
    // distinguishes them.
    let witness = |id: &str| cases.iter().find(|case| case["id"] == id).unwrap();
    let cmdlet = witness("t01-c14-cmdlet-literal");
    let powershell = witness("t01-c15-powershell-suffix");
    assert_eq!(cmdlet["inventoryKey"], "get-childitem");
    assert_eq!(powershell["inventoryKey"], "powershell");
    // Same cmdlet word, different literal scripts, different refusal classes.
    // Any surrogate that keys on the command head alone merges these.
    assert_ne!(cmdlet["invocation"]["script"], powershell["invocation"]["script"]);
    assert_eq!(cmdlet["expected"]["resultClass"], "unsupported_construct");
    assert_eq!(powershell["expected"]["resultClass"], "capability_unknown");

    let mut keys = BTreeMap::<&str, BTreeSet<&str>>::new();
    for case in cases {
        keys.entry(case["inventoryKey"].as_str().unwrap())
            .or_default()
            .insert(case["invocation"]["script"].as_str().unwrap());
    }
    let collapsed = keys.values().filter(|scripts| scripts.len() > 1).count();
    assert!(collapsed >= 2,
        "invocation_identity: the fixture no longer contains same-key/different-script pairs ({collapsed} group(s)); this test's guarantee is now vacuous");

    // Half 2: grading derives from the script. Build observations that satisfy
    // each case's own expectations, then cross-grade each against a same-key
    // sibling. A key-keyed grader would report the cross-grade as clean.
    let observation_for = |case: &Value| {
        let expected = &case["expected"];
        let completed = text(expected, "resultClass") == "completed";
        Observation {
            completed,
            result_class: text(expected, "resultClass").to_string(),
            steer_kind: expected["steerKind"].as_str().map(str::to_string),
            shell_status: expected["shellStatus"].as_i64(),
            stdout: text(expected, "stdoutUtf8").as_bytes().to_vec(),
            stderr: text(expected, "stderrUtf8").as_bytes().to_vec(),
        }
    };
    for (id, sibling) in [("t01-c01-comment", "t01-c03-escaped-space"), ("t01-c02-negation", "t01-c09-previous-status")] {
        let case = witness(id);
        let other = witness(sibling);
        assert_eq!(case["inventoryKey"], other["inventoryKey"],
            "invocation_identity: {id} and {sibling} must share an inventoryKey for this cross-grade to mean anything");
        assert_ne!(case["invocation"]["script"], other["invocation"]["script"]);

        let own = grade(case, &observation_for(case), &taxonomy);
        assert!(own.is_empty(), "{id} must grade clean against its own expectations: {}", report(&own));

        let crossed = grade(other, &observation_for(case), &taxonomy);
        assert!(!crossed.is_empty(),
            "invocation_identity: {id}'s outcome graded clean against same-key sibling {sibling}; grading is keyed on inventoryKey, not the literal script");
        assert!(crossed.iter().any(|mismatch| mismatch.code == taxonomy.axis(AXIS_RESULT_CLASS)
                || mismatch.code == taxonomy.axis(AXIS_STDOUT_BYTES)),
            "{id} vs {sibling}: cross-grade must be classified, got {}", report(&crossed));
    }

    // The powershell witness, same property on the refusal path: one script is
    // an unsupported construct, the other an unknown capability. Grading the
    // powershell outcome against the bare cmdlet's expectations must be named,
    // not silently accepted.
    let crossed = grade(cmdlet, &observation_for(powershell), &taxonomy);
    assert!(crossed.iter().any(|mismatch| mismatch.code == taxonomy.axis(AXIS_RESULT_CLASS)),
        "invocation_identity: the powershell outcome must not satisfy the bare Get-ChildItem expectations: {}", report(&crossed));
}

/// The taxonomy is a cross-side contract, so pin its shape here rather than
/// letting it drift silently. `Taxonomy::load` already refuses to grade if the
/// fixture and this adapter disagree; this test states the vocabulary in full so
/// a rename shows up as a named diff rather than a version bump.
#[test]
fn t02_mismatch_taxonomy_is_the_shared_vocabulary() {
    let bank: Value = serde_json::from_str(CASES).unwrap();
    let taxonomy = Taxonomy::load(&bank);
    assert_eq!(bank["mismatchTaxonomy"]["version"], 1);
    assert_eq!(taxonomy.codes.iter().cloned().collect::<Vec<_>>(), vec![
        "archive_bytes", "file_bytes", "fixture_contract", "invocation_identity",
        "result_class", "shell_status", "stderr_bytes", "stdout_bytes",
    ]);
    // Every axis must document what it grades; an undocumented code cannot be
    // applied consistently by a second implementation.
    for axis in bank["mismatchTaxonomy"]["axes"].as_array().unwrap() {
        assert!(axis["stage"].is_string(), "taxonomy axis {} has no stage", axis["code"]);
        assert!(axis["asserts"].as_str().is_some_and(|text| !text.is_empty()),
            "taxonomy axis {} does not say what it grades", axis["code"]);
    }
    // The claims this batch deliberately does not make stay declared as
    // ungraded, so T03 inherits them explicitly instead of assuming coverage.
    assert_eq!(bank["mismatchTaxonomy"]["notYetGraded"].as_object().map(|map| map.len()), Some(2));
}

