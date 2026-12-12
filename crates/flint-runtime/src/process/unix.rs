//! Unix process ownership invariant. The implementation lives at the common
//! `process::run` choke point so no other runtime module can launch a process.

use std::path::Path;

pub const OWNERSHIP_INVARIANT: &str =
    "every spawned child belongs to the Flint-owned process group";

#[cfg(unix)]
pub(crate) fn try_lock_file(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    // Ownership invariant: the borrowed descriptor stays open, holding the lock until close.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
pub(crate) fn disk_space_kib(_path: &Path) -> Result<(u64, u64, u64), std::io::Error> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "disk-space queries are not implemented for this platform",
    ))
}
