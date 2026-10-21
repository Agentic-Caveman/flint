//! F04 delivery acceptance only; not F05 semantic or F06 platform certification.
//! Run only after approved R2 publication and reviewed embedded-catalog admission.
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn invoke(project: &Path, state: &Path, args: &[&str]) -> Output {
    // Deliberately no --catalog-dir, --source-cache, origin override, or supplied runtime.
    Command::new(env!("CARGO_BIN_EXE_flint-cli"))
        .arg("--json")
        .arg("symbols")
        .arg(project)
        .arg("--state-dir")
        .arg(state)
        .args(args)
        .output()
        .unwrap()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn success(output: Output) -> Value {
    let value = json(&output);
    assert!(
        output.status.success(),
        "{value}; stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    value
}

#[test]
#[ignore = "requires approved R2 publication, catalog admission, FLINT_RUN_R2_SYMBOL_DOWNLOADS=1"]
fn default_r2_four_language_install_activate_and_repair() {
    assert_eq!(
        std::env::var("FLINT_RUN_R2_SYMBOL_DOWNLOADS").as_deref(),
        Ok("1")
    );
    let active = flint_runtime::symbol_supply::load_active_catalog(None).unwrap();
    let origin = flint_runtime::symbol_supply::SYMBOL_COMPONENT_RELEASE_ORIGIN;
    assert_eq!(
        origin,
        "https://dl.agenticcaveman.com/flint/symbol-components-v1.0.0"
    );
    for row in &active.catalog.records {
        let flint_symbols::ArtifactSource::Https(url) = &row.artifact_source else {
            panic!(
                "catalog not yet admitted for HTTPS: {} {}",
                row.component_id, row.target
            );
        };
        if row.component_id == "gopls" {
            assert!(url.starts_with(&format!("{origin}/")));
        }
    }
    let target = flint_runtime::symbol_supply::native_symbol_target().unwrap();
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    let state = area.path().join("state");
    std::fs::create_dir(&project).unwrap();
    for (name, text) in [
        ("go.mod", "module example.com/r2delivery\n\ngo 1.26.0\n"),
        ("main.go", "package delivery\nfunc Greeting(name string) string { return name }\n"),
        ("package.json", "{\"name\":\"r2-delivery\",\"private\":true}"),
        ("tsconfig.json", "{\"include\":[\"main.ts\"]}"),
        ("main.ts", "export function Greeting(name: string): string { return name; }\n"),
        ("pyproject.toml", "[project]\nname='r2_delivery'\nversion='0.1.0'\n"),
        ("main.py", "def greeting(name: str) -> str:\n    return name\n"),
        ("Cargo.toml", "[package]\nname='r2_delivery'\nversion='0.1.0'\nedition='2021'\n[lib]\npath='lib.rs'\n"),
        ("lib.rs", "pub fn greeting(name: &str) -> String { name.to_string() }\n"),
    ] {
        std::fs::write(project.join(name), text).unwrap();
    }
    assert!(
        !state.exists(),
        "installation must not reuse prior managed components"
    );
    for language in ["go", "typescript", "python", "rust"] {
        let installed = success(invoke(
            &project,
            &state,
            &["install", language, "--download"],
        ));
        assert_eq!(installed["ok"], true, "{installed}");
    }
    let enabled = success(invoke(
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
    ));
    let languages = enabled["status"]["languages"].as_array().unwrap();
    assert_eq!(languages.len(), 4, "{enabled}");
    assert!(
        languages.iter().all(|row| row["error"].is_null()),
        "{enabled}"
    );
    for (language, file, server, symbol) in [
        ("go", "main.go", "gopls", "Greeting"),
        (
            "typescript",
            "main.ts",
            "typescript-language-server",
            "Greeting",
        ),
        ("python", "main.py", "pyright", "greeting"),
        ("rust", "lib.rs", "rust-analyzer", "greeting"),
    ] {
        let check = |value: Value| {
            let result = &value["overview"]["results"][0];
            assert!(result["error"].is_null(), "{value}");
            assert_eq!(result["server"]["componentId"], server, "{value}");
            assert!(
                result["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["name"] == symbol),
                "{value}"
            );
        };
        check(success(invoke(&project, &state, &["overview", file])));
        let record = active.catalog.select(server, target).unwrap();
        let entrypoint = flint_runtime::symbol_host::ComponentInstaller::new(&state)
            .component_dir(server, &record.server_version, target)
            .join(&record.entrypoint);
        let expected = flint_symbols::sha256_hex(&std::fs::read(&entrypoint).unwrap());
        std::fs::write(&entrypoint, b"deliberate release acceptance drift").unwrap();
        let drift = json(&invoke(&project, &state, &["overview", file]));
        assert!(
            drift.to_string().contains("symbol_component_drift"),
            "{drift}"
        );
        success(invoke(
            &project,
            &state,
            &["repair", language, "--download"],
        ));
        assert_eq!(
            flint_symbols::sha256_hex(&std::fs::read(&entrypoint).unwrap()),
            expected
        );
        check(success(invoke(&project, &state, &["overview", file])));
    }
    success(invoke(&project, &state, &["disable"]));
}
