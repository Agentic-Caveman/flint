pub mod registry;

#[cfg(not(windows))]
pub(crate) use unix::disk_space_kib;
#[cfg(unix)]
pub(crate) use unix::try_lock_file;
#[cfg(windows)]
pub(crate) use windows::{
    canonical_file_path, delete_on_close, disk_space_kib, file_identity, file_link_count,
    publish_file, retain_on_close, windows_ordinal_equal,
};

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use tokio::sync::oneshot;

#[derive(Debug, Clone)]
pub struct ProcessSpec {
    pub executable: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub environment: BTreeMap<OsString, OsString>,
    pub stdin: ProcessStdin,
}

#[derive(Debug, Clone)]
pub enum ProcessStdin {
    Closed,
    Bytes(Vec<u8>),
}

#[derive(Debug)]
pub struct ProcessOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
    pub cancelled: bool,
    pub output_limit_exceeded: bool,
}

/// Spec §14.1.1 — canonical form is for deciding, not for executing.
///
/// `fs::canonicalize` returns the extended-length `\\?\` form on Windows. That form
/// is correct for identity, containment, and grant keys, and it is wrong for the
/// operating system: a child launched with it as its working directory inherits a
/// string many runtimes cannot resolve relative paths against. Critically the spawn
/// itself still *succeeds*, so the mistake never surfaces as a spawn error — it
/// surfaces as an unrelated fault inside the child (a missing file, a corrupt
/// dependency tree).
///
/// True on every non-Windows target, so callers need no `cfg`.
pub fn is_canonical_extended_length(path: &Path) -> bool {
    cfg!(windows) && path.to_string_lossy().starts_with(r"\\?\")
}

/// Convert a path to the form handed to the operating system.
///
/// Apply at the boundary — the call that launches the process, or builds an argument
/// naming a path (`git -C <dir>`) — and nowhere earlier. Converting at the source
/// would weaken identity: two spellings of one directory stop comparing equal and
/// containment silently loosens.
pub fn host_execution_form(path: &Path) -> PathBuf {
    if !cfg!(windows) {
        return path.to_path_buf();
    }
    let raw = path.to_string_lossy();
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match raw.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path.to_path_buf(),
    }
}

pub fn validate_spec(spec: &ProcessSpec) -> Result<(), flint_core::FlintError> {
    if !spec.executable.is_absolute() {
        return Err(flint_core::FlintError::new(
            flint_core::ErrorCode::InvalidPath,
            "external executable must be absolute",
        )
        .construct("executable"));
    }
    // Fail closed at the choke point every spawn implementation passes through,
    // whatever launch API it later chooses. A spec that reaches the OS carrying a
    // canonical cwd cannot be detected by the spawn's own return value.
    if is_canonical_extended_length(&spec.cwd) {
        return Err(flint_core::FlintError::new(
            flint_core::ErrorCode::InvalidPath,
            "working directory is in canonical extended-length form; convert with host_execution_form before launching",
        )
        .construct("cwd")
        .with_steer(
            flint_core::Steer::new("convert_to_host_execution_form")
                .detail("spec", "14.1.1")
                .detail("cwd", spec.cwd.to_string_lossy()),
        ));
    }
    Ok(())
}

pub async fn run(
    spec: ProcessSpec,
    cancel: &mut oneshot::Receiver<()>,
    observed_limit: u64,
) -> Result<ProcessOutput, flint_core::FlintError> {
    validate_spec(&spec)?;
    run_platform(spec, cancel, observed_limit).await
}

#[cfg(windows)]
async fn run_platform(
    spec: ProcessSpec,
    cancel: &mut oneshot::Receiver<()>,
    observed_limit: u64,
) -> Result<ProcessOutput, flint_core::FlintError> {
    windows::run(spec, cancel, observed_limit).await
}

#[cfg(unix)]
async fn run_platform(
    spec: ProcessSpec,
    cancel: &mut oneshot::Receiver<()>,
    observed_limit: u64,
) -> Result<ProcessOutput, flint_core::FlintError> {
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::sync::Arc;
    use tokio::io::AsyncWriteExt;

    let mut command = tokio::process::Command::new(&spec.executable);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .env_clear()
        .envs(&spec.environment)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Ownership invariant: this callback runs in the child before exec and makes that child the owner of its new process group.
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = command.spawn().map_err(process_io_error)?;
    let pid = child.id().ok_or_else(|| {
        flint_core::FlintError::new(
            flint_core::ErrorCode::CapabilitySpawnFailed,
            "spawned process has no process ID",
        )
    })? as i32;
    let group = ProcessGroup(pid);
    let _registration = registry::Registration::new(
        pid as u32,
        spec.executable
            .file_name()
            .unwrap_or(spec.executable.as_os_str())
            .to_string_lossy()
            .into_owned(),
    );
    let mut stdin = child.stdin.take().expect("piped stdin");
    match spec.stdin {
        ProcessStdin::Closed => drop(stdin),
        ProcessStdin::Bytes(bytes) => {
            stdin.write_all(&bytes).await.map_err(process_io_error)?;
            drop(stdin);
        }
    }
    let mut child_stdout = child.stdout.take().expect("piped stdout");
    let mut child_stderr = child.stderr.take().expect("piped stderr");
    let observed = Arc::new(AtomicU64::new(0));
    let limit_exceeded = Arc::new(AtomicBool::new(false));
    let stdout_observed = observed.clone();
    let stdout_exceeded = limit_exceeded.clone();
    let stdout = tokio::spawn(async move {
        read_limited(
            &mut child_stdout,
            observed_limit,
            stdout_observed,
            stdout_exceeded,
            pid,
        )
        .await
    });
    let stderr = tokio::spawn(async move {
        read_limited(
            &mut child_stderr,
            observed_limit,
            observed,
            limit_exceeded.clone(),
            pid,
        )
        .await
    });
    let (status, cancelled) = tokio::select! {
        status = child.wait() => (status.map_err(process_io_error)?, false),
        _ = cancel => {
            group.signal(libc::SIGTERM)?;
            let status = match tokio::time::timeout(std::time::Duration::from_millis(500), child.wait()).await {
                Ok(status) => status.map_err(process_io_error)?,
                Err(_) => { group.signal(libc::SIGKILL)?; child.wait().await.map_err(process_io_error)? }
            };
            (status, true)
        }
    };
    group.cleanup().await?;
    let stdout = stdout
        .await
        .map_err(process_join_error)?
        .map_err(process_io_error)?;
    let stderr = stderr
        .await
        .map_err(process_join_error)?
        .map_err(process_io_error)?;
    let output_limit_exceeded = stdout.len() as u64 + stderr.len() as u64 > observed_limit;
    Ok(ProcessOutput {
        stdout,
        stderr,
        exit_code: status.code().unwrap_or(128 + libc::SIGKILL),
        cancelled,
        output_limit_exceeded,
    })
}

#[cfg(unix)]
async fn read_limited<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    limit: u64,
    observed: std::sync::Arc<std::sync::atomic::AtomicU64>,
    exceeded: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pid: i32,
) -> std::io::Result<Vec<u8>> {
    use std::sync::atomic::Ordering;
    use tokio::io::AsyncReadExt;
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
        if observed
            .fetch_add(read as u64, Ordering::Relaxed)
            .saturating_add(read as u64)
            > limit
            && !exceeded.swap(true, Ordering::Relaxed)
        {
            // Ownership invariant: the negative PID targets only the process group created for this owned child.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    Ok(bytes)
}

#[cfg(unix)]
struct ProcessGroup(i32);

#[cfg(unix)]
impl ProcessGroup {
    fn signal(&self, signal: i32) -> Result<bool, flint_core::FlintError> {
        // Ownership invariant: `self.0` is the root PID of the process group created and retained by this supervisor.
        if unsafe { libc::kill(-self.0, signal) } == 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(false);
        }
        Err(
            flint_core::FlintError::new(flint_core::ErrorCode::CleanupFailed, error.to_string())
                .construct("process_group")
                .cleanup(false),
        )
    }
    async fn cleanup(&self) -> Result<(), flint_core::FlintError> {
        if self.signal(libc::SIGTERM)? {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            self.signal(libc::SIGKILL)?;
        }
        Ok(())
    }
}

#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        // Ownership invariant: drop may signal only the process group represented by this owned guard.
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}

#[cfg(unix)]
fn process_io_error(error: std::io::Error) -> flint_core::FlintError {
    flint_core::FlintError::new(
        flint_core::ErrorCode::CapabilitySpawnFailed,
        error.to_string(),
    )
    .construct("external_process")
}

#[cfg(unix)]
fn process_join_error(error: tokio::task::JoinError) -> flint_core::FlintError {
    flint_core::FlintError::new(flint_core::ErrorCode::InternalError, error.to_string())
        .construct("process_output")
}

#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;

/// Raw OS local-time queries (`find -newermt`'s threshold resolution).
pub mod clock;
