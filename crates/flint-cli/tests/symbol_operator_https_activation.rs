//! Opt-in real stock CLI acquisition; uses pinned local manifests and official
//! upstream URLs. This does NOT prove the unpublished release-manifest route.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn invoke(project: &Path, state: &Path, flags: &[&str], args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_flint-cli"))
        .arg("--json").args(flags).arg("symbols").arg(project)
        .arg("--state-dir").arg(state).args(args).output().unwrap()
}
fn result(output: Output) -> Value {
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)));
    assert!(output.status.success(), "{value}; stderr={}", String::from_utf8_lossy(&output.stderr));
    value
}

fn check_real_language(language: &str, file: &str, text: &str, server: &str, symbol: &str) {
    assert_eq!(std::env::var("FLINT_RUN_REAL_SYMBOL_DOWNLOADS").as_deref(), Ok("1"));
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    let state = area.path().join("state");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join(file), text).unwrap();
    for (name, bytes) in [
        ("package.json", "{\"name\":\"migration-https\",\"private\":true}"),
        ("tsconfig.json", "{\"include\":[\"main.ts\"]}"),
        ("pyproject.toml", "[project]\nname='migration_https'\nversion='0.1.0'\n"),
        ("Cargo.toml", "[package]\nname='migration_https'\nversion='0.1.0'\nedition='2021'\n[lib]\npath='lib.rs'\n"),
    ] { std::fs::write(project.join(name), bytes).unwrap(); }
    let bundle = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packaging/symbols");
    let bundle = bundle.to_str().unwrap();
    assert!(!state.exists(), "must start without installed or cached components");
    let installed = result(invoke(&project, &state, &[], &["install", language, "--download", "--catalog-dir", bundle]));
    assert_eq!(installed["ok"], true, "{installed}");
    let enabled = result(invoke(&project, &state, &[], &["enable", "--language", language]));
    assert!(enabled["status"]["languages"].as_array().unwrap().iter().all(|row| row["error"].is_null()), "{enabled}");
    let overview = result(invoke(&project, &state, &[], &["overview", file]));
    assert_eq!(overview["overview"]["results"][0]["server"]["componentId"], server, "{overview}");
    assert!(overview.to_string().contains(symbol), "{overview}");
    let target = flint_runtime::symbol_supply::native_symbol_target().unwrap();
    let catalog = flint_symbols::parse_catalog(include_str!("../../../packaging/symbols/catalog-embedded-v1.json")).unwrap();
    let record = catalog.select(server, target).unwrap();
    let binary = flint_runtime::symbol_host::ComponentInstaller::new(&state)
        .component_dir(&record.component_id, &record.server_version, &record.target).join(&record.entrypoint);
    let expected = flint_symbols::sha256_hex(&std::fs::read(&binary).unwrap());
    std::fs::write(&binary, b"deliberate integrity drift").unwrap();
    let drift = invoke(&project, &state, &[], &["overview", file]);
    let drift: Value = serde_json::from_slice(&drift.stdout).unwrap();
    assert!(drift.to_string().contains("symbol_component_drift"), "{drift}");
    // HTTPS repair explicitly redownloads: no offline source cache is supplied.
    result(invoke(&project, &state, &[], &["repair", language, "--download", "--catalog-dir", bundle]));
    assert_eq!(flint_symbols::sha256_hex(&std::fs::read(&binary).unwrap()), expected);
    let restored = result(invoke(&project, &state, &[], &["overview", file]));
    assert!(restored.to_string().contains(symbol), "{restored}");
    result(invoke(&project, &state, &[], &["disable"]));
    eprintln!("clean stock operator HTTPS install/activate/drift-refusal/repair passed: {language}");
}

#[test]
#[ignore = "real production CLI HTTPS; FLINT_RUN_REAL_SYMBOL_DOWNLOADS=1"]
fn stock_operator_typescript_https_install_activate_repair() {
    check_real_language("typescript", "main.ts", "export function Greeting(name: string): string { return name; }\n", "typescript-language-server", "Greeting");
}
#[test]
#[ignore = "real production CLI HTTPS; FLINT_RUN_REAL_SYMBOL_DOWNLOADS=1"]
fn stock_operator_python_https_install_activate_repair() {
    check_real_language("python", "main.py", "def greeting(name: str) -> str:\n    return name\n", "pyright", "greeting");
}
#[test]
#[ignore = "real production CLI HTTPS toolchain download; FLINT_RUN_REAL_SYMBOL_DOWNLOADS=1"]
fn stock_operator_rust_https_install_activate_repair() {
    check_real_language("rust", "lib.rs", "pub fn greeting(name: &str) -> String { name.to_string() }\n", "rust-analyzer", "greeting");
}
