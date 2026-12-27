pub mod registry;

#[cfg(not(windows))]
pub(crate) use unix::disk_space_kib;
#[cfg(unix)]
pub(crate) use unix::try_lock_file;
#[cfg(windows)]
pub(crate) use windows::{
    canonical_file_path, delete_on_close, disk_space_kib, file_allocation_and_links,
    file_compressed_storage, file_identity, file_link_count, publish_file, retain_on_close,
    volume_file_id, windows_ordinal_equal,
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

/// A wrapper timeout requests cancellation and awaits its cleanup instead of
/// dropping the running process future. `None` means the wrapper deadline won.
pub(crate) async fn run_until(
    spec: ProcessSpec,
    cancel: &mut oneshot::Receiver<()>,
    observed_limit: u64,
    deadline: Option<std::time::Instant>,
) -> Result<Option<ProcessOutput>, flint_core::FlintError> {
    let Some(deadline) = deadline else {
        return run(spec, cancel, observed_limit).await.map(Some);
    };
    if std::time::Instant::now() >= deadline {
        return Ok(None);
    }
    let (stop, mut stop_rx) = oneshot::channel();
    let process = run(spec, &mut stop_rx, observed_limit);
    tokio::pin!(process);
    tokio::select! {
        biased;
        result = &mut process => result.map(Some),
        _ = &mut *cancel => {
            let _ = stop.send(());
            process.await.map(Some)
        }
        _ = tokio::time::sleep_until(deadline.into()) => {
            let _ = stop.send(());
            // Propagate CleanupFailed; never turn failed cleanup into status 124.
            process.await.map(|_| None)
        }
    }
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
    use std::time::Duration;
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
        .kill_on_drop(true)
        .process_group(0);
    let mut child = command.spawn().map_err(process_io_error)?;
    let pid = child.id().ok_or_else(|| {
        flint_core::FlintError::new(
            flint_core::ErrorCode::CapabilitySpawnFailed,
            "spawned process has no process ID",
        )
    })?;
    let mut group = group::OwnedGroup::new(pid)
        .map_err(|error| cleanup_error("initialize ownership", error))?;
    let registration = registry::Registration::new(
        pid,
        spec.executable
            .file_name()
            .unwrap_or(spec.executable.as_os_str())
            .to_string_lossy()
            .into_owned(),
    );
    let mut stdin = child.stdin.take().expect("piped stdin");
    let mut writer = tokio::spawn(async move {
        if let ProcessStdin::Bytes(bytes) = spec.stdin {
            stdin.write_all(&bytes).await?;
        }
        Ok::<_, std::io::Error>(())
    });
    let mut child_stdout = child.stdout.take().expect("piped stdout");
    let mut child_stderr = child.stderr.take().expect("piped stderr");
    let observed = Arc::new(AtomicU64::new(0));
    let limit_exceeded = Arc::new(AtomicBool::new(false));
    let limit_notice = Arc::new(tokio::sync::Notify::new());
    let stdout_observed = observed.clone();
    let stdout_exceeded = limit_exceeded.clone();
    let stdout_notice = limit_notice.clone();
    let stdout = tokio::spawn(async move {
        read_limited(
            &mut child_stdout,
            observed_limit,
            stdout_observed,
            stdout_exceeded,
            stdout_notice,
        )
        .await
    });
    let stderr_notice = limit_notice.clone();
    let stderr_exceeded = limit_exceeded.clone();
    let stderr = tokio::spawn(async move {
        read_limited(
            &mut child_stderr,
            observed_limit,
            observed,
            stderr_exceeded,
            stderr_notice,
        )
        .await
    });
    // Observe exit without reaping: the root PID is the group-identity anchor
    // until the one supervisor has verified termination of every group member.
    let mut writer_result = None;
    let mut cancelled = false;
    let mut operation_error = None;
    loop {
        tokio::select! {
            biased;
            _ = &mut *cancel => { cancelled = true; break; }
            _ = limit_notice.notified() => break,
            result = &mut writer, if writer_result.is_none() => {
                match result {
                    Ok(Ok(())) => writer_result = Some(()),
                    Ok(Err(error)) => { operation_error = Some(process_io_error(error)); break; }
                    Err(error) => { operation_error = Some(process_join_error(error)); break; }
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(10)) => {
                match group.root_exited() {
                    Ok(true) => break,
                    Ok(false) => {},
                    Err(error) => { operation_error = Some(cleanup_error("observe child exit", error)); break; }
                }
            }
        }
    }
    // The cleanup job owns both the guard and the unreaped child until proof
    // completes. Reader tasks only notify; they never signal a numeric PID.
    let grace = if limit_exceeded.load(std::sync::atomic::Ordering::Acquire) {
        Duration::ZERO
    } else {
        Duration::from_millis(500)
    };
    let cleanup = tokio::task::spawn_blocking(move || {
        let result = group.terminate(grace);
        drop(group);
        drop(registration);
        result.map(|()| child)
    })
    .await
    .map_err(|error| cleanup_error("join cleanup supervisor", std::io::Error::other(error)))?;
    let mut child = match cleanup {
        Ok(child) => child,
        Err(error) => {
            writer.abort();
            stdout.abort();
            stderr.abort();
            return Err(cleanup_error("verify group termination", error));
        }
    };
    let status = child
        .wait()
        .await
        .map_err(|error| cleanup_error("reap child", error))?;
    if writer_result.is_none() && operation_error.is_none() {
        let result = writer.await.map_err(process_join_error)?;
        if !cancelled && !limit_exceeded.load(std::sync::atomic::Ordering::Acquire) {
            result.map_err(process_io_error)?;
        }
    }
    let stdout = stdout
        .await
        .map_err(process_join_error)?
        .map_err(process_io_error)?;
    let stderr = stderr
        .await
        .map_err(process_join_error)?
        .map_err(process_io_error)?;
    if let Some(error) = operation_error {
        return Err(error);
    }
    let output_limit_exceeded = limit_exceeded.load(std::sync::atomic::Ordering::Acquire);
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
    limit_notice: std::sync::Arc<tokio::sync::Notify>,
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
            limit_notice.notify_one();
        }
    }
    Ok(bytes)
}

#[cfg(unix)]
fn cleanup_error(stage: &str, error: std::io::Error) -> flint_core::FlintError {
    flint_core::FlintError::new(
        flint_core::ErrorCode::CleanupFailed,
        format!("{stage}: {error}"),
    )
    .construct("process_group")
    .cleanup(false)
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
mod group;
#[cfg(unix)]
pub mod unix;
#[cfg(windows)]
pub mod windows;

/// Raw OS local-time queries (`find -newermt`'s threshold resolution).
pub mod clock;
