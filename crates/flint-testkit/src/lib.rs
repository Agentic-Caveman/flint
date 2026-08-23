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
