pub mod census;

pub use flint_runtime::*;

pub fn fixture_workspace() -> tempfile::TempDir {
    tempfile::tempdir().expect("fixture workspace")
}

#[macro_export]
macro_rules! fixture_child {
    () => {
        std::path::PathBuf::from(env!("CARGO_BIN_EXE_flint-fixture-child"))
    };
}

#[macro_export]
macro_rules! fixture_lsp {
    () => {
        std::path::PathBuf::from(env!("CARGO_BIN_EXE_flint-fixture-lsp"))
    };
}

/// Resolve the fake-LSP fixture binary from outside flint-testkit's own
/// targets, where `CARGO_BIN_EXE_*` is not defined: use the current test's
/// Cargo output directory, building the fixture once per process if needed.
pub fn fixture_lsp_path() -> std::path::PathBuf {
    static FIXTURE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    FIXTURE.get_or_init(resolve_fixture_lsp_path).clone()
}

fn resolve_fixture_lsp_path() -> std::path::PathBuf {
    use std::path::PathBuf;
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_flint-fixture-lsp") {
        let path = PathBuf::from(path);
        if path.exists() {
            return path;
        }
    }
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let executable = std::env::current_exe().expect("current test executable");
    let mut target = executable.parent().expect("test executable directory");
    if matches!(target.file_name().and_then(|name| name.to_str()), Some("deps" | "examples")) {
        target = target.parent().expect("test profile directory");
    }
    #[cfg(windows)]
    let path = target.join("flint-fixture-lsp.exe");
    #[cfg(not(windows))]
    let path = target.join("flint-fixture-lsp");
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("bin")
        .join("flint-fixture-lsp.rs");
    let stale = match (std::fs::metadata(&source), std::fs::metadata(&path)) {
        (Ok(source), Ok(binary)) => source.modified().ok() > binary.modified().ok(),
        _ => true,
    };
    if stale {
        let mut command = std::process::Command::new(
            std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()),
        );
        command.args([
            "build",
            "--offline",
            "--locked",
            "-p",
            "flint-testkit",
            "--bin",
            "flint-fixture-lsp",
        ]).arg("--target-dir").arg(target.parent().expect("Cargo target directory"))
            .current_dir(workspace);
        if target.file_name().is_some_and(|name| name == "release") { command.arg("--release"); }
        let status = command.status()
        .expect("build fake LSP fixture");
        assert!(status.success(), "failed to build flint-fixture-lsp");
    }
    assert!(path.is_file(), "fake LSP binary was not built at {}", path.display());
    path
}
