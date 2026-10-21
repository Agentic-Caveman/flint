//! F04 installation/activation smoke test, not F05 semantic conformance.
//! Requires the operator-materialized repository bundle and source cache.
use std::path::{Path, PathBuf};
use std::process::Command;

fn cli(project: &Path, state: &Path, args: &[&str]) -> serde_json::Value {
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
    assert!(
        output.status.success(),
        "{args:?}: {text}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_str(&text).expect("one CLI JSON result")
}

#[test]
#[ignore = "requires FLINT_RUN_REAL_SYMBOLS=1 and the materialized production bundle"]
fn all_four_production_servers_install_activate_and_return_real_symbols() {
    assert_eq!(std::env::var("FLINT_RUN_REAL_SYMBOLS").as_deref(), Ok("1"));
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let standalone_bundle = std::env::var_os("FLINT_TEST_OFFLINE_BUNDLE").map(PathBuf::from);
    let bundle = standalone_bundle
        .clone()
        .unwrap_or_else(|| repo.join("packaging/symbols"));
    let cache = repo.join("target/symbol-source-cache");
    assert!(bundle.join("catalog-v1.json").is_file());
    if standalone_bundle.is_none() {
        assert!(cache.is_dir());
    }
    let area = tempfile::tempdir_in(repo.join("target")).unwrap();
    let project = area.path().join("project");
    let state = area.path().join("state");
    std::fs::create_dir(&project).unwrap();
    for (path, bytes) in [
        ("go.mod", "module example.com/flintf04\n\ngo 1.26.0\n"),
        ("main.go", "package f04\n\nfunc Greeting(name string) string { return \"Hello \" + name }\n"),
        ("package.json", "{\"name\":\"f04-fixture\",\"private\":true}\n"),
        ("tsconfig.json", "{\"compilerOptions\":{\"target\":\"ES2020\",\"strict\":true},\"include\":[\"main.ts\"]}\n"),
        ("main.ts", "export function Greeting(name: string): string { return \"Hello \" + name; }\n"),
        ("pyproject.toml", "[project]\nname = \"f04-fixture\"\nversion = \"0.1.0\"\n"),
        ("main.py", "def greeting(name: str) -> str:\n    return \"Hello \" + name\n"),
        ("Cargo.toml", "[package]\nname = \"f04_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[lib]\npath = \"lib.rs\"\n"),
        ("lib.rs", "pub fn greeting(name: &str) -> String { format!(\"Hello {name}\") }\n"),
    ] { std::fs::write(project.join(path), bytes).unwrap(); }
    let bundle_text = bundle.to_str().unwrap();
    let cache_text = cache.to_str().unwrap();
    for language in ["go", "typescript", "python", "rust"] {
        let mut args = vec!["install", language, "--catalog-dir", bundle_text];
        if standalone_bundle.is_none() {
            args.extend(["--source-cache", cache_text]);
        }
        let value = cli(&project, &state, &args);
        assert_eq!(value["ok"], true);
        eprintln!("installed real {language}: {value}");
    }
    let enabled = cli(
        &project,
        &state,
        &[
            "enable",
            "--language",
            "go",
            "--language",
            "typescript",
            "--language",
            "python",
            "--language",
            "rust",
        ],
    );
    let languages = enabled["status"]["languages"].as_array().unwrap();
    assert_eq!(languages.len(), 4);
    for language in languages {
        assert!(language["error"].is_null(), "{enabled}");
    }
    eprintln!("activated real servers: {enabled}");
    for (file, name, server) in [
        ("main.go", "Greeting", "gopls"),
        ("main.ts", "Greeting", "typescript-language-server"),
        ("main.py", "greeting", "pyright"),
        ("lib.rs", "greeting", "rust-analyzer"),
    ] {
        let value = cli(&project, &state, &["overview", file]);
        let result = &value["overview"]["results"][0];
        assert!(result["error"].is_null(), "{file}: {value}");
        assert_eq!(result["server"]["componentId"], server, "{value}");
        assert!(
            result["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["name"] == name),
            "{file}: {value}"
        );
        eprintln!("real overview {file}: {value}");
    }
    // Corrupt a real installed binary, demonstrate refusal, then repair from
    // the bundle. No build cache is passed in standalone-bundle mode.
    let catalog = flint_symbols::parse_catalog(
        &std::fs::read_to_string(bundle.join("catalog-v1.json")).unwrap(),
    )
    .unwrap();
    let record = catalog
        .select(
            "gopls",
            flint_runtime::symbol_supply::native_symbol_target().unwrap(),
        )
        .unwrap();
    let binary = flint_runtime::symbol_host::ComponentInstaller::new(&state)
        .component_dir(&record.component_id, &record.server_version, &record.target)
        .join(&record.entrypoint);
    let expected = flint_symbols::sha256_hex(&std::fs::read(&binary).unwrap());
    std::fs::write(&binary, b"deliberate test drift").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_flint-cli"))
        .arg("--json")
        .arg("symbols")
        .arg(&project)
        .arg("--state-dir")
        .arg(&state)
        .args(["overview", "main.go"])
        .output()
        .unwrap();
    let refused: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        refused.to_string().contains("symbol_component_drift"),
        "{refused}"
    );
    let mut args = vec!["repair", "go", "--catalog-dir", bundle_text];
    if standalone_bundle.is_none() {
        args.extend(["--source-cache", cache_text]);
    }
    let repaired = cli(&project, &state, &args);
    assert_eq!(repaired["ok"], true);
    assert_eq!(
        flint_symbols::sha256_hex(&std::fs::read(&binary).unwrap()),
        expected
    );
    let restored = cli(&project, &state, &["overview", "main.go"]);
    assert!(
        restored["overview"]["results"][0]["error"].is_null(),
        "{restored}"
    );
    assert_eq!(cli(&project, &state, &["disable"])["enabled"], false);
}
