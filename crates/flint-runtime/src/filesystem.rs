use crate::archive::ArchiveEntry;
use flint_core::{ErrorCode, FlintError, IoFailure, Steer};
use std::borrow::Cow;
#[cfg(windows)]
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn create_staged_file(parent: &Path) -> io::Result<(PathBuf, fs::File)> {
    reserve_staging_file(parent, OpenOptions::new().write(true).create_new(true))
}

#[cfg(windows)]
fn create_guarded_stage(parent: &Path) -> io::Result<(PathBuf, fs::File)> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .access_mode(GENERIC_WRITE | DELETE)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ);
    reserve_staging_file(parent, &options)
}

fn reserve_staging_file(parent: &Path, options: &OpenOptions) -> io::Result<(PathBuf, fs::File)> {
    for _ in 0..128 {
        let name = format!(
            ".flint-{}-{}.tmp",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = parent.join(name);
        match options.open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve a unique staged output file",
    ))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PendingOutput {
    version: u8,
    stage: PathBuf,
    identity: (u64, u64),
    parent_identity: (u64, u64),
    #[cfg(windows)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native: Option<NativeOutputWitness>,
}

#[cfg(windows)]
#[derive(serde::Serialize, serde::Deserialize)]
struct NativeOutputWitness {
    path: PathBuf,
    creation: u64,
    last_write: u64,
    attributes: u32,
}

pub(crate) struct NativeRedirect {
    #[cfg(windows)]
    record: PendingOutput,
    #[cfg(windows)]
    pin: Option<fs::File>,
    #[cfg(windows)]
    journal: Option<OutputJournal>,
}

#[cfg(windows)]
impl NativeRedirect {
    fn retire(&mut self) -> Result<(), FlintError> {
        let path = &self.record.native.as_ref().expect("native witness").path;
        let removed = remove_native_placeholder(&self.record, &mut self.pin)
            .map_err(|error| io_error_for_path(path, error))?;
        if let Some(journal) = self.journal.take() {
            journal.finish();
        }
        if removed {
            Ok(())
        } else {
            let mut error = FlintError::new(
                ErrorCode::IoDenied,
                "native redirection placeholder changed before publication",
            )
            .construct("redirection");
            if path.exists() {
                error = error.partial_mutations(vec![path.clone()]);
            }
            Err(error)
        }
    }
}

#[cfg(windows)]
impl Drop for NativeRedirect {
    fn drop(&mut self) {
        if self.journal.is_some()
            && remove_pending_output(&self.record).is_ok()
            && remove_native_placeholder(&self.record, &mut self.pin).is_ok()
        {
            self.journal.take().expect("live journal").finish();
        }
    }
}

#[cfg(windows)]
fn remove_native_placeholder(
    record: &PendingOutput,
    pin: &mut Option<fs::File>,
) -> io::Result<bool> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    };

    let Some(witness) = &record.native else {
        return Ok(false);
    };
    let Some(parent) = witness.path.parent() else {
        return Ok(false);
    };
    if record.stage.parent() != Some(parent)
        || !same_path_identity(&fs::canonicalize(parent)?, parent)
        || output_file_identity(parent)? != record.parent_identity
    {
        return Ok(false);
    }
    let file = match OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&witness.path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || is_reparse_point(&metadata)
        || metadata.len() != 0
        || metadata.creation_time() != witness.creation
        || metadata.last_write_time() != witness.last_write
        || metadata.file_attributes() != witness.attributes
        || opened_output_identity(&file)? != record.identity
        || crate::process::file_link_count(&file)? != 1
        || !same_path_identity(&crate::process::canonical_file_path(&file)?, &witness.path)
    {
        return Ok(false);
    }
    crate::process::delete_on_close(&file)?;
    drop(pin.take());
    drop(file);
    Ok(true)
}

struct OutputJournal {
    path: PathBuf,
    file: fs::File,
}

impl OutputJournal {
    fn finish(self) {
        let Self { path, file } = self;
        drop(file);
        let _ = fs::remove_file(path);
    }
}

fn open_output_journal(path: &Path, create: bool) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.read(true).write(create).create_new(create);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    crate::process::try_lock_file(&file)?;
    Ok(file)
}

fn remove_pending_output(record: &PendingOutput) -> io::Result<()> {
    let mut options = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        options
            .access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.read(true).custom_flags(libc::O_NOFOLLOW);
    }
    let file = match options.open(&record.stage) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || is_reparse_point(&metadata)
        || opened_output_identity(&file)? != record.identity
    {
        return Ok(());
    }
    #[cfg(windows)]
    {
        crate::process::delete_on_close(&file)
    }
    #[cfg(unix)]
    {
        fs::remove_file(&record.stage)
    }
}

#[cfg(not(windows))]
fn publish_staged_file(source: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(source, destination)
}

#[cfg(windows)]
fn publish_staged_file(source: &Path, destination: &Path) -> io::Result<()> {
    let source = windows_filesystem_wide(source)?;
    let destination = windows_filesystem_wide(destination)?;
    crate::process::publish_file(&source, &destination, true)
}

#[cfg(unix)]
fn sync_parent_directory(parent: &Path) -> io::Result<()> {
    fs::File::open(parent)?.sync_all()
}

#[cfg(windows)]
fn sync_parent_directory(_parent: &Path) -> io::Result<()> {
    // MoveFileExW uses MOVEFILE_WRITE_THROUGH for the directory-entry update.
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn sync_parent_directory(_parent: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(windows)]
fn windows_filesystem_wide(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Prefix;

    let raw = path.as_os_str().encode_wide().collect::<Vec<_>>();
    if raw.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "NUL in filesystem path",
        ));
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let absolute_wide = absolute.as_os_str().encode_wide().collect::<Vec<_>>();
    if absolute_wide.len() < 248 || raw.starts_with(&[92, 92, 63, 92]) {
        return Ok(raw.into_iter().chain(Some(0)).collect());
    }
    for component in path.components().chain(absolute.components()) {
        if let Component::Normal(name) = component {
            let units = name.encode_wide().collect::<Vec<_>>();
            let stem = name
                .to_string_lossy()
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end_matches(' ')
                .to_ascii_uppercase();
            let device = matches!(
                stem.as_str(),
                "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            ) || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(*prefix).is_some_and(|suffix| {
                    matches!(
                        suffix,
                        "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                    )
                })
            });
            if units.last().is_some_and(|unit| *unit == 32 || *unit == 46)
                || units.contains(&58)
                || device
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "ambiguous long-path component",
                ));
            }
        }
    }
    if absolute
        .components()
        .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unresolved long-path traversal",
        ));
    }
    let mut wide = match absolute.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) => r"\\?\".encode_utf16().chain(absolute_wide).collect(),
            Prefix::UNC(_, _) => r"\\?\UNC\"
                .encode_utf16()
                .chain(absolute_wide.into_iter().skip(2))
                .collect(),
            Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(_, _) => absolute_wide,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsupported long filesystem path prefix",
                ));
            }
        },
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "absolute filesystem path required",
            ));
        }
    };
    wide.push(0);
    Ok(wide)
}

pub(crate) fn identity_starts_with(path: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut actual = path.components();
        root.components().all(|expected| {
            actual.next().is_some_and(|component| {
                windows_component_equal(component.as_os_str(), expected.as_os_str())
            })
        })
    }
    #[cfg(not(windows))]
    {
        path.starts_with(root)
    }
}

fn same_path_identity(left: &Path, right: &Path) -> bool {
    identity_starts_with(left, right) && identity_starts_with(right, left)
}

#[cfg(windows)]
fn windows_component_equal(left: &OsStr, right: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let left = left.encode_wide().collect::<Vec<_>>();
    let right = right.encode_wide().collect::<Vec<_>>();
    crate::process::windows_ordinal_equal(&left, &right)
}

type OutputWriteLock = Mutex<()>;
type OutputWriteLockRegistry = Mutex<Vec<(PathBuf, Weak<OutputWriteLock>)>>;

fn output_write_lock(path: &Path) -> Arc<OutputWriteLock> {
    static LOCKS: OnceLock<OutputWriteLockRegistry> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    locks.retain(|(_, lock)| lock.strong_count() != 0);
    if let Some(lock) = locks
        .iter()
        .find(|(identity, _)| same_path_identity(identity, path))
        .and_then(|(_, lock)| lock.upgrade())
    {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.push((path.to_path_buf(), Arc::downgrade(&lock)));
    lock
}

pub(crate) fn canonicalize_or_create(path: &Path) -> Result<PathBuf, std::io::Error> {
    let spelling = filesystem_spelling(path);
    let path = spelling.as_ref();
    fs::canonicalize(path).or_else(|_| {
        fs::create_dir_all(path)?;
        fs::canonicalize(path)
    })
}

pub(crate) fn canonicalize_for_create(path: &Path) -> Result<PathBuf, std::io::Error> {
    let path = filesystem_spelling(path);
    let candidate = if path.is_absolute() {
        path.into_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    if candidate.exists() {
        return fs::canonicalize(candidate);
    }
    let mut ancestor = candidate.as_path();
    while !ancestor.exists() {
        ancestor = ancestor.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "path has no existing ancestor",
            )
        })?;
    }
    Ok(fs::canonicalize(ancestor)?.join(
        candidate
            .strip_prefix(ancestor)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path"))?,
    ))
}

pub(crate) fn create_host_directory(path: &Path) -> Result<(), std::io::Error> {
    fs::create_dir_all(path)
}

pub(crate) fn append_host_line(path: &Path, line: &str) -> Result<(), std::io::Error> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| writeln!(file, "{line}"))
}

/// The kind of filesystem effect an authorization covers. The runtime
/// matches grants to effects exactly — a Read grant never licenses a
/// Write — mirroring the reference broker's identity-plus-kind contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectKind {
    Read,
    Write,
    Delete,
}

#[derive(Debug, Clone)]
pub struct FileSystem {
    root: PathBuf,
    lexical_root: PathBuf,
    protected_state: Option<PathBuf>,
    granted: Arc<Mutex<Vec<(EffectKind, PathBuf)>>>,
    redirected_reads: Vec<PathBuf>,
}

impl FileSystem {
    pub fn new(root: &Path) -> Result<Self, FlintError> {
        let spelling = filesystem_spelling(root);
        let root = spelling.as_ref();
        let lexical_root = lexically_normalize(&if root.is_absolute() {
            root.to_path_buf()
        } else {
            std::env::current_dir().map_err(io_error)?.join(root)
        });
        let root = fs::canonicalize(root).map_err(io_error)?;
        Ok(Self {
            root,
            lexical_root,
            protected_state: None,
            granted: Arc::new(Mutex::new(Vec::new())),
            redirected_reads: Vec::new(),
        })
    }

    /// Command effects cannot administer runtime-owned state.
    pub(crate) fn for_execution(root: &Path, state: &Path) -> Result<Self, FlintError> {
        let mut broker = Self::new(root)?;
        broker.protected_state = Some(lexically_normalize(
            &canonicalize_for_create(state).map_err(io_error)?,
        ));
        broker.recover_redirect_outputs();
        Ok(broker)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Original absolute workspace spelling for shell display only.
    pub(crate) fn logical_root(&self) -> &Path {
        &self.lexical_root
    }

    /// Whether `path` lives inside this broker's workspace root.
    pub fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.root)
    }

    /// C45: the strict declaration check. Unlike the resolve gates — which
    /// honor the host's in-root standing scope so traversal mechanics keep
    /// working — this refuses any effect the interpretation did not declare
    /// and the policy did not allow, regardless of where the path lives.
    /// The executed reference pins `readlink -f` and `stat`'s flag-value
    /// operand as refusals of exactly this shape.
    pub fn ensure_declared(&self, kind: EffectKind, candidate: &Path) -> Result<(), FlintError> {
        if let Ok(granted) = self.granted.lock() {
            if granted
                .iter()
                .any(|(granted_kind, identity)| *granted_kind == kind && *identity == candidate)
            {
                return Ok(());
            }
        }
        Err(undeclared_effect(kind, candidate))
    }

    /// Record an effect the policy engine allowed on `identity`.
    ///
    /// A recorded grant is the only way an operation outside the workspace
    /// root can run: the runtime never treats a declared operand as
    /// authorization, and host policy still decides whether the effect is
    /// allowed at all. Grants match by exact canonical identity and effect
    /// kind — no prefix or substring matching.
    pub fn permit_effect(&self, kind: EffectKind, identity: &Path) {
        if is_null(identity) {
            return;
        }
        let canonical = canonicalize_for_create(identity)
            .unwrap_or_else(|_| lexically_normalize(&absolute(&self.root, identity)));
        if let Ok(mut granted) = self.granted.lock() {
            if !granted
                .iter()
                .any(|(existing, path)| *existing == kind && *path == canonical)
            {
                granted.push((kind, canonical));
            }
        }
    }

    pub fn lexical(&self, cwd: &Path, path: &Path) -> PathBuf {
        if is_null(path) {
            return PathBuf::from("NUL");
        }
        let normalized = lexically_normalize(&absolute(cwd, path));
        if normalized.starts_with(&self.root) {
            normalized
        } else if let Ok(relative) = normalized.strip_prefix(&self.lexical_root) {
            self.root.join(relative)
        } else {
            normalized
        }
    }

    pub fn resolve_existing(
        &self,
        cwd: &Path,
        path: &Path,
        kind: EffectKind,
    ) -> Result<PathBuf, FlintError> {
        if is_null(path) {
            return Ok(PathBuf::from("NUL"));
        }
        let candidate = absolute(cwd, path);
        let canonical =
            fs::canonicalize(&candidate).map_err(|error| io_error_for_path(&candidate, error))?;
        self.ensure_effect(kind, &canonical)?;
        Ok(canonical)
    }

    pub fn resolve_entry(
        &self,
        cwd: &Path,
        path: &Path,
        kind: EffectKind,
    ) -> Result<PathBuf, FlintError> {
        if is_null(path) {
            return Ok(PathBuf::from("NUL"));
        }
        let spelling = filesystem_spelling(path);
        let path = spelling.as_ref();
        if !matches!(path.components().next_back(), Some(Component::Normal(_))) {
            return self.resolve_existing(cwd, path, kind);
        }
        let candidate = absolute(cwd, path);
        if candidate == self.root {
            return Ok(self.root.clone());
        }
        let parent = candidate.parent().ok_or_else(|| denied(&candidate))?;
        let canonical_parent =
            fs::canonicalize(parent).map_err(|error| io_error_for_path(parent, error))?;
        let name = candidate.file_name().expect("checked above");
        let target = canonical_parent.join(name);
        self.ensure_effect(kind, &target)?;
        fs::symlink_metadata(&target).map_err(|error| io_error_for_path(&target, error))?;
        Ok(target)
    }

    pub fn resolve_for_create(
        &self,
        cwd: &Path,
        path: &Path,
        kind: EffectKind,
    ) -> Result<PathBuf, FlintError> {
        if is_null(path) {
            return Ok(PathBuf::from("NUL"));
        }
        // `..` is resolved through the real filesystem, not rejected on sight:
        // canonicalization walks symlinks, so the containment decision lands on
        // the true target. The grant model authorizes that exact identity —
        // in-root targets behave as before, out-of-root targets need a grant.
        let candidate = absolute(cwd, path);
        let target = canonicalize_for_create(&candidate)
            .map_err(|error| io_error_for_path(&candidate, error))?;
        self.ensure_effect(kind, &target)?;
        Ok(target)
    }

    /// Compare an authorized input and authorized output by filesystem
    /// identity. This catches hard-link aliases as well as spelling and
    /// symlink aliases without granting either effect implicitly.
    pub(crate) fn same_read_write_file(
        &self,
        cwd: &Path,
        input: &Path,
        output: &Path,
    ) -> Result<bool, FlintError> {
        let input = self.resolve_existing(cwd, input, EffectKind::Read)?;
        let output = self.resolve_for_create(cwd, output, EffectKind::Write)?;
        let input_identity = output_file_identity(&input).map_err(io_error)?;
        let output_identity = match output_file_identity(&output) {
            Ok(identity) => identity,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(io_error(error)),
        };
        Ok(input_identity == output_identity)
    }

    /// Source through the same authorized read view as file builtins. Bind
    /// each invocation's bytes to its own checked open object, not a later
    /// path lookup or the identity or contents of an earlier inclusion.
    pub(crate) fn read_script(
        &self,
        cwd: &Path,
        path: &Path,
    ) -> Result<(PathBuf, Vec<u8>), FlintError> {
        let Some(target) = self.read_source(cwd, path)? else {
            return Ok((path.to_owned(), Vec::new()));
        };
        let expected = output_file_identity(&target).map_err(io_error)?;
        let mut file = fs::File::open(&target).map_err(io_error)?;
        let identity = opened_output_identity(&file).map_err(io_error)?;
        if identity != expected {
            return Err(denied(&target));
        }
        #[cfg(windows)]
        if !same_path_identity(
            &crate::process::canonical_file_path(&file).map_err(io_error)?,
            &target,
        ) {
            return Err(denied(&target));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(io_error)?;
        Ok((target, bytes))
    }

    pub fn read(&self, cwd: &Path, path: &Path) -> Result<Vec<u8>, FlintError> {
        match self.read_source(cwd, path)? {
            Some(target) => fs::read(target).map_err(io_error),
            None => Ok(Vec::new()),
        }
    }

    /// Read an already-authorized operand in chunks. Stop is observed
    /// between reads; the operating system owns any single in-progress read.
    pub(crate) fn read_interruptible(
        &self,
        cwd: &Path,
        path: &Path,
        limit: Option<usize>,
        cancel: Option<&std::sync::atomic::AtomicU8>,
    ) -> Result<Vec<u8>, FlintError> {
        let Some(target) = self.read_source(cwd, path)? else {
            return Ok(Vec::new());
        };
        let mut file = fs::File::open(target).map_err(io_error)?;
        let mut bytes = Vec::new();
        let mut chunk = [0; 64 * 1024];
        loop {
            crate::api::check_cancellation(cancel)?;
            let size = limit.map_or(chunk.len(), |max| {
                chunk
                    .len()
                    .min(max.saturating_sub(bytes.len()).saturating_add(1))
            });
            let n = match file.read(&mut chunk[..size]) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_error(e)),
            };
            if n == 0 {
                return Ok(bytes);
            }
            if let Some(max) = limit {
                if n > max.saturating_sub(bytes.len()) {
                    return Err(FlintError::new(
                        ErrorCode::ExecutionFailed,
                        format!("input exceeds {max} bytes"),
                    ));
                }
            }
            bytes.extend_from_slice(&chunk[..n]);
        }
    }

    /// Open the same authorized, redirect-aware source as ordinary reads.
    pub(crate) fn open_operand(
        &self,
        cwd: &Path,
        path: &Path,
    ) -> Result<Option<fs::File>, FlintError> {
        let Some(target) = self.read_source(cwd, path)? else {
            return Ok(None);
        };
        if fs::metadata(&target).map_err(io_error)?.is_dir() {
            return Err(io_error(io::Error::from(io::ErrorKind::IsADirectory)));
        }
        fs::File::open(&target)
            .map(Some)
            .map_err(|e| io_error_for_path(&target, e))
    }

    fn read_source(&self, cwd: &Path, path: &Path) -> Result<Option<PathBuf>, FlintError> {
        if is_null(path) {
            return Ok(None);
        }
        let target = match self.resolve_existing(cwd, path, EffectKind::Read) {
            Ok(target) => target,
            Err(error)
                if !self.redirected_reads.is_empty()
                    && error.io_failure == Some(IoFailure::NotFound) =>
            {
                let target = self.resolve_for_create(cwd, path, EffectKind::Read)?;
                if self.redirected_reads.contains(&target) {
                    return Ok(None);
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        if self
            .redirected_reads
            .iter()
            .any(|path| Self::same_file(path, &target))
        {
            return Ok(None);
        }
        Ok(Some(target))
    }

    pub fn read_dir(&self, cwd: &Path, path: &Path) -> Result<Vec<PathBuf>, FlintError> {
        self.read_dir_with_check(cwd, path, &|| Ok(()))
    }

    pub(crate) fn read_dir_with_check(
        &self,
        cwd: &Path,
        path: &Path,
        check: &impl Fn() -> Result<(), FlintError>,
    ) -> Result<Vec<PathBuf>, FlintError> {
        check()?;
        let directory = self.resolve_existing(cwd, path, EffectKind::Read)?;
        let mut entries = Vec::new();
        for entry in fs::read_dir(directory).map_err(io_error)? {
            check()?;
            entries.push(entry.map_err(io_error)?.path());
        }
        check()?;
        entries.sort_by(|a, b| {
            a.to_string_lossy()
                .as_bytes()
                .cmp(b.to_string_lossy().as_bytes())
        });
        Ok(entries)
    }

    pub fn metadata(&self, cwd: &Path, path: &Path) -> Result<fs::Metadata, FlintError> {
        fs::metadata(self.resolve_existing(cwd, path, EffectKind::Read)?).map_err(io_error)
    }

    pub fn entry_metadata(&self, cwd: &Path, path: &Path) -> Result<fs::Metadata, FlintError> {
        fs::symlink_metadata(self.resolve_entry(cwd, path, EffectKind::Read)?).map_err(io_error)
    }

    pub(crate) fn du_usage(
        &self,
        cwd: &Path,
        path: &Path,
        plan: &crate::du_usage::DuPlan,
    ) -> Result<crate::du_usage::Usage, FlintError> {
        let path = self.resolve_entry(cwd, path, EffectKind::Read)?;
        #[cfg(unix)]
        {
            let meta = fs::symlink_metadata(&path).map_err(|e| io_error_for_path(&path, e))?;
            crate::du_usage::from_metadata(&meta, plan).map_err(|e| io_error_for_path(&path, e))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
            };
            let f = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)
                .map_err(|e| io_error_for_path(&path, e))?;
            let actual =
                crate::process::canonical_file_path(&f).map_err(|e| io_error_for_path(&path, e))?;
            if !same_path_identity(&actual, &path) {
                return Err(denied(&path));
            }
            crate::du_usage::from_file(&f, plan).map_err(|e| io_error_for_path(&path, e))
        }
    }

    /// C45: the symlink-read primitive the inventory previously lacked. The
    /// operand passes the same declared-entry gate as every other read.
    pub fn read_link(&self, cwd: &Path, path: &Path) -> Result<PathBuf, FlintError> {
        let target = self.resolve_entry(cwd, path, EffectKind::Read)?;
        fs::read_link(&target).map_err(io_error)
    }

    pub fn create_dir(
        &self,
        cwd: &Path,
        path: &Path,
        parents: bool,
    ) -> Result<PathBuf, FlintError> {
        let target = self.resolve_for_create(cwd, path, EffectKind::Write)?;
        if let Some(blocker) = target.parent().and_then(first_non_directory_ancestor) {
            let mut error = io_error(io::ErrorKind::NotADirectory.into());
            if parents {
                let display = blocker.strip_prefix(&self.root).unwrap_or(&blocker);
                error.message = display.to_string_lossy().into_owned();
                error.construct = Some("mkdir_blocking_parent".into());
            }
            return Err(error);
        }
        if parents {
            fs::create_dir_all(&target)
        } else {
            fs::create_dir(&target)
        }
        .map_err(|error| io_error_for_path(&target, error))?;
        Ok(target)
    }

    pub fn touch(
        &self,
        cwd: &Path,
        path: &Path,
        stamp: Option<std::time::SystemTime>,
    ) -> Result<PathBuf, FlintError> {
        let target = self.resolve_for_create(cwd, path, EffectKind::Write)?;
        let open_existing = || {
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                use windows_sys::Win32::Storage::FileSystem::{
                    FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
                };
                let mut options = OpenOptions::new();
                options
                    .access_mode(FILE_WRITE_ATTRIBUTES)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
                options.open(&target)
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                let read = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(&target);
                match read {
                    Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                        OpenOptions::new()
                            .write(true)
                            .custom_flags(libc::O_NONBLOCK)
                            .open(&target)
                    }
                    result => result,
                }
            }
            #[cfg(not(any(windows, unix)))]
            {
                OpenOptions::new().read(true).open(&target)
            }
        };
        let file = match open_existing() {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&target)
                {
                    Ok(file) => file,
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        open_existing().map_err(|error| io_error_for_path(&target, error))?
                    }
                    Err(error) => return Err(io_error_for_path(&target, error)),
                }
            }
            Err(error) => return Err(io_error_for_path(&target, error)),
        };
        let stamp = stamp.unwrap_or_else(std::time::SystemTime::now);
        file.set_times(fs::FileTimes::new().set_modified(stamp).set_accessed(stamp))
            .map_err(|error| io_error_for_path(&target, error))?;
        Ok(target)
    }

    pub fn recursive_delete_targets(
        &self,
        cwd: &Path,
        path: &Path,
    ) -> Result<Vec<PathBuf>, FlintError> {
        self.recursive_delete_targets_with_check(cwd, path, &|| Ok(()))
    }

    /// Read-only preparation; no approval or removal is performed here.
    pub(crate) fn recursive_delete_targets_with_check(
        &self,
        cwd: &Path,
        path: &Path,
        check: &impl Fn() -> Result<(), FlintError>,
    ) -> Result<Vec<PathBuf>, FlintError> {
        check()?;
        let target = match self.resolve_entry(cwd, path, EffectKind::Delete) {
            Ok(target) => target,
            Err(error)
                if matches!(
                    error.io_failure,
                    Some(IoFailure::NotFound | IoFailure::NotADirectory)
                ) =>
            {
                return Ok(vec![absolute(cwd, path)]);
            }
            Err(error) => return Err(error),
        };
        let mut targets = vec![target.clone()];
        if target != self.root {
            let metadata = fs::symlink_metadata(&target).map_err(io_error)?;
            if has_trailing_separator(path) && !metadata.is_dir() {
                return Ok(vec![absolute(cwd, path)]);
            }
            if metadata.is_dir() && !is_reparse_point(&metadata) {
                self.collect_recursive_delete_targets(cwd, &target, &mut targets, check)?;
            }
        }
        Ok(targets)
    }

    fn collect_recursive_delete_targets(
        &self,
        cwd: &Path,
        directory: &Path,
        targets: &mut Vec<PathBuf>,
        check: &impl Fn() -> Result<(), FlintError>,
    ) -> Result<(), FlintError> {
        for child in self.read_dir_with_check(cwd, directory, check)? {
            check()?;
            targets.push(child.clone());
            let metadata = fs::symlink_metadata(&child).map_err(io_error)?;
            if metadata.is_dir() && !is_reparse_point(&metadata) {
                self.collect_recursive_delete_targets(cwd, &child, targets, check)?;
            }
        }
        Ok(())
    }

    pub fn write(
        &self,
        cwd: &Path,
        path: &Path,
        bytes: &[u8],
        append: bool,
    ) -> Result<PathBuf, FlintError> {
        let prepared = self.prepare_output(cwd, path)?;
        if is_null(&prepared.path) {
            return Ok(prepared.path);
        }
        let target = prepared.path.clone();
        let lock = output_write_lock(&target);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let current = self.prepare_output(cwd, path)?;
        if !same_path_identity(&current.path, &target) || current.parent != prepared.parent {
            return Err(FlintError::new(
                ErrorCode::IoDenied,
                "write target changed before publication",
            ));
        }
        self.write_contents(&current, bytes, append)?;
        Ok(target)
    }

    pub fn remove(
        &self,
        cwd: &Path,
        path: &Path,
        recursive: bool,
        force: bool,
    ) -> Result<PathBuf, FlintError> {
        self.remove_inner(cwd, path, recursive, force, true)
    }

    pub(crate) fn remove_operand(
        &self,
        cwd: &Path,
        path: &Path,
        allow_directory: bool,
    ) -> Result<PathBuf, FlintError> {
        self.remove_inner(cwd, path, false, false, allow_directory)
    }

    fn remove_inner(
        &self,
        cwd: &Path,
        path: &Path,
        recursive: bool,
        force: bool,
        allow_directory: bool,
    ) -> Result<PathBuf, FlintError> {
        let target = match self.resolve_entry(cwd, path, EffectKind::Delete) {
            Ok(target) => target,
            Err(error)
                if force
                    && matches!(
                        error.io_failure,
                        Some(IoFailure::NotFound | IoFailure::NotADirectory)
                    ) =>
            {
                return Ok(absolute(cwd, path));
            }
            Err(error) => return Err(error),
        };
        if target == self.root {
            return Err(denied(&target));
        }
        let metadata = fs::symlink_metadata(&target).map_err(io_error)?;
        if has_trailing_separator(path) && !metadata.is_dir() {
            return Err(io_error(io::ErrorKind::NotADirectory.into()));
        }
        if !allow_directory && metadata.is_dir() && !is_reparse_point(&metadata) {
            return Err(io_error_for_path(
                &target,
                io::ErrorKind::IsADirectory.into(),
            ));
        }
        if recursive && metadata.is_dir() && !is_reparse_point(&metadata) {
            let targets = self.recursive_delete_targets(cwd, &target)?;
            let mut first_io_error = None;
            for child in targets.iter().rev() {
                match self.remove(cwd, child, false, force) {
                    Ok(_) => {}
                    Err(error) if error.io_failure.is_some() => {
                        first_io_error.get_or_insert(error);
                    }
                    Err(error) => return Err(error),
                }
            }
            if let Some(error) = first_io_error {
                return Err(error);
            }
            return Ok(target);
        }
        if is_directory_entry(&metadata) {
            fs::remove_dir(&target).map_err(io_error)?;
        } else {
            fs::remove_file(&target).map_err(io_error)?;
        }
        Ok(target)
    }

    pub(crate) fn transfer_destination(
        &self,
        cwd: &Path,
        destination: &Path,
    ) -> Result<(PathBuf, bool), FlintError> {
        let target = self.resolve_for_create(cwd, destination, EffectKind::Write)?;
        let directory = match fs::symlink_metadata(&target) {
            Ok(metadata) => metadata.is_dir() && !is_reparse_point(&metadata),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                false
            }
            Err(error) => return Err(io_error_for_path(&target, error)),
        };
        Ok((target, directory))
    }

    pub(crate) fn check_transfer_target(
        &self,
        cwd: &Path,
        expected: &Path,
    ) -> Result<(), FlintError> {
        let actual = self.resolve_for_create(cwd, expected, EffectKind::Write)?;
        if !same_path_identity(&actual, expected) {
            return Err(denied(expected));
        }
        Ok(())
    }

    pub fn copy(
        &self,
        cwd: &Path,
        source: &Path,
        destination: &Path,
        recursive: bool,
    ) -> Result<Vec<PathBuf>, FlintError> {
        let source_trailing_separator = has_trailing_separator(source);
        let destination_trailing_separator = has_trailing_separator(destination);
        let source = self
            .resolve_entry(cwd, source, EffectKind::Read)
            .map_err(|error| {
                if error.io_failure.is_some() {
                    error.construct("copy_source")
                } else {
                    error
                }
            })?;
        let source_metadata = fs::symlink_metadata(&source).map_err(io_error)?;
        if source_trailing_separator && !source_metadata.is_dir() {
            return Err(io_error(io::ErrorKind::NotADirectory.into()).construct("copy_source"));
        }
        if source_metadata.is_dir() && !is_reparse_point(&source_metadata) && !recursive {
            return Err(io_error(io::ErrorKind::IsADirectory.into()).construct("copy_source"));
        }
        let destination = self.resolve_for_create(cwd, destination, EffectKind::Write)?;
        if Self::same_file(&source, &destination) {
            return Err(FlintError::new(
                ErrorCode::ExecutionFailed,
                "source and destination are the same file",
            )
            .with_io_failure(IoFailure::SameFile));
        }
        let destination_metadata = match fs::symlink_metadata(&destination) {
            Ok(metadata) => Some(metadata),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                None
            }
            Err(error) => return Err(io_error_for_path(&destination, error)),
        };
        if destination_trailing_separator
            && !destination_metadata
                .as_ref()
                .is_some_and(fs::Metadata::is_dir)
        {
            let error = io_error(io::ErrorKind::NotADirectory.into());
            return Err(if source_metadata.is_dir() {
                error.construct("copy_directory_destination")
            } else {
                error
            });
        }
        if source_metadata.is_dir() && !is_reparse_point(&source_metadata) {
            if destination_metadata
                .as_ref()
                .is_some_and(|metadata| !metadata.is_dir())
            {
                return Err(io_error(io::ErrorKind::AlreadyExists.into())
                    .construct("copy_directory_destination"));
            }
            if let Some(parent) = destination.parent() {
                if first_non_directory_ancestor(parent).is_some() {
                    return Err(io_error(io::ErrorKind::NotADirectory.into())
                        .construct("copy_directory_destination"));
                }
                if fs::metadata(parent).is_err() {
                    return Err(io_error(io::ErrorKind::NotFound.into())
                        .construct("copy_directory_destination"));
                }
            }
        } else if destination
            .parent()
            .and_then(first_non_directory_ancestor)
            .is_some()
        {
            return Err(
                io_error(io::ErrorKind::NotADirectory.into()).construct("copy_destination_access")
            );
        }
        if recursive
            && source_metadata.is_dir()
            && !is_reparse_point(&source_metadata)
            && identity_starts_with(&destination, &source)
        {
            return Err(FlintError::new(
                ErrorCode::ExecutionFailed,
                "cannot copy a directory into itself",
            )
            .construct("copy_self_tree"));
        }
        let mut changed = Vec::new();
        if let Err(error) = self.copy_resolved(&source, &destination, recursive, &mut changed) {
            return Err(with_completed_mutations(error, changed));
        }
        Ok(changed)
    }

    pub fn rename(
        &self,
        cwd: &Path,
        source: &Path,
        destination: &Path,
    ) -> Result<Vec<PathBuf>, FlintError> {
        let source_trailing_separator = has_trailing_separator(source);
        let destination_trailing_separator = has_trailing_separator(destination);
        let source_spelling = source;
        let source = self
            .resolve_entry(cwd, source, EffectKind::Read)
            .map_err(|error| {
                if error.io_failure.is_some() {
                    error.construct("move_source")
                } else {
                    error
                }
            })?;
        self.ensure_effect(EffectKind::Delete, &source)?;
        if same_path_identity(&source, &self.root) {
            return Err(denied(&source));
        }
        let source_metadata = fs::symlink_metadata(&source).map_err(io_error)?;
        if source_trailing_separator && !source_metadata.is_dir() {
            return Err(io_error(io::ErrorKind::NotADirectory.into()).construct("move_source"));
        }
        let destination = self.resolve_for_create(cwd, destination, EffectKind::Write)?;
        if Self::same_file(&source, &destination) {
            if !same_path_identity(&source, &destination) {
                return Err(FlintError::new(
                    ErrorCode::ExecutionFailed,
                    "source and destination are the same file",
                )
                .with_io_failure(IoFailure::SameFile));
            }
            if source_metadata.is_dir() && !is_reparse_point(&source_metadata) {
                return Ok(Vec::new());
            }
            let destination_spelling = if source_spelling.is_absolute() {
                destination.as_path()
            } else {
                let cwd = lexically_normalize(cwd);
                destination.strip_prefix(&cwd).unwrap_or(&destination)
            };
            if source_spelling.as_os_str() == destination_spelling.as_os_str() {
                return Err(FlintError::new(
                    ErrorCode::ExecutionFailed,
                    "source and destination are the same file",
                )
                .with_io_failure(IoFailure::SameFile));
            }
            return Ok(Vec::new());
        }
        let destination_metadata = match fs::symlink_metadata(&destination) {
            Ok(metadata) => Some(metadata),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                None
            }
            Err(error) => return Err(io_error_for_path(&destination, error)),
        };
        if destination_trailing_separator
            && !destination_metadata
                .as_ref()
                .is_some_and(fs::Metadata::is_dir)
        {
            let failure = if destination_metadata.is_some()
                || destination
                    .parent()
                    .and_then(first_non_directory_ancestor)
                    .is_some()
            {
                io::ErrorKind::NotADirectory
            } else {
                io::ErrorKind::NotFound
            };
            return Err(io_error(failure.into()));
        }
        if source_metadata.is_dir() && !is_reparse_point(&source_metadata) {
            if destination_metadata
                .as_ref()
                .is_some_and(|metadata| !metadata.is_dir())
            {
                return Err(io_error(io::ErrorKind::AlreadyExists.into())
                    .construct("move_directory_destination"));
            }
            if identity_starts_with(&destination, &source) {
                return Err(
                    io_error(io::ErrorKind::InvalidInput.into()).construct("move_self_tree")
                );
            }
        }
        if destination
            .parent()
            .and_then(first_non_directory_ancestor)
            .is_some()
        {
            return Err(
                io_error(io::ErrorKind::NotADirectory.into()).construct("move_destination_access")
            );
        }
        match fs::rename(&source, &destination) {
            Ok(()) => Ok(vec![source, destination]),
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
                let recursive = fs::metadata(&source).map_err(io_error)?.is_dir();
                let mut changed = Vec::new();
                if let Err(error) =
                    self.copy_resolved(&source, &destination, recursive, &mut changed)
                {
                    return Err(with_completed_mutations(error, changed));
                }
                // A recursive cross-volume delete needs a per-entry plan.
                // Leave the copied destination visible in any failure report.
                self.remove(cwd, &source, recursive, false)
                    .map_err(|error| with_completed_mutations(error, changed.clone()))?;
                changed.push(source);
                Ok(changed)
            }
            Err(error) => Err(io_error(error)),
        }
    }

    pub fn replace_tree(
        &self,
        cwd: &Path,
        destination: &Path,
        entries: &[(PathBuf, Vec<u8>)],
    ) -> Result<Vec<PathBuf>, FlintError> {
        let destination = self.resolve_for_create(cwd, destination, EffectKind::Write)?;
        let parent = destination.parent().ok_or_else(|| denied(&destination))?;
        let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(".flint-extract-{}-{nonce}", std::process::id()));
        let backup = parent.join(format!(".flint-backup-{}-{nonce}", std::process::id()));
        fs::create_dir(&temporary).map_err(io_error)?;
        let prepared = (|| {
            for (relative, bytes) in entries {
                if relative.is_absolute()
                    || relative
                        .components()
                        .any(|part| !matches!(part, Component::Normal(_)))
                {
                    return Err(denied(relative));
                }
                let target = temporary.join(relative);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(io_error)?;
                }
                fs::write(target, bytes).map_err(io_error)?;
            }
            Ok(())
        })();
        if let Err(error) = prepared {
            let _ = fs::remove_dir_all(&temporary);
            return Err(error);
        }
        let had_destination = destination.exists();
        if had_destination {
            fs::rename(&destination, &backup).map_err(io_error)?;
        }
        if let Err(error) = fs::rename(&temporary, &destination) {
            if had_destination {
                let _ = fs::rename(&backup, &destination);
            }
            let _ = fs::remove_dir_all(&temporary);
            return Err(io_error(error));
        }
        if had_destination {
            fs::remove_dir_all(&backup).map_err(io_error)?;
        }
        Ok(entries
            .iter()
            .map(|(path, _)| destination.join(path))
            .collect())
    }

    pub(crate) fn commit_entries(
        &self,
        cwd: &Path,
        destination: &Path,
        entries: &[ArchiveEntry],
    ) -> Result<Vec<PathBuf>, FlintError> {
        let base = self.lexical(cwd, destination);
        // Scope publication to the exact authorized destination, not later commands.
        let authorized = self.resolve_for_create(cwd, &base, EffectKind::Write)?;
        if let Ok(metadata) = fs::symlink_metadata(&base) {
            if is_reparse_point(&metadata) {
                return Err(denied(&base));
            }
        }
        if !authorized.starts_with(&self.root) {
            let mut anchor = authorized.parent().ok_or_else(|| denied(&authorized))?;
            while !anchor.exists() {
                anchor = anchor.parent().ok_or_else(|| denied(&authorized))?;
            }
            let scoped = Self::new(anchor)?;
            return scoped.commit_entries(anchor, &authorized, entries);
        }
        self.ensure_within(&base)?;
        self.preflight_archive_entries(&base, entries)?;
        let mut changed = Vec::new();
        for entry in entries {
            let target = base.join(entry.path());
            let result = match entry {
                ArchiveEntry::Directory(_) => {
                    self.create_confined_directories(&base, &target, &mut changed)
                }
                ArchiveEntry::File(_, bytes) => self
                    .create_confined_directories(
                        &base,
                        target.parent().expect("archive file has a parent"),
                        &mut changed,
                    )
                    .and_then(|_| self.atomic_replace_confined(&base, &target, bytes))
                    .map(|_| changed.push(target)),
            };
            if let Err(error) = result {
                if changed.is_empty() {
                    return Err(error);
                }
                return Err(FlintError::new(
                    ErrorCode::ExecutionFailed,
                    format!(
                        "archive extraction partially published {} path(s) before failure: {error}",
                        changed.len()
                    ),
                )
                .construct("archive_partial_publication")
                .cleanup(false)
                .partial_mutations(changed));
            }
        }
        Ok(changed)
    }

    fn preflight_archive_entries(
        &self,
        base: &Path,
        entries: &[ArchiveEntry],
    ) -> Result<(), FlintError> {
        self.validate_archive_chain(base, true)?;
        for entry in entries {
            let target = base.join(entry.path());
            self.ensure_within(&target)?;
            self.validate_archive_chain(target.parent().unwrap_or(base), true)?;
            match fs::symlink_metadata(&target) {
                Ok(metadata) if is_reparse_point(&metadata) => return Err(denied(&target)),
                Ok(metadata) if entry.is_directory() && !metadata.is_dir() => {
                    return Err(archive_conflict(&target))
                }
                Ok(metadata) if !entry.is_directory() && !metadata.is_file() => {
                    return Err(archive_conflict(&target))
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_error_for_path(&target, error)),
            }
        }
        Ok(())
    }

    fn validate_archive_chain(
        &self,
        target: &Path,
        require_directories: bool,
    ) -> Result<(), FlintError> {
        self.ensure_within(target)?;
        let relative = target
            .strip_prefix(&self.root)
            .map_err(|_| denied(target))?;
        let mut current = self.root.clone();
        for component in relative.components() {
            current.push(component.as_os_str());
            match fs::symlink_metadata(&current) {
                Ok(metadata) if is_reparse_point(&metadata) => return Err(denied(&current)),
                Ok(metadata) if require_directories && !metadata.is_dir() => {
                    return Err(archive_conflict(&current))
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => return Err(io_error_for_path(&current, error)),
            }
        }
        Ok(())
    }

    fn create_confined_directories(
        &self,
        base: &Path,
        target: &Path,
        changed: &mut Vec<PathBuf>,
    ) -> Result<(), FlintError> {
        self.ensure_within(target)?;
        let relative = target
            .strip_prefix(&self.root)
            .map_err(|_| denied(target))?;
        let mut current = self.root.clone();
        for component in relative.components() {
            current.push(component.as_os_str());
            match fs::symlink_metadata(&current) {
                Ok(metadata) if is_reparse_point(&metadata) => return Err(denied(&current)),
                Ok(metadata) if !metadata.is_dir() => return Err(archive_conflict(&current)),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&current).map_err(io_error)?;
                    let metadata = fs::symlink_metadata(&current).map_err(io_error)?;
                    if is_reparse_point(&metadata) || !metadata.is_dir() {
                        return Err(denied(&current));
                    }
                    if current.starts_with(base) {
                        changed.push(current.clone());
                    }
                }
                Err(error) => return Err(io_error_for_path(&current, error)),
            }
        }
        Ok(())
    }

    fn atomic_replace_confined(
        &self,
        base: &Path,
        target: &Path,
        bytes: &[u8],
    ) -> Result<(), FlintError> {
        let parent = target.parent().ok_or_else(|| denied(target))?;
        self.validate_archive_chain(parent, true)?;
        if !parent.starts_with(base) && parent != base {
            return Err(denied(parent));
        }
        if let Ok(metadata) = fs::symlink_metadata(target) {
            if is_reparse_point(&metadata) || !metadata.is_file() {
                return Err(denied(target));
            }
        }
        self.atomic_replace(target, bytes)
    }

    pub fn glob(&self, cwd: &Path, pattern: &str) -> Result<Vec<String>, FlintError> {
        let mask = vec![true; pattern.chars().count()];
        self.glob_with_mask(cwd, pattern, &mask)
    }

    pub fn glob_with_mask(
        &self,
        cwd: &Path,
        pattern: &str,
        mask: &[bool],
    ) -> Result<Vec<String>, FlintError> {
        let backslash_separator_mask = vec![true; pattern.chars().count()];
        self.glob_with_masks(cwd, pattern, mask, &backslash_separator_mask)
    }

    pub(crate) fn glob_with_masks(
        &self,
        cwd: &Path,
        pattern: &str,
        mask: &[bool],
        backslash_separator_mask: &[bool],
    ) -> Result<Vec<String>, FlintError> {
        if !has_active_glob(pattern, mask) {
            return Ok(vec![pattern.to_string()]);
        }
        if has_literal_windows_backslash(pattern, backslash_separator_mask) {
            return Ok(vec![pattern.to_string()]);
        }
        let components = glob_components(pattern, mask, backslash_separator_mask);
        let Some(first_glob) = components
            .iter()
            .position(|component| has_active_glob(&component.text, &component.mask))
        else {
            return Ok(vec![pattern.to_string()]);
        };
        let has_wildcard_parent = components
            .iter()
            .take(components.len().saturating_sub(1))
            .any(|component| {
                component
                    .text
                    .chars()
                    .any(|ch| matches!(ch, '*' | '?' | '['))
            });
        if has_wildcard_parent && has_protected_glob_syntax(pattern, mask) {
            return Ok(vec![pattern.to_string()]);
        }
        let mut prefix = String::new();
        for (index, component) in components.iter().enumerate().take(first_glob + 1) {
            prefix.push_str(&component.separator_before);
            if index < first_glob {
                prefix.push_str(&component.text);
            }
        }

        let mut paths = vec![prefix];
        let mut matches = Vec::new();
        for (index, component) in components.iter().enumerate().skip(first_glob) {
            let final_component = index + 1 == components.len();
            let active = has_active_glob(&component.text, &component.mask);
            let mut next_paths = Vec::new();
            for current in paths {
                let directory = if current.is_empty() { "." } else { &current };
                let candidate_prefix = if index == first_glob {
                    current.clone()
                } else {
                    format!("{current}{}", component.separator_before)
                };
                if active {
                    for entry in self.glob_read_dir(cwd, Path::new(directory))? {
                        let Some(entry_name) = entry.file_name().and_then(|value| value.to_str())
                        else {
                            continue;
                        };
                        if !glob_match_masked(&component.text, &component.mask, entry_name) {
                            continue;
                        }
                        let candidate = format!("{candidate_prefix}{entry_name}");
                        if self.glob_candidate_exists(cwd, &candidate)? {
                            if final_component {
                                matches.push(shell_pathname(Path::new(&candidate)));
                            } else {
                                next_paths.push(candidate);
                            }
                        }
                    }
                } else {
                    let candidate = format!("{candidate_prefix}{}", component.text);
                    if self.glob_candidate_exists(cwd, &candidate)? {
                        if final_component {
                            matches.push(shell_pathname(Path::new(&candidate)));
                        } else {
                            next_paths.push(candidate);
                        }
                    }
                }
            }
            paths = next_paths;
            if paths.is_empty() && !final_component {
                break;
            }
        }
        matches.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        if matches.is_empty() {
            matches.push(pattern.to_string());
        }
        Ok(matches)
    }

    fn glob_read_dir(&self, cwd: &Path, path: &Path) -> Result<Vec<PathBuf>, FlintError> {
        match self.read_dir(cwd, path) {
            Ok(entries) => Ok(entries),
            Err(error)
                if matches!(
                    error.io_failure,
                    Some(IoFailure::NotFound | IoFailure::NotADirectory)
                ) =>
            {
                self.ensure_missing_path_is_confined(cwd, path, EffectKind::Read)?;
                Ok(Vec::new())
            }
            Err(error) => Err(error),
        }
    }

    fn glob_candidate_exists(&self, cwd: &Path, path: &str) -> Result<bool, FlintError> {
        match self.resolve_existing(cwd, Path::new(path), EffectKind::Read) {
            Ok(_) => Ok(true),
            Err(error)
                if matches!(
                    error.io_failure,
                    Some(IoFailure::NotFound | IoFailure::NotADirectory)
                ) =>
            {
                self.ensure_missing_path_is_confined(cwd, Path::new(path), EffectKind::Read)?;
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn ensure_within(&self, candidate: &Path) -> Result<(), FlintError> {
        if candidate.starts_with(&self.root) {
            Ok(())
        } else {
            Err(denied(candidate))
        }
    }

    /// The grant-aware containment check. In-root effects keep their
    /// standing workspace scope; out-of-root effects run only on an exact
    /// recorded grant of the same kind. Everything else is an
    /// undeclared-effect refusal, not a containment policy — containment
    /// itself lives in the host layer (LocalPolicy and the host
    /// application), per the C36 ruling.
    fn ensure_effect(&self, kind: EffectKind, candidate: &Path) -> Result<(), FlintError> {
        if kind != EffectKind::Read {
            if let Some(state) = &self.protected_state {
                if crate::policy::identity_starts_with(candidate, state)
                    || crate::policy::identity_starts_with(state, candidate)
                {
                    return Err(FlintError::new(
                        ErrorCode::PolicyDenied,
                        "command-channel mutation of runtime control-plane state is forbidden",
                    )
                    .construct("control_plane")
                    .with_steer(Steer::new("ask_operator")));
                }
            }
        }
        if candidate.starts_with(&self.root) {
            return Ok(());
        }
        if let Ok(granted) = self.granted.lock() {
            let covered = granted
                .iter()
                .any(|(granted_kind, identity)| *granted_kind == kind && *identity == candidate);
            if covered {
                return Ok(());
            }
        }
        Err(undeclared_effect(kind, candidate))
    }

    fn ensure_missing_path_is_confined(
        &self,
        cwd: &Path,
        path: &Path,
        kind: EffectKind,
    ) -> Result<(), FlintError> {
        let candidate = absolute(cwd, path);
        let mut ancestor = candidate.as_path();
        loop {
            match fs::canonicalize(ancestor) {
                Ok(canonical) => return self.ensure_effect(kind, &canonical),
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
                {
                    match fs::symlink_metadata(ancestor) {
                        Ok(metadata) if is_reparse_point(&metadata) => {
                            return Err(denied(ancestor))
                        }
                        Ok(_) if error.kind() == std::io::ErrorKind::NotFound => {
                            return Err(io_error_for_path(ancestor, error))
                        }
                        Ok(_) => {}
                        Err(metadata_error)
                            if matches!(
                                metadata_error.kind(),
                                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                            ) => {}
                        Err(metadata_error) => {
                            return Err(io_error_for_path(ancestor, metadata_error))
                        }
                    }
                    ancestor = ancestor.parent().ok_or_else(|| denied(&candidate))?;
                }
                Err(error) => return Err(io_error_for_path(ancestor, error)),
            }
        }
    }

    fn output_journal_dir(&self) -> Option<PathBuf> {
        use sha2::{Digest, Sha256};
        let state = self.protected_state.as_ref()?;
        let workspace = Sha256::digest(self.root.as_os_str().as_encoded_bytes());
        Some(
            state
                .join("redirect-publication")
                .join(format!("{workspace:x}")),
        )
    }

    fn journal_redirect_output(
        &self,
        stage: &Path,
        file: &fs::File,
    ) -> io::Result<Option<OutputJournal>> {
        let parent = stage.parent().expect("staging file has a parent");
        let record = PendingOutput {
            version: 1,
            stage: stage.to_owned(),
            identity: opened_output_identity(file)?,
            parent_identity: output_file_identity(parent)?,
            #[cfg(windows)]
            native: None,
        };
        self.journal_pending_output(&record)
    }

    fn journal_pending_output(&self, record: &PendingOutput) -> io::Result<Option<OutputJournal>> {
        let Some(directory) = self.output_journal_dir() else {
            return Ok(None);
        };
        if !identity_starts_with(&record.stage, &self.root) {
            return Ok(None);
        }
        let category = directory
            .parent()
            .expect("journal has a category directory");
        let state = category.parent().expect("journal has a state root");
        fs::create_dir_all(state)?;
        for path in [category, directory.as_path()] {
            match fs::create_dir(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            let metadata = fs::symlink_metadata(path)?;
            if !metadata.is_dir()
                || is_reparse_point(&metadata)
                || !same_path_identity(&fs::canonicalize(path)?, path)
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "redirect journal directory changed identity",
                ));
            }
        }
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let name = format!(
            "{}-{timestamp}.json",
            record
                .stage
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
        );
        let path = directory.join(name);
        let mut journal = OutputJournal {
            file: open_output_journal(&path, true)?,
            path,
        };
        let recorded = serde_json::to_writer(&mut journal.file, record)
            .map_err(io::Error::other)
            .and_then(|_| journal.file.sync_all())
            .and_then(|_| sync_parent_directory(&directory));
        if let Err(error) = recorded {
            journal.finish();
            return Err(error);
        }
        Ok(Some(journal))
    }

    fn recover_redirect_outputs(&self) {
        let Some(directory) = self.output_journal_dir() else {
            return;
        };
        let Ok(metadata) = fs::symlink_metadata(&directory) else {
            return;
        };
        if !metadata.is_dir()
            || is_reparse_point(&metadata)
            || !fs::canonicalize(&directory)
                .is_ok_and(|actual| same_path_identity(&actual, &directory))
        {
            return;
        }
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
                continue;
            }
            // The publisher holds this record open exclusively through its
            // final rename. A live publisher is never interrupted by recovery.
            let Ok(file) = open_output_journal(&path, false) else {
                continue;
            };
            let mut bytes = Vec::new();
            if (&file).take(64 * 1024).read_to_end(&mut bytes).is_err() {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<PendingOutput>(&bytes) else {
                continue;
            };
            let Some(parent) = record.stage.parent() else {
                continue;
            };
            let filename = record
                .stage
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            let valid_stage = filename
                .strip_prefix(".flint-")
                .and_then(|rest| rest.strip_suffix(".tmp"))
                .and_then(|rest| rest.split_once('-'))
                .is_some_and(|(pid, sequence)| {
                    pid.parse::<u32>().is_ok() && sequence.parse::<u64>().is_ok()
                });
            if record.version != 1
                || !valid_stage
                || self
                    .ensure_effect(EffectKind::Delete, &record.stage)
                    .is_err()
                || !identity_starts_with(parent, &self.root)
                || !fs::canonicalize(parent).is_ok_and(|actual| same_path_identity(&actual, parent))
                || output_file_identity(parent).ok() != Some(record.parent_identity)
            {
                continue;
            }
            if remove_pending_output(&record).is_err() {
                continue;
            }
            #[cfg(windows)]
            if let Some(native) = &record.native {
                if native.path == record.stage
                    || self
                        .ensure_effect(EffectKind::Delete, &native.path)
                        .is_err()
                    || remove_native_placeholder(&record, &mut None).is_err()
                {
                    continue;
                }
            }
            OutputJournal { path, file }.finish();
        }
    }

    fn atomic_replace(&self, target: &Path, bytes: &[u8]) -> Result<(), FlintError> {
        self.replace_output(target, bytes, false, None)
    }

    fn replace_output(
        &self,
        target: &Path,
        bytes: &[u8],
        recoverable: bool,
        native: Option<&mut NativeRedirect>,
    ) -> Result<(), FlintError> {
        let parent = target.parent().ok_or_else(|| denied(target))?;
        let metadata = fs::metadata(parent).map_err(io_error)?;
        if !metadata.is_dir() {
            return Err(io_error(std::io::ErrorKind::NotADirectory.into()));
        }
        #[cfg(windows)]
        let guarded = recoverable
            && self.protected_state.is_some()
            && identity_starts_with(target, &self.root);
        #[cfg(windows)]
        let staged = if guarded {
            create_guarded_stage(parent)
        } else {
            create_staged_file(parent)
        };
        #[cfg(not(windows))]
        let staged = create_staged_file(parent);
        let (temporary, mut file) = staged.map_err(io_error)?;
        let journal = if recoverable {
            match self.journal_redirect_output(&temporary, &file) {
                Ok(journal) => journal,
                Err(error) => {
                    drop(file);
                    let _ = fs::remove_file(&temporary);
                    return Err(io_error(error));
                }
            }
        } else {
            None
        };
        let written = file.write_all(bytes).and_then(|_| file.sync_all());
        #[cfg(windows)]
        let written = written.and_then(|()| {
            if guarded {
                if journal.is_none() {
                    return Err(io::Error::other("guarded output has no recovery journal"));
                }
                crate::process::retain_on_close(&file)?;
            }
            Ok(())
        });
        drop(file);
        let published = written.map_err(io_error).and_then(|()| {
            #[cfg(windows)]
            if let Some(native) = native {
                let source = windows_filesystem_wide(&temporary).map_err(io_error)?;
                let destination = windows_filesystem_wide(target).map_err(io_error)?;
                native.retire()?;
                return crate::process::publish_file(&source, &destination, false)
                    .map_err(|error| io_error_for_path(target, error));
            }
            #[cfg(not(windows))]
            let _ = native;
            publish_staged_file(&temporary, target).map_err(io_error)
        });
        if let Err(error) = published {
            let cleanup = fs::remove_file(&temporary);
            if cleanup.is_ok()
                || cleanup.is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
            {
                if let Some(journal) = journal {
                    journal.finish();
                }
            }
            return Err(error);
        }
        if let Err(error) = sync_parent_directory(parent) {
            return Err(FlintError::new(
                ErrorCode::ExecutionFailed,
                format!("write was published but its directory could not be synced: {error}"),
            )
            .construct("filesystem_partial_publication")
            .cleanup(false)
            .partial_mutations(vec![target.to_path_buf()]));
        }
        if let Some(journal) = journal {
            journal.finish();
        }
        Ok(())
    }

    fn write_contents(
        &self,
        prepared: &PreparedOutputPath,
        bytes: &[u8],
        append: bool,
    ) -> Result<(), FlintError> {
        if !append {
            return self.atomic_replace(&prepared.path, bytes);
        }

        // Keep append at the existing file object. An atomic replacement would
        // discard appends made by another Flint invocation or an external process.
        let mut options = OpenOptions::new();
        options.append(true).create_new(prepared.target.is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let mut file = options.open(&prepared.path).map_err(io_error)?;
        if let Some(expected) = prepared.target {
            if opened_output_identity(&file).map_err(io_error)? != expected {
                return Err(FlintError::new(
                    ErrorCode::IoDenied,
                    "append target changed before publication",
                ));
            }
        }
        file.write_all(bytes)
            .and_then(|_| file.sync_data())
            .map_err(|error| {
                io_error(error)
                    .cleanup(false)
                    .partial_mutations(vec![prepared.path.clone()])
            })
    }

    fn copy_resolved(
        &self,
        source: &Path,
        destination: &Path,
        recursive: bool,
        changed: &mut Vec<PathBuf>,
    ) -> Result<(), FlintError> {
        let metadata = fs::symlink_metadata(source).map_err(io_error)?;
        if is_reparse_point(&metadata) {
            return Err(denied(source));
        }
        if metadata.is_dir() {
            if !recursive {
                return Err(io_error(io::ErrorKind::IsADirectory.into()).construct("copy_source"));
            }
            match fs::create_dir(destination) {
                Ok(()) => changed.push(destination.to_path_buf()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let metadata = fs::symlink_metadata(destination).map_err(io_error)?;
                    if is_reparse_point(&metadata) {
                        return Err(denied(destination));
                    }
                    if !metadata.is_dir() {
                        return Err(io_error(error));
                    }
                }
                Err(error) => return Err(io_error(error)),
            }
            let mut entries = fs::read_dir(source)
                .map_err(io_error)?
                .map(|entry| entry.map(|entry| entry.path()).map_err(io_error))
                .collect::<Result<Vec<_>, _>>()?;
            entries.sort();
            for entry in entries {
                self.copy_resolved(
                    &entry,
                    &destination.join(entry.file_name().unwrap()),
                    true,
                    changed,
                )?;
            }
        } else {
            match fs::symlink_metadata(destination) {
                Ok(metadata) if is_reparse_point(&metadata) => return Err(denied(destination)),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_error(error)),
            }
            if Self::same_file(source, destination) {
                return Err(FlintError::new(
                    ErrorCode::ExecutionFailed,
                    "source and destination are the same file",
                )
                .with_io_failure(IoFailure::SameFile));
            }
            fs::copy(source, destination).map_err(io_error)?;
            changed.push(destination.to_path_buf());
        }
        Ok(())
    }
}

fn with_completed_mutations(mut error: FlintError, changed: Vec<PathBuf>) -> FlintError {
    if !changed.is_empty() {
        error.partial_mutations.extend(changed);
        error.cleanup_complete = Some(false);
    }
    error
}

#[derive(PartialEq, Eq)]
pub(crate) struct PreparedOutputPath {
    pub(crate) path: PathBuf,
    target: Option<(u64, u64)>,
    parent: Option<(u64, u64)>,
}

impl PreparedOutputPath {
    pub(crate) fn same_destination(&self, other: &Self) -> bool {
        self.parent == other.parent
            && self.target == other.target
            && same_path_identity(&self.path, &other.path)
    }
}

impl FileSystem {
    pub(crate) fn with_redirected_reads(&self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut view = self.clone();
        view.redirected_reads.extend(paths);
        view
    }

    /// Resolve and inspect every output target before dispatch, without
    /// creating any of the requested outputs or their parent directories.
    pub(crate) fn prepare_output(
        &self,
        cwd: &Path,
        original: &Path,
    ) -> Result<PreparedOutputPath, FlintError> {
        let path = self.resolve_for_create(cwd, original, EffectKind::Write)?;
        if is_null(&path) {
            return Ok(PreparedOutputPath {
                path,
                target: None,
                parent: None,
            });
        }
        let parent = path.parent().ok_or_else(|| denied(&path))?;
        let parent_metadata =
            fs::metadata(parent).map_err(|error| io_error_for_path(parent, error))?;
        if !parent_metadata.is_dir() {
            return Err(io_error_for_path(
                parent,
                std::io::ErrorKind::NotADirectory.into(),
            ));
        }
        let target = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !is_reparse_point(&metadata) => {
                Some(output_file_identity(&path).map_err(|error| io_error_for_path(&path, error))?)
            }
            Ok(metadata) if metadata.is_dir() && !is_reparse_point(&metadata) => {
                return Err(io_error_for_path(&path, io::ErrorKind::IsADirectory.into()));
            }
            Ok(_) => return Err(denied(&path)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(io_error_for_path(&path, error)),
        };
        let parent =
            Some(output_file_identity(parent).map_err(|error| io_error_for_path(parent, error))?);
        Ok(PreparedOutputPath {
            path,
            target,
            parent,
        })
    }

    pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
        crate::policy::identity_starts_with(a, b) && crate::policy::identity_starts_with(b, a)
            || output_file_identity(a)
                .ok()
                .zip(output_file_identity(b).ok())
                .is_some_and(|(a, b)| a == b)
    }

    #[cfg(not(windows))]
    pub(crate) fn open_native_redirect(
        &self,
        _cwd: &Path,
        _original: &Path,
        _prepared: &PreparedOutputPath,
    ) -> Result<Option<NativeRedirect>, FlintError> {
        Ok(None)
    }

    #[cfg(windows)]
    pub(crate) fn open_native_redirect(
        &self,
        cwd: &Path,
        original: &Path,
        prepared: &PreparedOutputPath,
    ) -> Result<Option<NativeRedirect>, FlintError> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };

        if prepared.target.is_some()
            || is_null(&prepared.path)
            || self.protected_state.is_none()
            || !identity_starts_with(&prepared.path, &self.root)
        {
            return Ok(None);
        }
        let lock = output_write_lock(&prepared.path);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.prepare_output(cwd, original)? != *prepared {
            return Err(FlintError::new(
                ErrorCode::IoDenied,
                "native redirection changed before launch",
            )
            .construct("redirection"));
        }

        let parent = prepared
            .path
            .parent()
            .expect("prepared native output has a parent");
        let (stage, file) = create_guarded_stage(parent).map_err(io_error)?;
        let ready = (|| -> io::Result<NativeRedirect> {
            let metadata = file.metadata()?;
            let identity = opened_output_identity(&file)?;
            let parent_identity = output_file_identity(parent)?;
            if Some(parent_identity) != prepared.parent
                || !same_path_identity(&crate::process::canonical_file_path(&file)?, &stage)
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "native redirection parent changed",
                ));
            }
            let pin = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&stage)?;
            if opened_output_identity(&pin)? != identity {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "native staging file changed",
                ));
            }
            let record = PendingOutput {
                version: 1,
                stage: stage.clone(),
                identity,
                parent_identity,
                native: Some(NativeOutputWitness {
                    path: prepared.path.clone(),
                    creation: metadata.creation_time(),
                    last_write: metadata.last_write_time(),
                    attributes: metadata.file_attributes(),
                }),
            };
            file.sync_all()?;
            let journal = self
                .journal_pending_output(&record)?
                .ok_or_else(|| io::Error::other("native redirection has no recovery journal"))?;
            crate::process::retain_on_close(&file)?;
            Ok(NativeRedirect {
                record,
                pin: Some(pin),
                journal: Some(journal),
            })
        })();
        drop(file);
        let pending = match ready {
            Ok(pending) => pending,
            Err(error) => {
                let _ = fs::remove_file(&stage);
                return Err(io_error_for_path(&prepared.path, error));
            }
        };
        let expose = windows_filesystem_wide(&stage).and_then(|source| {
            let destination = windows_filesystem_wide(&prepared.path)?;
            crate::process::publish_file(&source, &destination, false)
        });
        if let Err(error) = expose {
            drop(pending);
            return Err(io_error_for_path(&prepared.path, error));
        }
        Ok(Some(pending))
    }

    pub(crate) fn publish_prepared_output(
        &self,
        cwd: &Path,
        original: &Path,
        prepared: &PreparedOutputPath,
        bytes: &[u8],
        append: bool,
        native: Option<&mut NativeRedirect>,
    ) -> Result<PathBuf, FlintError> {
        if is_null(&prepared.path) {
            return Ok(prepared.path.clone());
        }
        let lock = output_write_lock(&prepared.path);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let observed = self.prepare_output(cwd, original)?;
        #[cfg(windows)]
        if let Some(placeholder) = native {
            if !same_path_identity(&observed.path, &prepared.path)
                || observed.parent != prepared.parent
                || observed.target != Some(placeholder.record.identity)
            {
                let mut error = FlintError::new(
                    ErrorCode::IoDenied,
                    "native redirection target changed before publication",
                )
                .construct("redirection");
                if observed.target.is_some() {
                    error = error.partial_mutations(vec![observed.path]);
                }
                return Err(error);
            }
            self.replace_output(&prepared.path, bytes, true, Some(placeholder))?;
            return Ok(prepared.path.clone());
        }
        #[cfg(not(windows))]
        let _ = native;
        if observed != *prepared {
            return Err(FlintError::new(
                ErrorCode::IoDenied,
                "redirection target changed before publication",
            ));
        }
        if append {
            self.write_contents(prepared, bytes, true)?;
        } else {
            self.replace_output(&prepared.path, bytes, true, None)?;
        }
        Ok(prepared.path.clone())
    }
}

#[cfg(unix)]
fn output_file_identity(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(unix)]
fn opened_output_identity(file: &fs::File) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn opened_output_identity(file: &fs::File) -> std::io::Result<(u64, u64)> {
    crate::process::file_identity(file)
}

#[cfg(windows)]
fn output_file_identity(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
    };
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    crate::process::file_identity(&file)
}

pub fn is_null(path: &Path) -> bool {
    path == Path::new("/dev/null") || path.to_string_lossy().eq_ignore_ascii_case("NUL")
}

pub(crate) fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    let path = filesystem_spelling(path);
    if path.is_absolute() {
        path.into_owned()
    } else {
        filesystem_spelling(cwd).join(path)
    }
}

fn filesystem_spelling(path: &Path) -> Cow<'_, Path> {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use std::path::Prefix;

        // Windows verbatim disk and UNC paths require backslash separators.
        if path.as_os_str().as_encoded_bytes().contains(&b'/')
            && matches!(
                path.components().next(),
                Some(Component::Prefix(prefix))
                    if matches!(prefix.kind(), Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(..))
            )
        {
            let wide: Vec<_> = path
                .as_os_str()
                .encode_wide()
                .map(|unit| {
                    if unit == u16::from(b'/') {
                        u16::from(b'\\')
                    } else {
                        unit
                    }
                })
                .collect();
            return Cow::Owned(PathBuf::from(OsString::from_wide(&wide)));
        }
    }
    Cow::Borrowed(path)
}

pub(crate) fn has_literal_windows_backslash(pattern: &str, mask: &[bool]) -> bool {
    #[cfg(windows)]
    {
        pattern
            .chars()
            .enumerate()
            .any(|(index, ch)| ch == '\\' && !mask.get(index).copied().unwrap_or(false))
    }
    #[cfg(not(windows))]
    {
        let _ = (pattern, mask);
        false
    }
}

fn shell_pathname(path: &Path) -> String {
    let path = path.to_string_lossy();
    #[cfg(windows)]
    {
        path.replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        path.into_owned()
    }
}

pub(crate) fn lexically_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str())
            }
        }
    }
    normalized
}

fn denied(path: &Path) -> FlintError {
    FlintError::new(
        ErrorCode::PolicyDenied,
        format!("path escapes workspace: {}", path.display()),
    )
    .construct("path")
    .with_steer(Steer::new("use_workspace_path"))
}

fn undeclared_effect(kind: EffectKind, path: &Path) -> FlintError {
    let kind = match kind {
        EffectKind::Read => "Read",
        EffectKind::Write => "Write",
        EffectKind::Delete => "Delete",
    };
    FlintError::new(
        ErrorCode::IoDenied,
        format!(
            "FlintIo rejected an undeclared {kind} effect on {}",
            path.display()
        ),
    )
    .construct("path")
    .with_steer(Steer::new("use_workspace_path"))
}

fn archive_conflict(path: &Path) -> FlintError {
    FlintError::new(
        ErrorCode::ExecutionFailed,
        format!(
            "archive entry conflicts with existing filesystem object: {}",
            path.display()
        ),
    )
    .construct("archive_entry")
}

fn io_error(error: std::io::Error) -> FlintError {
    let failure = IoFailure::from(error.kind());
    FlintError::new(ErrorCode::ExecutionFailed, error.to_string()).with_io_failure(failure)
}

fn io_error_for_path(path: &Path, error: std::io::Error) -> FlintError {
    let failure = if error.kind() == std::io::ErrorKind::NotFound
        && path.parent().is_some_and(has_non_directory_ancestor)
    {
        IoFailure::NotADirectory
    } else {
        IoFailure::from(error.kind())
    };
    FlintError::new(ErrorCode::ExecutionFailed, error.to_string()).with_io_failure(failure)
}

fn has_trailing_separator(path: impl AsRef<Path>) -> bool {
    path.as_ref()
        .as_os_str()
        .to_string_lossy()
        .ends_with(['/', '\\'])
}

fn first_non_directory_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = Some(path);
    while let Some(candidate) = current {
        match fs::metadata(candidate) {
            Ok(metadata) if !metadata.is_dir() => return Some(candidate.to_path_buf()),
            Ok(_) => return None,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                current = candidate.parent();
            }
            Err(_) => return None,
        }
    }
    None
}

fn has_non_directory_ancestor(path: &Path) -> bool {
    first_non_directory_ancestor(path).is_some()
}

pub(crate) fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    let is_symlink = metadata.file_type().is_symlink();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        is_symlink || metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        is_symlink
    }
}

fn is_directory_entry(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.is_dir()
            || metadata.file_attributes()
                & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY
                != 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_dir()
    }
}

struct GlobComponent {
    text: String,
    mask: Vec<bool>,
    separator_before: String,
}

fn glob_components(pattern: &str, mask: &[bool], separator_mask: &[bool]) -> Vec<GlobComponent> {
    let mut components = Vec::new();
    let mut separator_before = String::new();
    let mut text = String::new();
    let mut component_mask = Vec::new();
    for (index, ch) in pattern.chars().enumerate() {
        let separator = ch == '/'
            || (cfg!(windows) && ch == '\\' && separator_mask.get(index).copied().unwrap_or(false));
        if separator {
            if !text.is_empty() {
                components.push(GlobComponent {
                    text: std::mem::take(&mut text),
                    mask: std::mem::take(&mut component_mask),
                    separator_before: std::mem::take(&mut separator_before),
                });
            }
            separator_before.push(ch);
        } else {
            text.push(ch);
            component_mask.push(mask.get(index).copied().unwrap_or(false));
        }
    }
    if !text.is_empty() {
        components.push(GlobComponent {
            text,
            mask: component_mask,
            separator_before,
        });
    }
    components
}

fn has_active_glob(pattern: &str, mask: &[bool]) -> bool {
    pattern.chars().enumerate().any(|(index, ch)| {
        mask.get(index).copied().unwrap_or(false) && matches!(ch, '*' | '?' | '[')
    })
}

fn has_protected_glob_syntax(pattern: &str, mask: &[bool]) -> bool {
    let mut in_class = false;
    for (index, ch) in pattern.chars().enumerate() {
        let active = mask.get(index).copied().unwrap_or(false);
        match ch {
            '[' if !active => return true,
            '[' => in_class = true,
            ']' if !active => return true,
            ']' => in_class = false,
            '*' | '?' if !active => return true,
            '-' | '!' | '^' if in_class && !active => return true,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
fn glob_match(pattern: &str, value: &str) -> bool {
    let mask = vec![true; pattern.chars().count()];
    glob_match_masked(pattern, &mask, value)
}

fn glob_match_masked(pattern: &str, mask: &[bool], value: &str) -> bool {
    flint_core::pattern::matches(pattern, mask, value)
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn du_measurement_stays_bound_to_an_attribute_only_handle() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("input");
        std::fs::write(&path, vec![b'a'; 8192]).unwrap();
        let file = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .open(&path)
            .unwrap();
        let plan = crate::du_usage::parse(&["-x".into()]).unwrap();
        let before = crate::du_usage::from_file(&file, &plan).unwrap();
        let id = crate::process::volume_file_id(&file).unwrap();
        std::fs::rename(&path, temp.path().join("original")).unwrap();
        std::fs::write(&path, b"new").unwrap();
        let replacement = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .open(&path)
            .unwrap();
        assert_ne!(id, crate::process::volume_file_id(&replacement).unwrap());
        assert_eq!(id, crate::process::volume_file_id(&file).unwrap());
        assert_eq!(
            before.bytes,
            crate::du_usage::from_file(&file, &plan).unwrap().bytes
        );
        let logical = crate::du_usage::parse(&["-b".into()]).unwrap();
        assert_eq!(
            crate::du_usage::from_file(&file, &logical).unwrap().bytes,
            8192
        );
        assert_eq!(
            crate::du_usage::from_file(&replacement, &logical)
                .unwrap()
                .bytes,
            3
        );
    }

    use super::*;

    #[test]
    fn glob_matching_is_small_and_deterministic() {
        assert!(glob_match("*.rs", "main.rs"));
        assert!(glob_match("file?.[ch]", "file1.c"));
        assert!(!glob_match("*.rs", "main.c"));
    }

    #[test]
    fn redirect_recovery_waits_for_the_publisher_then_removes_its_stage() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let broker = FileSystem::for_execution(workspace.path(), state.path()).unwrap();
        let target = broker.root().join("result");
        fs::write(&target, b"original").unwrap();
        let (stage, mut file) = create_staged_file(broker.root()).unwrap();
        let journal = broker
            .journal_redirect_output(&stage, &file)
            .unwrap()
            .unwrap();
        let journal_path = journal.path.clone();
        file.write_all(b"partial payload").unwrap();
        drop(file);

        FileSystem::for_execution(workspace.path(), state.path()).unwrap();
        assert!(stage.is_file());
        assert!(journal_path.is_file());
        drop(journal);

        FileSystem::for_execution(workspace.path(), state.path()).unwrap();
        assert!(!stage.exists());
        assert!(!journal_path.exists());
        assert_eq!(fs::read(target).unwrap(), b"original");
    }

    #[cfg(windows)]
    #[test]
    fn redirect_guard_leaves_no_stage_when_the_creation_handle_closes_before_journaling() {
        let workspace = tempfile::tempdir().unwrap();
        let (stage, guard) = create_guarded_stage(workspace.path()).unwrap();
        assert!(stage.is_file());
        drop(guard);
        assert!(!stage.exists());
    }

    #[test]
    fn redirect_recovery_preserves_a_replaced_file() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let broker = FileSystem::for_execution(workspace.path(), state.path()).unwrap();
        let (stage, file) = create_staged_file(broker.root()).unwrap();
        let journal = broker
            .journal_redirect_output(&stage, &file)
            .unwrap()
            .unwrap();
        let journal_path = journal.path.clone();
        drop(file);
        drop(journal);
        fs::rename(&stage, broker.root().join("original-stage")).unwrap();
        fs::write(&stage, b"unrelated file").unwrap();

        FileSystem::for_execution(workspace.path(), state.path()).unwrap();
        assert_eq!(fs::read(stage).unwrap(), b"unrelated file");
        assert!(!journal_path.exists());
    }

    #[tokio::test]
    async fn local_host_startup_retires_a_journal_after_publication() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let broker = FileSystem::for_execution(workspace.path(), state.path()).unwrap();
        let target = broker.root().join("result");
        let (stage, mut file) = create_staged_file(broker.root()).unwrap();
        let journal = broker
            .journal_redirect_output(&stage, &file)
            .unwrap()
            .unwrap();
        let journal_path = journal.path.clone();
        file.write_all(b"published").unwrap();
        file.sync_all().unwrap();
        drop(file);
        publish_staged_file(&stage, &target).unwrap();
        drop(journal);

        let _host = crate::LocalHost::open(crate::LocalHostOptions {
            workspace_root: workspace.path().into(),
            state_root: state.path().into(),
            noninteractive: true,
        })
        .await
        .unwrap();

        assert!(!journal_path.exists());
        assert_eq!(fs::read(target).unwrap(), b"published");
    }

    #[test]
    fn prepare_output_rejects_invalid_targets_without_creating_them() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let filesystem = FileSystem::new(&root).unwrap();

        assert!(filesystem
            .prepare_output(&root, Path::new("missing/output.txt"))
            .is_err());
        assert!(!root.join("missing").exists());

        fs::write(root.join("regular-file"), b"data").unwrap();
        assert!(filesystem
            .prepare_output(&root, Path::new("regular-file/output.txt"))
            .is_err());

        fs::create_dir(root.join("directory")).unwrap();
        assert!(filesystem
            .prepare_output(&root, Path::new("directory"))
            .is_err());
    }

    #[test]
    fn same_file_recognizes_hard_link_aliases() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first.txt");
        let alias = temp.path().join("alias.txt");
        let other = temp.path().join("other.txt");
        fs::write(&first, b"same object").unwrap();
        fs::hard_link(&first, &alias).unwrap();
        fs::write(&other, b"different object").unwrap();

        assert!(FileSystem::same_file(&first, &alias));
        assert!(!FileSystem::same_file(&first, &other));
    }

    #[test]
    fn prepared_output_rejects_a_replaced_parent_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let directory = root.join("output-dir");
        fs::create_dir(&directory).unwrap();
        let filesystem = FileSystem::new(&root).unwrap();
        let original = directory.join("output.txt");
        let prepared = filesystem
            .prepare_output(&root, Path::new("output-dir/output.txt"))
            .unwrap();

        fs::rename(&directory, root.join("old-output-dir")).unwrap();
        fs::create_dir(&directory).unwrap();
        assert!(filesystem
            .publish_prepared_output(&root, &original, &prepared, b"new", false, None)
            .is_err());
        assert!(!directory.join("output.txt").exists());
    }
}

#[cfg(test)]
mod recursive_prepare_stop_test {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU8, Ordering};

    #[test]
    fn recursive_remove_plan_stops_inside_discovery_without_mutating() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let tree = root.join("tree");
        fs::create_dir_all(tree.join("nested")).unwrap();
        for i in 0..16 {
            fs::write(tree.join("nested").join(i.to_string()), b"inert").unwrap();
        }
        let filesystem = FileSystem::new(root).unwrap();
        let expected = filesystem
            .recursive_delete_targets(root, Path::new("tree"))
            .unwrap();
        assert_eq!(expected.len(), 18);
        for (reason, code) in [(1, ErrorCode::Cancelled), (2, ErrorCode::TimedOut)] {
            let calls = Cell::new(0);
            let flag = AtomicU8::new(0);
            let error = filesystem
                .recursive_delete_targets_with_check(root, Path::new("tree"), &|| {
                    calls.set(calls.get() + 1);
                    if calls.get() == 9 {
                        flag.store(reason, Ordering::Release);
                    }
                    crate::api::check_cancellation(Some(&flag))
                })
                .unwrap_err();
            assert_eq!(error.code, code);
            assert_eq!(error.cleanup_complete, Some(true));
            assert_eq!(calls.get(), 9);
            assert_eq!(
                filesystem
                    .recursive_delete_targets(root, Path::new("tree"))
                    .unwrap(),
                expected,
            );
        }
    }
}
