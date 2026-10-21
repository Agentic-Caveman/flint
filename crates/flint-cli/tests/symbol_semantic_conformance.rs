//! F05 real-server semantic conformance.
//!
//! F04 proved the four production language servers install, activate, and
//! return an overview. This fixture proves the *normalized semantic tools*
//! behave the same way through the exact four servers: overview, find,
//! references, the transactional rename contract, lifecycle, and typed
//! error handling.
//!
//! It is not F06 platform certification: it runs on the host platform only.
//!
//! Run:
//!   FLINT_RUN_REAL_SEMANTICS=1 cargo test -p flint-cli \
//!     --test symbol_semantic_conformance -- --ignored --nocapture --test-threads=1
//!
//! Reuse a prepared component state directory (no reinstall, no network):
//!   FLINT_TEST_SYMBOL_STATE=<state dir>
//!
//! Regenerate the committed schema snapshots:
//!   FLINT_UPDATE_SYMBOL_SNAPSHOTS=1
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// One CLI invocation, preserving the exit code so typed failures are assertable.
fn cli_raw(project: &Path, state: &Path, args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_flint-cli"))
        .arg("--json")
        .arg("symbols")
        .arg(project)
        .arg("--state-dir")
        .arg(state)
        .args(args)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let value = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{args:?}: not one JSON result ({error}): {text}"));
    (output.status.code().unwrap_or(-1), value)
}

/// One successful CLI invocation.
fn cli(project: &Path, state: &Path, args: &[&str]) -> Value {
    let (code, value) = cli_raw(project, state, args);
    assert_eq!(code, 0, "{args:?}: {value}");
    value
}

/// A language fixture: files, the definition address, and the symbol name.
struct Fixture {
    language: &'static str,
    server: &'static str,
    file: &'static str,
    /// One-based line/column of the definition name, per `SourcePosition`.
    line: u32,
    column: u32,
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
}

const FIXTURES: &[Fixture] = &[
    Fixture {
        language: "go",
        server: "gopls",
        file: "main.go",
        line: 3,
        column: 6,
        name: "Greeting",
        files: &[
            ("go.mod", "module example.com/f05\n\ngo 1.26.0\n"),
            (
                "main.go",
                "package f05\n\nfunc Greeting(name string) string { return \"Hello \" + name }\n\nfunc Use() string { return Greeting(\"world\") }\n",
            ),
        ],
    },
    Fixture {
        language: "typescript",
        server: "typescript-language-server",
        file: "main.ts",
        line: 1,
        column: 17,
        name: "Greeting",
        files: &[
            (
                "package.json",
                "{\"name\":\"f05-fixture\",\"private\":true}\n",
            ),
            (
                "tsconfig.json",
                "{\"compilerOptions\":{\"target\":\"ES2020\",\"strict\":true},\"include\":[\"main.ts\"]}\n",
            ),
            (
                "main.ts",
                "export function Greeting(name: string): string { return \"Hello \" + name; }\nexport function Use(): string { return Greeting(\"world\"); }\n",
            ),
        ],
    },
    Fixture {
        language: "python",
        server: "pyright",
        file: "main.py",
        line: 1,
        column: 5,
        name: "greeting",
        files: &[
            (
                "pyproject.toml",
                "[project]\nname = \"f05-fixture\"\nversion = \"0.1.0\"\n",
            ),
            (
                "main.py",
                "def greeting(name: str) -> str:\n    return \"Hello \" + name\n\n\ndef use() -> str:\n    return greeting(\"world\")\n",
            ),
        ],
    },
    Fixture {
        language: "rust",
        server: "rust-analyzer",
        file: "lib.rs",
        line: 1,
        column: 8,
        name: "greeting",
        files: &[
            (
                // The fixture is created inside the flint workspace tree, so it
                // must declare its own workspace root: cargo refuses to load a
                // package that inherits a workspace it is not a member of, and
                // rust-analyzer then silently degrades to syntactic-only
                // analysis (empty references, working documentSymbol).
                "Cargo.toml",
                "[package]\nname = \"f05_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\npath = \"lib.rs\"\n\n[workspace]\n",
            ),
            (
                "lib.rs",
                "pub fn greeting(name: &str) -> String { format!(\"Hello {name}\") }\n\npub fn use_it() -> String { greeting(\"world\") }\n",
            ),
        ],
    },
];

/// Sorted `path:type` shape of a JSON payload. Array elements collapse to one
/// `[]` level so a snapshot records the contract, not a result count.
fn shape(value: &Value, path: &str, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            out.insert(format!("{path}:object"));
            for (key, child) in map {
                shape(child, &format!("{path}.{key}"), out);
            }
        }
        Value::Array(items) => {
            out.insert(format!("{path}:array"));
            if let Some(first) = items.first() {
                shape(first, &format!("{path}[]"), out);
            }
        }
        Value::String(_) => {
            out.insert(format!("{path}:string"));
        }
        Value::Number(_) => {
            out.insert(format!("{path}:number"));
        }
        Value::Bool(_) => {
            out.insert(format!("{path}:bool"));
        }
        Value::Null => {
            out.insert(format!("{path}:null"));
        }
    }
}

fn record(snapshots: &mut BTreeSet<String>, label: &str, value: &Value) {
    let mut out = BTreeSet::new();
    shape(value, label, &mut out);
    snapshots.extend(out);
}

#[test]
#[ignore = "requires FLINT_RUN_REAL_SEMANTICS=1 and installed production components"]
fn four_real_servers_satisfy_the_normalized_semantic_contract() {
    assert_eq!(
        std::env::var("FLINT_RUN_REAL_SEMANTICS").as_deref(),
        Ok("1"),
        "set FLINT_RUN_REAL_SEMANTICS=1 to run real-server semantic conformance"
    );

    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let bundle = std::env::var_os("FLINT_TEST_OFFLINE_BUNDLE")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.join("packaging/symbols"));
    let cache = repo.join("target/symbol-source-cache");
    assert!(
        bundle.join("catalog-v1.json").is_file(),
        "offline bundle catalog missing at {}",
        bundle.display()
    );

    // A prepared state directory lets repeat runs skip installation entirely.
    let prepared_state = std::env::var_os("FLINT_TEST_SYMBOL_STATE").map(PathBuf::from);
    let area = tempfile::tempdir_in(repo.join("target")).unwrap();
    let project = area.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let state = prepared_state
        .clone()
        .unwrap_or_else(|| area.path().join("state"));

    for fixture in FIXTURES {
        for (path, bytes) in fixture.files {
            std::fs::write(project.join(path), bytes).unwrap();
        }
    }

    // Install only when the selected state root holds no components yet, so a
    // prepared directory makes repeat runs free of installation and network.
    let needs_install = !state.is_dir()
        || std::fs::read_dir(&state)
            .map(|mut entries| entries.next().is_none())
            .unwrap_or(true);
    if needs_install {
        for fixture in FIXTURES {
            let value = cli(
                &project,
                &state,
                &[
                    "install",
                    fixture.language,
                    "--catalog-dir",
                    bundle.to_str().unwrap(),
                    "--source-cache",
                    cache.to_str().unwrap(),
                ],
            );
            assert_eq!(value["ok"], true, "install {}: {value}", fixture.language);
        }
    }

    let languages: Vec<&str> = FIXTURES.iter().map(|f| f.language).collect();
    let mut enable_args = vec!["enable"];
    for language in &languages {
        enable_args.push("--language");
        enable_args.push(language);
    }
    let enabled = cli(&project, &state, &enable_args);
    let status = enabled["status"]["languages"].as_array().unwrap();
    assert_eq!(status.len(), 4, "{enabled}");
    for language in status {
        assert!(language["error"].is_null(), "{enabled}");
    }
    eprintln!("activated four real servers: {enabled}");

    let mut snapshots = BTreeSet::new();
    record(&mut snapshots, "status", &enabled);

    for fixture in FIXTURES {
        let file = fixture.file;
        let address = format!("{file}:{}:{}", fixture.line, fixture.column);
        let before = std::fs::read(project.join(file)).unwrap();

        // 1. overview — the server reports the declaration.
        let overview = cli(&project, &state, &["overview", file]);
        record(&mut snapshots, "overview", &overview);
        let result = &overview["overview"]["results"][0];
        assert!(result["error"].is_null(), "{file} overview: {overview}");
        assert_eq!(
            result["server"]["componentId"], fixture.server,
            "{file} served by the wrong component: {overview}"
        );
        assert!(
            result["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["name"] == fixture.name),
            "{file} overview missing {}: {overview}",
            fixture.name
        );

        // 2. find — the same symbol is addressable by name.
        let found = cli(&project, &state, &["find", fixture.name, "--path", file]);
        record(&mut snapshots, "find", &found);
        let found_result = &found["find"]["results"][0];
        assert!(found_result["error"].is_null(), "{file} find: {found}");
        assert!(
            !found_result["items"].as_array().unwrap().is_empty(),
            "{file} find returned no match for {}: {found}",
            fixture.name
        );

        // 3. references — the declaration and its call site are both reported.
        let references = cli(&project, &state, &["references", &address]);
        record(&mut snapshots, "references", &references);
        let reference_result = &references["references"]["results"][0];
        assert!(
            reference_result["error"].is_null(),
            "{file} references: {references}"
        );
        let reference_items = reference_result["items"].as_array().unwrap();
        assert!(
            reference_items.len() >= 2,
            "{file} expected declaration plus call site, got {reference_items:?}"
        );

        // 4. rename preview — a complete plan, and nothing mutated.
        let preview = cli(
            &project,
            &state,
            &["rename", &address, "Renamed", "--preview"],
        );
        record(&mut snapshots, "rename.preview", &preview);
        assert_eq!(preview["ok"], true, "{file} preview: {preview}");
        assert_eq!(preview["preview"], true, "{file} preview: {preview}");
        assert_eq!(preview["applied"], false, "{file} preview: {preview}");
        assert!(
            preview["plan"]["editCount"].as_u64().unwrap_or(0) >= 1,
            "{file} preview produced no edits: {preview}"
        );
        assert_eq!(
            std::fs::read(project.join(file)).unwrap(),
            before,
            "{file} preview mutated the file"
        );

        // 5. rename without preview — approval required, still nothing mutated.
        let prepared = cli(&project, &state, &["rename", &address, "Renamed"]);
        record(&mut snapshots, "rename.prepared", &prepared);
        assert_eq!(prepared["ok"], true, "{file} prepare: {prepared}");
        assert_eq!(
            prepared["approvalRequired"], true,
            "{file} prepare must require approval: {prepared}"
        );
        assert_eq!(prepared["applied"], false, "{file} prepare: {prepared}");
        assert_eq!(
            std::fs::read(project.join(file)).unwrap(),
            before,
            "{file} prepare mutated the file"
        );

        // 6. typed error handling — a malformed address is a typed failure.
        let (code, invalid) = cli_raw(&project, &state, &["references", "not-an-address"]);
        record(&mut snapshots, "error.position_invalid", &invalid);
        assert_ne!(code, 0, "{file} malformed address must fail: {invalid}");
        assert_eq!(
            invalid["error"]["code"], "symbol_position_invalid",
            "{file} wrong error code: {invalid}"
        );

        // 7. an unknown symbol is an empty result, not a server error.
        let missing = cli(&project, &state, &["find", "NoSuchSymbolAnywhere", "--path", file]);
        let missing_result = &missing["find"]["results"][0];
        assert!(
            missing_result["error"].is_null(),
            "{file} unknown symbol must not error: {missing}"
        );
        assert!(
            missing_result["items"].as_array().unwrap().is_empty(),
            "{file} unknown symbol returned matches: {missing}"
        );

        eprintln!(
            "F05 {file}: overview/find/references/rename-contract/errors OK via {}",
            fixture.server
        );
    }

    // 8. lifecycle — deactivate, observe the state, reactivate.
    let disabled = cli(&project, &state, &["disable"]);
    record(&mut snapshots, "disable", &disabled);
    assert_eq!(disabled["ok"], true, "disable: {disabled}");
    let disabled_status = cli(&project, &state, &["status"]);
    let active = disabled_status["status"]["languages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|language| language["active"] == true)
        .count();
    assert_eq!(active, 0, "disable left servers active: {disabled_status}");
    let reenabled = cli(&project, &state, &enable_args);
    assert_eq!(reenabled["ok"], true, "re-enable: {reenabled}");
    eprintln!("F05 lifecycle: disable -> inactive -> re-enable OK");

    // Schema snapshots: the committed contract, not a result count.
    let snapshot_path = repo.join("docs/protocol/symbol-schema-snapshots.txt");
    let rendered: String = snapshots.iter().cloned().collect::<Vec<_>>().join("\n") + "\n";
    if std::env::var("FLINT_UPDATE_SYMBOL_SNAPSHOTS").as_deref() == Ok("1") {
        std::fs::write(&snapshot_path, &rendered).unwrap();
        eprintln!("wrote schema snapshots to {}", snapshot_path.display());
    } else {
        let committed = std::fs::read_to_string(&snapshot_path).unwrap_or_default();
        assert_eq!(
            committed, rendered,
            "symbol schema shape changed; review and regenerate with FLINT_UPDATE_SYMBOL_SNAPSHOTS=1"
        );
        eprintln!(
            "schema snapshots match {} ({} entries)",
            snapshot_path.display(),
            snapshots.len()
        );
    }
}
