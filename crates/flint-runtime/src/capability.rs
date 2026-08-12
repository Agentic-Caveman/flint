use std::path::Path;

pub fn require_absolute(path: &Path) -> Result<(), flint_core::FlintError> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(flint_core::FlintError::new(
            flint_core::ErrorCode::InvalidPath,
            "capability executable must be absolute",
        ))
    }
}
