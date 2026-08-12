use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap()
}

#[test]
fn cargo_metadata_and_path_dependencies_are_workspace_local() {
    let root = root();
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let workspace_root = PathBuf::from(metadata["workspace_root"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(workspace_root, root);
    for package in metadata["packages"].as_array().unwrap() {
        let manifest = PathBuf::from(package["manifest_path"].as_str().unwrap())
            .canonicalize()
            .unwrap();
        assert!(manifest.starts_with(&root), "outside manifest: {}", manifest.display());
        for dependency in package["dependencies"].as_array().unwrap() {
            if let Some(path) = dependency["path"].as_str() {
                let path = PathBuf::from(path).canonicalize().unwrap();
                assert!(path.starts_with(&root), "outside dependency: {}", path.display());
            }
        }
    }
}

#[test]
fn production_effect_constructors_are_confined_to_their_choke_points() {
    let source = root().join("crates/flint-runtime/src");
    let violations = boundary_violations(&source);
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

#[test]
fn boundary_gate_detects_deliberate_temporary_violations() {
    let fixture = tempfile::tempdir().unwrap();
    fs::write(
        fixture.path().join("bad.rs"),
        "fn bad() { let _ = std::process::Command::new(\"x\"); let _ = reqwest::Client::new(); let _ = std::fs::write(\"x\", b\"x\"); }",
    )
    .unwrap();
    let violations = boundary_violations(fixture.path());
    assert_eq!(violations.len(), 3);
}

#[test]
fn tracked_workspace_builds_and_tests_after_unrelated_relocation() {
    if std::env::var_os("FLINT_RELOCATION_CHILD").is_some() {
        return;
    }
    let source = root();
    let destination = tempfile::tempdir().unwrap();
    copy_repository(&source, destination.path()).unwrap();
    let output = Command::new(env!("CARGO"))
        .args(["test", "--workspace", "--offline"])
        .env("FLINT_RELOCATION_CHILD", "1")
        .env("CARGO_TARGET_DIR", destination.path().join("target"))
        .current_dir(destination.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "relocated tests failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn boundary_violations(source: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    for file in rust_files(source) {
        let relative = file.strip_prefix(source).unwrap();
        let text = fs::read_to_string(&file).unwrap_or_default();
        let in_process = relative.starts_with("process");
        let is_filesystem = relative == Path::new("filesystem.rs");
        let is_fetch = relative == Path::new("fetch.rs");
        if !in_process
            && ["std::process::Command", "tokio::process::Command", "CreateProcessW"]
                .iter()
                .any(|needle| text.contains(needle))
        {
            violations.push(format!("process constructor outside process/: {}", relative.display()));
        }
        if !is_fetch
            && ["reqwest::Client", "reqwest::ClientBuilder"]
                .iter()
                .any(|needle| text.contains(needle))
        {
            violations.push(format!("network client outside fetch.rs: {}", relative.display()));
        }
        if !is_filesystem
            && [
                "fs::write(",
                "fs::copy(",
                "fs::rename(",
                "fs::remove_",
                "fs::create_dir",
                "OpenOptions::new()",
            ]
            .iter()
            .any(|needle| text.contains(needle))
        {
            violations.push(format!("filesystem mutation outside filesystem.rs: {}", relative.display()));
        }
        if text.contains("flint-testkit") {
            violations.push(format!("production dependency on testkit: {}", relative.display()));
        }
        if (text.contains("unsafe {") || text.contains("unsafe fn")) && !in_process {
            violations.push(format!("unsafe outside process/: {}", relative.display()));
        }
        if in_process {
            for (offset, _) in text.match_indices("unsafe") {
                let context = text[..offset].lines().rev().take(3).collect::<Vec<_>>().join("\n");
                if !context.contains("Ownership invariant:") {
                    violations.push(format!("unsafe without ownership invariant: {}", relative.display()));
                }
            }
        }
    }
    violations
}

fn rust_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().and_then(|value| value.to_str()) == Some("rs") {
            files.push(path);
        }
    }
    files.sort();
    files
}

fn copy_repository(source: &Path, destination: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if matches!(
            name_text.as_ref(),
            ".git"
                | "target"
                | ".serena"
                | ".planning-local"
                | "docs"
                | "vendor"
                | "the_cave"
        ) || matches!(name_text.as_ref(), "metadata-offline.json" | "vendor-config.txt")
        {
            continue;
        }
        let from = entry.path();
        let to = destination.join(&name);
        if from.is_dir() {
            fs::create_dir_all(&to)?;
            copy_repository(&from, &to)?;
        } else {
            fs::copy(from, to)?;
        }
    }
    Ok(())
}
