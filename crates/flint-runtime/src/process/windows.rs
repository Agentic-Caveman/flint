//! Windows process ownership is isolated here. The supervisor creates the child
//! suspended, assigns it to a kill-on-close Job Object, and only then resumes it.

use super::{ProcessOutput, ProcessSpec, ProcessStdin};
use flint_core::{ErrorCode, FlintError};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::oneshot;
use windows_sys::Win32::Foundation::{
    CloseHandle, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject,
    CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, INFINITE, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOW,
};

pub const OWNERSHIP_INVARIANT: &str = "every spawned child belongs to the Flint-owned Job Object";

// The Standalone Windows process route gives CreateProcessW an exact
// application filename. Recognize native images, not shell associations,
// PATHEXT wrappers, or execution aliases. This is advice only: it does not
// launch, change a grant, or replace spawn-time OS/policy/digest checks.
#[cfg(windows)]
pub(crate) fn windows_pinned_native(path: &std::path::Path) -> bool {
    use std::{fs, os::windows::fs::MetadataExt};
    use windows_sys::Win32::Storage::FileSystem::{GetBinaryTypeW, FILE_ATTRIBUTE_REPARSE_POINT};

    if !path.is_absolute()
        || path.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("cmd")
                || ext.eq_ignore_ascii_case("bat")
                || ext.eq_ignore_ascii_case("ps1")
        })
    {
        return false;
    }
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        && !metadata.file_type().is_symlink()
    {
        return false;
    }
    if !path.is_file() {
        return false;
    }
    let mut magic = [0u8; 2];
    if fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_err()
        || &magic != b"MZ"
    {
        return false;
    }
    let filename: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut kind = 0;
    // SAFETY: filename is NUL-terminated and both it and the output pointer
    // are valid for this call. GetBinaryTypeW only inspects the image.
    // Ownership invariant: both filename and the writable output slot outlive the call.
    (unsafe { GetBinaryTypeW(filename.as_ptr(), &mut kind) }) != 0 && matches!(kind, 0 | 6)
    // SCS_32BIT_BINARY / SCS_64BIT_BINARY
}

pub(crate) fn publish_file(
    source: &[u16],
    destination: &[u16],
    replace: bool,
) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    if source.last() != Some(&0) || destination.last() != Some(&0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "unterminated Windows path",
        ));
    }
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if replace {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    // Ownership invariant: both pointers name NUL-terminated buffers borrowed for this call.
    let status = unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), flags) };
    if status == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[link(name = "kernel32")]
// Ownership invariant: the caller supplies lengths bounded by the borrowed UTF-16 slices.
unsafe extern "system" {
    fn CompareStringOrdinal(
        left: *const u16,
        left_len: i32,
        right: *const u16,
        right_len: i32,
        ignore_case: i32,
    ) -> i32;
}

pub(crate) fn windows_ordinal_equal(left: &[u16], right: &[u16]) -> bool {
    let (Ok(left_len), Ok(right_len)) = (i32::try_from(left.len()), i32::try_from(right.len()))
    else {
        return false;
    };
    // Ownership invariant: both pointers and lengths are from live borrowed slices.
    let order =
        unsafe { CompareStringOrdinal(left.as_ptr(), left_len, right.as_ptr(), right_len, 1) };
    order == 2
}

fn file_information(
    file: &std::fs::File,
) -> std::io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // Ownership invariant: file owns this live handle, and info is writable for the duration of the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(info)
}

/// Query an already-open object, as for file_information above. Attribute
/// reads require no new path lookup and cannot expand the caller's access.
pub(crate) fn file_allocation_and_links(file: &std::fs::File) -> std::io::Result<(u64, u32)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileStandardInfo, GetFileInformationByHandleEx, FILE_STANDARD_INFO,
    };
    let mut info = FILE_STANDARD_INFO::default();
    // Ownership invariant: file is borrowed and live; info is a writable FILE_STANDARD_INFO of exactly the supplied size.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((storage_bytes(info.AllocationSize)?, info.NumberOfLinks))
}

/// Physical storage of a compressed or sparse entry. For an ordinary file,
/// use the standard allocation above: uncompressed stream length is not allocation.
pub(crate) fn file_compressed_storage(file: &std::fs::File) -> std::io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileCompressionInfo, GetFileInformationByHandleEx, FILE_COMPRESSION_INFO,
    };
    let mut info = FILE_COMPRESSION_INFO::default();
    // Ownership invariant: file is borrowed and live; info is a writable FILE_COMPRESSION_INFO of exactly the supplied size.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileCompressionInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_COMPRESSION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    storage_bytes(info.CompressedFileSize)
}

fn storage_bytes(n: i64) -> std::io::Result<u64> {
    u64::try_from(n).map_err(|_| std::io::Error::other("invalid filesystem allocation"))
}

/// Full file ID for filesystems that can report a 128-bit object identity.
pub(crate) fn volume_file_id(file: &std::fs::File) -> std::io::Result<(u64, u128)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };
    let mut info = FILE_ID_INFO::default();
    // Ownership invariant: file is borrowed and live; info is a writable FILE_ID_INFO of exactly the supplied size.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((
        info.VolumeSerialNumber,
        u128::from_le_bytes(info.FileId.Identifier),
    ))
}

pub(crate) fn file_identity(file: &std::fs::File) -> std::io::Result<(u64, u64)> {
    let info = file_information(file)?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((u64::from(info.dwVolumeSerialNumber), index))
}

pub(crate) fn file_link_count(file: &std::fs::File) -> std::io::Result<u32> {
    Ok(file_information(file)?.nNumberOfLinks)
}

pub(crate) fn canonical_file_path(file: &std::fs::File) -> std::io::Result<std::path::PathBuf> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;

    let mut buffer = vec![0u16; 512];
    loop {
        // Ownership invariant: the file handle stays live and buffer is writable for the advertised length.
        let written = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                0,
            )
        } as usize;
        if written == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if written < buffer.len() {
            return Ok(OsString::from_wide(&buffer[..written]).into());
        }
        buffer.resize(written + 1, 0);
    }
}

pub(crate) fn delete_on_close(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };

    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // Ownership invariant: the live file handle and disposition buffer remain valid during the call.
    let status = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if status == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) fn retain_on_close(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfoEx, SetFileInformationByHandle, FILE_DISPOSITION_FLAG_ON_CLOSE,
        FILE_DISPOSITION_INFO_EX,
    };
    let disposition = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_ON_CLOSE,
    };
    // Ownership invariant: the creation handle and disposition buffer stay alive throughout the call.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            (&disposition as *const FILE_DISPOSITION_INFO_EX).cast(),
            size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub async fn run(
    spec: ProcessSpec,
    cancel: &mut oneshot::Receiver<()>,
    observed_limit: u64,
) -> Result<ProcessOutput, FlintError> {
    // Ownership invariant: `spawn` returns each live HANDLE exactly once to the owning wrappers below.
    let spawned = unsafe { spawn(&spec)? };
    // C46: the child joins Flint's own registry for ps/kill. The guard
    // removes the entry on every completion path, so a finished child is
    // never signalable and a recycled pid is never mistaken for a live one.
    // Ownership invariant: `spawned.process` is the live HANDLE uniquely owned by `spawned`; GetProcessId only reads it.
    let pid =
        unsafe { windows_sys::Win32::System::Threading::GetProcessId(spawned.process as HANDLE) };
    let _registration = super::registry::Registration::new(
        pid,
        spec.executable
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    let process = spawned.process as usize;
    let job = Job(spawned.job as usize);
    let stdout_handle = spawned.stdout as usize;
    let stderr_handle = spawned.stderr as usize;
    let stdin_handle = spawned.stdin as usize;
    let observed = Arc::new(AtomicU64::new(0));
    let limit_exceeded = Arc::new(AtomicBool::new(false));
    let stdout_observed = observed.clone();
    let stdout_exceeded = limit_exceeded.clone();
    let stdout_job = job.0;
    let stdout = tokio::task::spawn_blocking(move || {
        read_handle(
            stdout_handle as HANDLE,
            observed_limit,
            stdout_observed,
            stdout_exceeded,
            stdout_job,
        )
    });
    let stderr_observed = observed;
    let stderr_exceeded = limit_exceeded.clone();
    let stderr_job = job.0;
    let stderr = tokio::task::spawn_blocking(move || {
        read_handle(
            stderr_handle as HANDLE,
            observed_limit,
            stderr_observed,
            stderr_exceeded,
            stderr_job,
        )
    });
    let stdin =
        tokio::task::spawn_blocking(move || write_handle(stdin_handle as HANDLE, spec.stdin));
    let mut wait = tokio::task::spawn_blocking(move || wait_for_process(process));

    let (exit_code, cancelled) = tokio::select! {
        result = &mut wait => (result.map_err(join_error)??, false),
        _ = cancel => {
            job.terminate();
            let code = wait.await.map_err(join_error)??;
            (code, true)
        }
    };
    drop(job);
    stdin.await.map_err(join_error)??;
    let stdout = stdout.await.map_err(join_error)??;
    let stderr = stderr.await.map_err(join_error)??;
    Ok(ProcessOutput {
        stdout,
        stderr,
        exit_code,
        cancelled,
        output_limit_exceeded: limit_exceeded.load(Ordering::Relaxed),
    })
}

struct Spawned {
    process: HANDLE,
    job: HANDLE,
    stdin: HANDLE,
    stdout: HANDLE,
    stderr: HANDLE,
}

struct Job(usize);

impl Job {
    fn terminate(&self) {
        // Ownership invariant: this Job HANDLE is uniquely owned by `self` until Drop closes it.
        unsafe {
            TerminateJobObject(self.0 as HANDLE, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // Ownership invariant: this is the unique close for the Job HANDLE retained by this guard.
        unsafe {
            CloseHandle(self.0 as HANDLE);
        }
    }
}

// Ownership invariant: every raw HANDLE created here is closed on failure or transferred exactly once in `Spawned`.
unsafe fn spawn(spec: &ProcessSpec) -> Result<Spawned, FlintError> {
    let job = CreateJobObjectW(null(), null());
    if job.is_null() {
        return Err(last_error("create process job"));
    }
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if SetInformationJobObject(
        job,
        JobObjectExtendedLimitInformation,
        &limits as *const _ as _,
        size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
    ) == 0
    {
        CloseHandle(job);
        return Err(last_error("configure process job"));
    }

    let mut stdin_read = null_mut();
    let mut stdin_write = null_mut();
    let mut stdout_read = null_mut();
    let mut stdout_write = null_mut();
    let mut stderr_read = null_mut();
    let mut stderr_write = null_mut();
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    if CreatePipe(&mut stdin_read, &mut stdin_write, &security, 0) == 0
        || CreatePipe(&mut stdout_read, &mut stdout_write, &security, 0) == 0
        || CreatePipe(&mut stderr_read, &mut stderr_write, &security, 0) == 0
    {
        close_many(&[
            job,
            stdin_read,
            stdin_write,
            stdout_read,
            stdout_write,
            stderr_read,
            stderr_write,
        ]);
        return Err(last_error("create process pipes"));
    }
    for handle in [stdin_write, stdout_read, stderr_read] {
        if SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) == 0 {
            close_many(&[
                job,
                stdin_read,
                stdin_write,
                stdout_read,
                stdout_write,
                stderr_read,
                stderr_write,
            ]);
            return Err(last_error("configure process pipes"));
        }
    }

    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESTDHANDLES,
        hStdInput: stdin_read,
        hStdOutput: stdout_write,
        hStdError: stderr_write,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    let executable = wide_null(spec.executable.as_os_str());
    let cwd = wide_null(spec.cwd.as_os_str());
    let mut command_line = command_line(&spec.executable, &spec.args);
    let environment = environment_block(&spec.environment);
    let created = CreateProcessW(
        executable.as_ptr(),
        command_line.as_mut_ptr(),
        null(),
        null(),
        1,
        CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
        environment.as_ptr() as _,
        cwd.as_ptr(),
        &startup,
        &mut process,
    );
    close_many(&[stdin_read, stdout_write, stderr_write]);
    if created == 0 {
        close_many(&[job, stdin_write, stdout_read, stderr_read]);
        return Err(last_error("spawn external process"));
    }
    if AssignProcessToJobObject(job, process.hProcess) == 0 {
        let error = last_error("assign external process to job");
        TerminateProcess(process.hProcess, 1);
        WaitForSingleObject(process.hProcess, INFINITE);
        close_many(&[
            process.hThread,
            process.hProcess,
            job,
            stdin_write,
            stdout_read,
            stderr_read,
        ]);
        return Err(error);
    }
    if ResumeThread(process.hThread) == u32::MAX {
        let error = last_error("resume external process");
        TerminateJobObject(job, 1);
        WaitForSingleObject(process.hProcess, INFINITE);
        close_many(&[
            process.hThread,
            process.hProcess,
            job,
            stdin_write,
            stdout_read,
            stderr_read,
        ]);
        return Err(error);
    }
    CloseHandle(process.hThread);
    Ok(Spawned {
        process: process.hProcess,
        job,
        stdin: stdin_write,
        stdout: stdout_read,
        stderr: stderr_read,
    })
}

fn read_handle(
    handle: HANDLE,
    limit: u64,
    observed: Arc<AtomicU64>,
    exceeded: Arc<AtomicBool>,
    job: usize,
) -> Result<Vec<u8>, FlintError> {
    // Ownership invariant: the read task receives the sole owning copy of this pipe HANDLE.
    let mut file = unsafe { std::fs::File::from_raw_handle(handle as RawHandle) };
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = file.read(&mut buffer).map_err(io_error)?;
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
            // Ownership invariant: this Job HANDLE remains live in the supervisor and owns every descendant.
            unsafe {
                TerminateJobObject(job as HANDLE, 1);
            }
        }
    }
    Ok(bytes)
}

fn write_handle(handle: HANDLE, input: ProcessStdin) -> Result<(), FlintError> {
    // Ownership invariant: the write task receives the sole owning copy of this pipe HANDLE.
    let mut file = unsafe { std::fs::File::from_raw_handle(handle as RawHandle) };
    if let ProcessStdin::Bytes(bytes) = input {
        file.write_all(&bytes).map_err(io_error)?;
    }
    Ok(())
}

fn wait_for_process(process: usize) -> Result<i32, FlintError> {
    let process = process as HANDLE;
    // Ownership invariant: this waiter owns the sole process HANDLE until the final close below.
    if unsafe { WaitForSingleObject(process, INFINITE) } != WAIT_OBJECT_0 {
        return Err(last_error("wait for external process"));
    }
    let mut code = 0;
    // Ownership invariant: the process HANDLE is still owned and live after the successful wait.
    if unsafe { GetExitCodeProcess(process, &mut code) } == 0 {
        return Err(last_error("read external process status"));
    }
    // Ownership invariant: this is the unique close for the process HANDLE consumed by this waiter.
    unsafe {
        CloseHandle(process);
    }
    Ok(code as i32)
}

fn command_line(executable: &std::path::Path, args: &[OsString]) -> Vec<u16> {
    let mut line = quote_windows(executable.as_os_str());
    for arg in args {
        line.push(' ');
        line.push_str(&quote_windows(arg));
    }
    wide_null(OsStr::new(&line))
}

fn quote_windows(value: &OsStr) -> String {
    let value = value.to_string_lossy();
    if !value.is_empty() && !value.contains([' ', '\t', '"']) {
        return value.into_owned();
    }
    let mut quoted = String::from("\"");
    let mut slashes = 0;
    for ch in value.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        if ch == '"' {
            quoted.push_str(&"\\".repeat(slashes * 2 + 1));
            quoted.push('"');
        } else {
            quoted.push_str(&"\\".repeat(slashes));
            quoted.push(ch);
        }
        slashes = 0;
    }
    quoted.push_str(&"\\".repeat(slashes * 2));
    quoted.push('"');
    quoted
}

fn environment_block(environment: &std::collections::BTreeMap<OsString, OsString>) -> Vec<u16> {
    let mut block = Vec::new();
    for (key, value) in environment {
        block.extend(key.encode_wide());
        block.push('=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    if environment.is_empty() {
        block.push(0);
    }
    block
}

fn wide_null(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}

// Ownership invariant: callers pass only raw HANDLEs they still own and never reuse after this call.
unsafe fn close_many(handles: &[HANDLE]) {
    for &handle in handles {
        if !handle.is_null() {
            CloseHandle(handle);
        }
    }
}

/// C45. Free kilobytes on the volume containing `path`:
/// `(total, used, available)` in 1K units. Windows reads the volume through
/// `GetDiskFreeSpaceExW`; the executed reference's df reports these numbers.
#[cfg(windows)]
pub(crate) fn disk_space_kib(path: &std::path::Path) -> Result<(u64, u64, u64), std::io::Error> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut total: u64 = 0;
    let mut free: u64 = 0;
    let mut available: u64 = 0;
    // Ownership invariant: `wide` is a null-terminated UTF-16 buffer outliving the call; the three pointers are frame-owned u64 slots.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((total / 1024, (total - free) / 1024, available / 1024))
}

fn last_error(action: &str) -> FlintError {
    FlintError::new(
        ErrorCode::CapabilitySpawnFailed,
        format!("{action}: {}", std::io::Error::last_os_error()),
    )
    .construct("external_process")
}

fn io_error(error: std::io::Error) -> FlintError {
    FlintError::new(ErrorCode::CapabilitySpawnFailed, error.to_string()).construct("process_io")
}

fn join_error(error: tokio::task::JoinError) -> FlintError {
    FlintError::new(ErrorCode::InternalError, error.to_string()).construct("process_supervisor")
}
