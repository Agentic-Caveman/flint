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
/// targets, where `CARGO_BIN_EXE_*` is not defined: fall back to the
/// workspace target directory, building the fixture once if it is missing.
pub fn fixture_lsp_path() -> std::path::PathBuf {
    use std::path::PathBuf;
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_flint-fixture-lsp") {
        let path = PathBuf::from(path);
        if path.exists() {
            return path;
        }
    }
    let mut target = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    target.pop(); // flint-testkit -> crates
    target.pop(); // crates -> workspace root
    target.push("target");
    target.push("debug");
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
        let status = std::process::Command::new(
            std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()),
        )
        .args([
            "build",
            "--offline",
            "--locked",
            "-p",
            "flint-testkit",
            "--bin",
            "flint-fixture-lsp",
        ])
        .current_dir(
            target
                .parent()
                .and_then(std::path::Path::parent)
                .unwrap_or_else(|| std::path::Path::new(".")),
        )
        .status()
        .expect("build fake LSP fixture");
        assert!(status.success(), "failed to build flint-fixture-lsp");
    }
    path
}
