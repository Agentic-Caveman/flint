use std::{fs, path::Path};

pub fn allows_workspace(root: &Path, candidate: &Path) -> bool {
    let Ok(root) = fs::canonicalize(root) else {
        return false;
    };
    let Ok(candidate) = crate::filesystem::canonicalize_for_create(candidate) else {
        return false;
    };
    candidate.starts_with(root)
}
