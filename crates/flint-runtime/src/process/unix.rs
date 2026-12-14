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

#[cfg(unix)]
pub(crate) fn disk_space_kib(path: &Path) -> Result<(u64, u64, u64), std::io::Error> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in disk path"))?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // Ownership invariant: the path is NUL-terminated, and the output slot is writable for this call.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // Ownership invariant: statvfs returned success and initialized the output structure.
    let stats = unsafe { stats.assume_init() };
    let size = u128::from(stats.f_frsize);
    let kib = |blocks| u64::try_from(u128::from(blocks) * size / 1024).unwrap_or(u64::MAX);
    Ok((
        kib(stats.f_blocks),
        kib(stats.f_blocks.saturating_sub(stats.f_bfree)),
        kib(stats.f_bavail),
    ))
}

#[cfg(unix)]
pub(super) fn terminate_owned_pid(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // Ownership invariant: the registry holds its lock and has verified this positive owned child PID; never signal a group or arbitrary PID here.
    unsafe { libc::kill(pid, libc::SIGTERM) == 0 }
}
