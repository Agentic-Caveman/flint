use flint_core::{ErrorCode, FlintError, Steer};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "symbols")]
use flint_symbols::{CommittedFileIdentity, SymbolMutationTransaction, VersionedFile};
#[cfg(feature = "symbols")]
use serde::{Deserialize, Serialize};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(crate) fn canonicalize_or_create(path: &Path) -> Result<PathBuf, std::io::Error> {
    fs::canonicalize(path).or_else(|_| {
        fs::create_dir_all(path)?;
        fs::canonicalize(path)
    })
}

pub(crate) fn canonicalize_for_create(path: &Path) -> Result<PathBuf, std::io::Error> {
    let candidate = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir()?.join(path) };
    if candidate.exists() { return fs::canonicalize(candidate); }
    let mut ancestor = candidate.as_path();
    while !ancestor.exists() {
        ancestor = ancestor.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no existing ancestor"))?;
    }
    Ok(fs::canonicalize(ancestor)?.join(candidate.strip_prefix(ancestor).map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid path"))?))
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

#[derive(Debug, Clone)]
pub struct FileSystem {
    root: PathBuf,
    lexical_root: PathBuf,
}

impl FileSystem {
    pub fn new(root: &Path) -> Result<Self, FlintError> {
        let lexical_root = lexically_normalize(&if root.is_absolute() { root.to_path_buf() } else { std::env::current_dir().map_err(io_error)?.join(root) });
        let root = fs::canonicalize(root).map_err(io_error)?;
        Ok(Self { root, lexical_root })
    }

    pub fn root(&self) -> &Path { &self.root }

    pub fn lexical(&self, cwd: &Path, path: &Path) -> PathBuf {
        if is_null(path) { return PathBuf::from("NUL"); }
        let normalized = lexically_normalize(&absolute(cwd, path));
        if normalized.starts_with(&self.root) {
            normalized
        } else if let Ok(relative) = normalized.strip_prefix(&self.lexical_root) {
            self.root.join(relative)
        } else {
            normalized
        }
    }

    pub fn resolve_existing(&self, cwd: &Path, path: &Path) -> Result<PathBuf, FlintError> {
        if is_null(path) { return Ok(PathBuf::from("NUL")); }
        let candidate = absolute(cwd, path);
        let canonical = fs::canonicalize(&candidate).map_err(io_error)?;
        self.ensure_within(&canonical)?;
        Ok(canonical)
    }

    pub fn resolve_entry(&self, cwd: &Path, path: &Path) -> Result<PathBuf, FlintError> {
        if is_null(path) { return Ok(PathBuf::from("NUL")); }
        if !matches!(path.components().next_back(), Some(Component::Normal(_))) {
            return self.resolve_existing(cwd, path);
        }
        let candidate = absolute(cwd, path);
        if candidate == self.root {
            return Ok(self.root.clone());
        }
        let parent = candidate.parent().ok_or_else(|| denied(&candidate))?;
        let canonical_parent = fs::canonicalize(parent).map_err(io_error)?;
        self.ensure_within(&canonical_parent)?;
        let name = candidate.file_name().expect("checked above");
        let target = canonical_parent.join(name);
        fs::symlink_metadata(&target).map_err(io_error)?;
        Ok(target)
    }

    pub fn resolve_for_create(&self, cwd: &Path, path: &Path) -> Result<PathBuf, FlintError> {
        if is_null(path) { return Ok(PathBuf::from("NUL")); }
        let candidate = absolute(cwd, path);
        if candidate.components().any(|part| matches!(part, Component::ParentDir)) {
            return Err(denied(&candidate));
        }
        if candidate.exists() { return self.resolve_existing(cwd, path); }
        let mut ancestor = candidate.as_path();
        while !ancestor.exists() {
            ancestor = ancestor.parent().ok_or_else(|| denied(&candidate))?;
        }
        let canonical_ancestor = fs::canonicalize(ancestor).map_err(io_error)?;
        self.ensure_within(&canonical_ancestor)?;
        let suffix = candidate.strip_prefix(ancestor).map_err(|_| denied(&candidate))?;
        Ok(canonical_ancestor.join(suffix))
    }

    pub fn read(&self, cwd: &Path, path: &Path) -> Result<Vec<u8>, FlintError> {
        if is_null(path) { return Ok(Vec::new()); }
        fs::read(self.resolve_existing(cwd, path)?).map_err(io_error)
    }

    pub fn read_dir(&self, cwd: &Path, path: &Path) -> Result<Vec<PathBuf>, FlintError> {
        let directory = self.resolve_existing(cwd, path)?;
        let mut entries = fs::read_dir(directory).map_err(io_error)?
            .map(|entry| entry.map(|entry| entry.path()).map_err(io_error))
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort_by(|a, b| a.to_string_lossy().as_bytes().cmp(b.to_string_lossy().as_bytes()));
        Ok(entries)
    }

    pub fn metadata(&self, cwd: &Path, path: &Path) -> Result<fs::Metadata, FlintError> {
        fs::metadata(self.resolve_existing(cwd, path)?).map_err(io_error)
    }

    pub fn entry_metadata(&self, cwd: &Path, path: &Path) -> Result<fs::Metadata, FlintError> {
        fs::symlink_metadata(self.resolve_entry(cwd, path)?).map_err(io_error)
    }

    pub fn create_dir(&self, cwd: &Path, path: &Path, parents: bool) -> Result<PathBuf, FlintError> {
        let target = self.resolve_for_create(cwd, path)?;
        if parents { fs::create_dir_all(&target) } else { fs::create_dir(&target) }.map_err(io_error)?;
        Ok(target)
    }

    pub fn touch(&self, cwd: &Path, path: &Path) -> Result<PathBuf, FlintError> {
        let target = self.resolve_for_create(cwd, path)?;
        OpenOptions::new().create(true).append(true).open(&target).map_err(io_error)?;
        Ok(target)
    }

    pub fn write(&self, cwd: &Path, path: &Path, bytes: &[u8], append: bool) -> Result<PathBuf, FlintError> {
        if is_null(path) { return Ok(PathBuf::from("NUL")); }
        let target = self.resolve_for_create(cwd, path)?;
        if append {
            OpenOptions::new().create(true).append(true).open(&target).and_then(|mut file| file.write_all(bytes)).map_err(io_error)?;
        } else {
            self.atomic_replace(&target, bytes)?;
        }
        Ok(target)
    }

    pub fn remove(&self, cwd: &Path, path: &Path, recursive: bool, force: bool) -> Result<PathBuf, FlintError> {
        let target = match self.resolve_entry(cwd, path) {
            Ok(target) => target,
            Err(error) if force && matches!(error.code, ErrorCode::IoDenied) => return Ok(absolute(cwd, path)),
            Err(error) => return Err(error),
        };
        if target == self.root { return Err(denied(&target)); }
        let metadata = fs::symlink_metadata(&target).map_err(io_error)?;
        if metadata.is_dir() {
            if recursive { fs::remove_dir_all(&target) } else { fs::remove_dir(&target) }
        } else { fs::remove_file(&target) }.map_err(io_error)?;
        Ok(target)
    }

    pub fn copy(&self, cwd: &Path, source: &Path, destination: &Path, recursive: bool) -> Result<Vec<PathBuf>, FlintError> {
        let source = self.resolve_entry(cwd, source)?;
        let destination = self.resolve_for_create(cwd, destination)?;
        let mut changed = Vec::new();
        self.copy_resolved(&source, &destination, recursive, &mut changed)?;
        Ok(changed)
    }

    pub fn rename(&self, cwd: &Path, source: &Path, destination: &Path) -> Result<Vec<PathBuf>, FlintError> {
        let source = self.resolve_entry(cwd, source)?;
        let destination = self.resolve_for_create(cwd, destination)?;
        match fs::rename(&source, &destination) {
            Ok(()) => Ok(vec![source, destination]),
            Err(_) => {
                let recursive = fs::metadata(&source).map_err(io_error)?.is_dir();
                let mut changed = Vec::new();
                self.copy_resolved(&source, &destination, recursive, &mut changed)?;
                if recursive { fs::remove_dir_all(&source) } else { fs::remove_file(&source) }.map_err(io_error)?;
                changed.push(source);
                Ok(changed)
            }
        }
    }

    pub fn replace_tree(&self, cwd: &Path, destination: &Path, entries: &[(PathBuf, Vec<u8>)]) -> Result<Vec<PathBuf>, FlintError> {
        let destination = self.resolve_for_create(cwd, destination)?;
        let parent = destination.parent().ok_or_else(|| denied(&destination))?;
        let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(".flint-extract-{}-{nonce}", std::process::id()));
        let backup = parent.join(format!(".flint-backup-{}-{nonce}", std::process::id()));
        fs::create_dir(&temporary).map_err(io_error)?;
        let prepared = (|| {
            for (relative, bytes) in entries {
                if relative.is_absolute() || relative.components().any(|part| !matches!(part, Component::Normal(_))) { return Err(denied(relative)); }
                let target = temporary.join(relative);
                if let Some(parent) = target.parent() { fs::create_dir_all(parent).map_err(io_error)?; }
                fs::write(target, bytes).map_err(io_error)?;
            }
            Ok(())
        })();
        if let Err(error) = prepared { let _ = fs::remove_dir_all(&temporary); return Err(error); }
        let had_destination = destination.exists();
        if had_destination { fs::rename(&destination, &backup).map_err(io_error)?; }
        if let Err(error) = fs::rename(&temporary, &destination) {
            if had_destination { let _ = fs::rename(&backup, &destination); }
            let _ = fs::remove_dir_all(&temporary);
            return Err(io_error(error));
        }
        if had_destination { fs::remove_dir_all(&backup).map_err(io_error)?; }
        Ok(entries.iter().map(|(path, _)| destination.join(path)).collect())
    }

    pub fn commit_entries(&self, cwd: &Path, destination: &Path, entries: &[(PathBuf, Vec<u8>)]) -> Result<Vec<PathBuf>, FlintError> {
        let base = self.resolve_for_create(cwd, destination)?;
        let created_base = !base.exists();
        if created_base { fs::create_dir_all(&base).map_err(io_error)?; }
        let base = self.resolve_existing(cwd, &base)?;
        let mut targets = Vec::new();
        for (relative, bytes) in entries {
            if relative.is_absolute() || relative.components().any(|part| !matches!(part, Component::Normal(_))) { return Err(denied(relative)); }
            let target = base.join(relative);
            self.ensure_within(&target)?;
            targets.push((target, bytes));
        }
        let originals = targets.iter().map(|(target, _)| if target.exists() { fs::read(target).map(Some).map_err(io_error) } else { Ok(None) }).collect::<Result<Vec<_>, _>>()?;
        for (index, (target, bytes)) in targets.iter().enumerate() {
            if let Some(parent) = target.parent() { if let Err(error) = fs::create_dir_all(parent) { rollback(&targets[..index], &originals[..index]); return Err(io_error(error)); } }
            if let Err(error) = self.atomic_replace(target, bytes) { rollback(&targets[..index], &originals[..index]); return Err(error); }
        }
        let mut changed = targets.into_iter().map(|(target, _)| target).collect::<Vec<_>>();
        if created_base && changed.is_empty() { changed.push(base); }
        Ok(changed)
    }

    pub fn glob(&self, cwd: &Path, pattern: &str) -> Result<Vec<String>, FlintError> {
        if !pattern.bytes().any(|byte| matches!(byte, b'*' | b'?' | b'[')) { return Ok(vec![pattern.to_string()]); }
        let path = Path::new(pattern);
        let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        if parent.to_string_lossy().bytes().any(|byte| matches!(byte, b'*' | b'?' | b'[')) { return Ok(vec![pattern.to_string()]); }
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let mut matches = self.read_dir(cwd, parent)?.into_iter()
            .filter(|entry| entry.file_name().and_then(|value| value.to_str()).map(|value| glob_match(name, value)).unwrap_or(false))
            .map(|entry| if parent == Path::new(".") { entry.file_name().unwrap().to_string_lossy().into_owned() } else { parent.join(entry.file_name().unwrap()).to_string_lossy().into_owned() })
            .collect::<Vec<_>>();
        matches.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        if matches.is_empty() { matches.push(pattern.to_string()); }
        Ok(matches)
    }

    fn ensure_within(&self, candidate: &Path) -> Result<(), FlintError> {
        if candidate.starts_with(&self.root) { Ok(()) } else { Err(denied(candidate)) }
    }

    fn atomic_replace(&self, target: &Path, bytes: &[u8]) -> Result<(), FlintError> {
        let parent = target.parent().ok_or_else(|| denied(target))?;
        fs::create_dir_all(parent).map_err(io_error)?;
        let temporary = parent.join(format!(".flint-{}-{}.tmp", std::process::id(), TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)));
        let result = fs::write(&temporary, bytes).and_then(|_| fs::rename(&temporary, target));
        if result.is_err() { let _ = fs::remove_file(&temporary); }
        result.map_err(io_error)
    }

    #[cfg(feature = "symbols")]
    pub(crate) fn read_symbol_file(&self, path: &Path) -> Result<VersionedFile, FlintError> {
        let target = self.resolve_existing(&self.root, path)?;
        let bytes = fs::read(&target).map_err(io_error)?;
        let metadata = fs::metadata(&target).map_err(io_error)?;
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| format!("{}:{}", duration.as_nanos(), metadata.len()));
        Ok(VersionedFile::from_bytes(bytes, modified))
    }

    #[cfg(feature = "symbols")]
    pub(crate) fn commit_symbol_transaction(
        &self,
        state_root: &Path,
        transaction: &SymbolMutationTransaction,
        fault: Option<TransactionFault>,
    ) -> Result<Vec<CommittedFileIdentity>, FlintError> {
        validate_transaction_id(&transaction.transaction_id)?;
        let transaction_root = state_root.join("transactions").join(&transaction.transaction_id);
        if transaction_root.exists() {
            return Err(FlintError::new(ErrorCode::InternalError, "transaction journal already exists"));
        }
        fs::create_dir_all(transaction_root.join("staged")).map_err(io_error)?;
        fs::create_dir_all(transaction_root.join("backups")).map_err(io_error)?;

        let mut journal = SymbolTransactionJournal {
            schema_version: 1,
            phase: TransactionPhase::Prepared,
            transaction: transaction.clone(),
            activated: 0,
            permissions: Vec::new(),
        };
        write_journal(&transaction_root, &journal)?;
        fail_if(fault, TransactionFault::AfterJournal)?;

        let mut before = Vec::with_capacity(transaction.files.len());
        for (index, change) in transaction.files.iter().enumerate() {
            let target = self.resolve_for_create(&self.root, &change.path)?;
            self.ensure_within(&target)?;
            let current = if target.exists() {
                Some(self.read_symbol_file(&change.path)?)
            } else {
                None
            };
            match (&change.expected_identity, &current) {
                (Some(expected), Some(current)) if expected == &current.identity => {}
                (None, None) if change.created => {}
                _ => {
                    let _ = fs::remove_dir_all(&transaction_root);
                    return Err(FlintError::new(ErrorCode::PolicyDenied, "rename base identity changed"));
                }
            }
            durable_write(&transaction_root.join("staged").join(format!("{index}.bin")), &change.output)?;
            before.push(current.map(|file| file.identity));
        }
        journal.phase = TransactionPhase::Staged;
        write_journal(&transaction_root, &journal)?;
        fail_if(fault, TransactionFault::AfterStage)?;

        for (index, change) in transaction.files.iter().enumerate() {
            let target = self.resolve_for_create(&self.root, &change.path)?;
            if target.exists() {
                durable_write(
                    &transaction_root.join("backups").join(format!("{index}.bin")),
                    &fs::read(&target).map_err(io_error)?,
                )?;
                journal.permissions.push(Some(permission_record(&target)?));
            } else {
                journal.permissions.push(None);
            }
        }
        journal.phase = TransactionPhase::BackedUp;
        write_journal(&transaction_root, &journal)?;
        fail_if(fault, TransactionFault::AfterBackup)?;

        // Recheck exact bases immediately before the first activation.
        for change in &transaction.files {
            let target = self.resolve_for_create(&self.root, &change.path)?;
            let current = if target.exists() {
                Some(self.read_symbol_file(&change.path)?.identity)
            } else {
                None
            };
            if current != change.expected_identity {
                let _ = fs::remove_dir_all(&transaction_root);
                return Err(FlintError::new(ErrorCode::PolicyDenied, "rename base identity changed before activation"));
            }
        }

        for (index, change) in transaction.files.iter().enumerate() {
            let target = self.resolve_for_create(&self.root, &change.path)?;
            let activation = (|| {
                self.atomic_replace(&target, &change.output)?;
                journal.activated = index + 1;
                journal.phase = TransactionPhase::Activating;
                if let Some(permission) = &journal.permissions[index] {
                    apply_permission(&target, permission)?;
                }
                write_journal(&transaction_root, &journal)
            })();
            if let Err(error) = activation {
                if let Err(rollback_error) = restore_transaction(self, &transaction_root, &journal) {
                    return Err(FlintError::new(
                        ErrorCode::CleanupFailed,
                        format!("rename activation failed: {}; rollback incomplete: {}", error.message, rollback_error.message),
                    ));
                }
                let _ = fs::remove_dir_all(&transaction_root);
                return Err(error);
            }
            if index == 0 {
                fail_if(fault, TransactionFault::AfterFirstActivation)?;
            }
        }
        journal.phase = TransactionPhase::Committed;
        if let Err(error) = write_journal(&transaction_root, &journal) {
            if let Err(rollback_error) = restore_transaction(self, &transaction_root, &journal) {
                return Err(FlintError::new(
                    ErrorCode::CleanupFailed,
                    format!("commit journal failed: {}; rollback incomplete: {}", error.message, rollback_error.message),
                ));
            }
            let _ = fs::remove_dir_all(&transaction_root);
            return Err(error);
        }
        fail_if(fault, TransactionFault::AfterCommit)?;

        let mut committed = Vec::with_capacity(transaction.files.len());
        for (index, change) in transaction.files.iter().enumerate() {
            committed.push(CommittedFileIdentity {
                path: change.path.clone(),
                before: before[index].clone(),
                after: self.read_symbol_file(&change.path)?.identity,
            });
        }
        let _ = fs::remove_dir_all(&transaction_root);
        Ok(committed)
    }

    #[cfg(feature = "symbols")]
    pub(crate) fn recover_symbol_transactions(&self, state_root: &Path) -> Result<Vec<RecoveredTransaction>, FlintError> {
        let transactions = state_root.join("transactions");
        if !transactions.exists() {
            return Ok(Vec::new());
        }
        let mut recovered = Vec::new();
        let mut roots = fs::read_dir(&transactions)
            .map_err(io_error)?
            .map(|entry| entry.map(|entry| entry.path()).map_err(io_error))
            .collect::<Result<Vec<_>, _>>()?;
        roots.sort();
        for root in roots {
            let journal: SymbolTransactionJournal = serde_json::from_slice(
                &fs::read(root.join("journal.json")).map_err(io_error)?,
            )
            .map_err(|error| FlintError::new(ErrorCode::CleanupFailed, error.to_string()))?;
            if journal.phase != TransactionPhase::Committed {
                restore_transaction(self, &root, &journal)?;
            } else {
                let mut files = Vec::with_capacity(journal.transaction.files.len());
                for change in &journal.transaction.files {
                    files.push(CommittedFileIdentity {
                        path: change.path.clone(),
                        before: change.expected_identity.clone(),
                        after: self.read_symbol_file(&change.path)?.identity,
                    });
                }
                recovered.push(RecoveredTransaction {
                    transaction: journal.transaction.clone(),
                    files,
                });
            }
            fs::remove_dir_all(&root).map_err(io_error)?;
        }
        Ok(recovered)
    }

    fn copy_resolved(&self, source: &Path, destination: &Path, recursive: bool, changed: &mut Vec<PathBuf>) -> Result<(), FlintError> {
        let metadata = fs::symlink_metadata(source).map_err(io_error)?;
        if metadata.file_type().is_symlink() { return Err(denied(source)); }
        if metadata.is_dir() {
            if !recursive { return Err(FlintError::new(ErrorCode::IoDenied, "directory copy requires -r")); }
            fs::create_dir_all(destination).map_err(io_error)?;
            changed.push(destination.to_path_buf());
            let mut entries = fs::read_dir(source).map_err(io_error)?.map(|entry| entry.map(|entry| entry.path()).map_err(io_error)).collect::<Result<Vec<_>, _>>()?;
            entries.sort();
            for entry in entries { self.copy_resolved(&entry, &destination.join(entry.file_name().unwrap()), true, changed)?; }
        } else {
            if let Some(parent) = destination.parent() { fs::create_dir_all(parent).map_err(io_error)?; }
            fs::copy(source, destination).map_err(io_error)?;
            changed.push(destination.to_path_buf());
        }
        Ok(())
    }
}

fn rollback(targets: &[(PathBuf, &Vec<u8>)], originals: &[Option<Vec<u8>>]) {
    for ((target, _), original) in targets.iter().zip(originals).rev() {
        match original { Some(bytes) => { let _ = fs::write(target, bytes); }, None => { let _ = fs::remove_file(target); } }
    }
}

pub fn is_null(path: &Path) -> bool {
    path == Path::new("/dev/null") || path.to_string_lossy().eq_ignore_ascii_case("NUL")
}

/// Create-or-open the backing file for a component-install lock. Locking
/// itself happens beside the platform ownership code in
/// `process::component_lock`; only raw file creation lives here.
pub(crate) fn open_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(path)
}

#[cfg(feature = "symbols")]
pub(crate) fn read_host_bytes(path: &Path) -> Result<Option<Vec<u8>>, std::io::Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(feature = "symbols")]
pub(crate) fn write_host_atomic(path: &Path, bytes: &[u8]) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("tmp-{}", TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)));
    let result = (|| {
        let mut file = OpenOptions::new().create_new(true).write(true).open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(feature = "symbols")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionFault {
    AfterJournal,
    AfterStage,
    AfterBackup,
    AfterFirstActivation,
    AfterCommit,
}

#[cfg(feature = "symbols")]
pub(crate) struct RecoveredTransaction {
    pub transaction: SymbolMutationTransaction,
    pub files: Vec<CommittedFileIdentity>,
}

#[cfg(feature = "symbols")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TransactionPhase {
    Prepared,
    Staged,
    BackedUp,
    Activating,
    Committed,
}

#[cfg(feature = "symbols")]
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PermissionRecord {
    readonly: bool,
    #[cfg(unix)]
    mode: u32,
}

#[cfg(feature = "symbols")]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SymbolTransactionJournal {
    schema_version: u32,
    phase: TransactionPhase,
    transaction: SymbolMutationTransaction,
    activated: usize,
    permissions: Vec<Option<PermissionRecord>>,
}

#[cfg(feature = "symbols")]
fn validate_transaction_id(id: &str) -> Result<(), FlintError> {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')) {
        return Err(FlintError::new(ErrorCode::InvalidPath, "unsafe transaction id"));
    }
    Ok(())
}

#[cfg(feature = "symbols")]
fn durable_write(path: &Path, bytes: &[u8]) -> Result<(), FlintError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(io_error)?;
    }
    let temporary = path.with_extension(format!("tmp-{}", TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)));
    let result = (|| {
        let mut file = OpenOptions::new().create_new(true).write(true).open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(io_error)
}

#[cfg(feature = "symbols")]
fn write_journal(root: &Path, journal: &SymbolTransactionJournal) -> Result<(), FlintError> {
    let bytes = serde_json::to_vec(journal)
        .map_err(|error| FlintError::new(ErrorCode::InternalError, error.to_string()))?;
    durable_write(&root.join("journal.json"), &bytes)
}

#[cfg(feature = "symbols")]
fn fail_if(actual: Option<TransactionFault>, phase: TransactionFault) -> Result<(), FlintError> {
    if actual == Some(phase) {
        return Err(FlintError::new(
            ErrorCode::InternalError,
            format!("injected transaction stop after {phase:?}"),
        ));
    }
    Ok(())
}

#[cfg(feature = "symbols")]
fn permission_record(path: &Path) -> Result<PermissionRecord, FlintError> {
    let permissions = fs::metadata(path).map_err(io_error)?.permissions();
    Ok(PermissionRecord {
        readonly: permissions.readonly(),
        #[cfg(unix)]
        mode: {
            use std::os::unix::fs::PermissionsExt;
            permissions.mode()
        },
    })
}

#[cfg(feature = "symbols")]
fn apply_permission(path: &Path, record: &PermissionRecord) -> Result<(), FlintError> {
    let mut permissions = fs::metadata(path).map_err(io_error)?.permissions();
    permissions.set_readonly(record.readonly);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(record.mode);
    }
    fs::set_permissions(path, permissions).map_err(io_error)
}

#[cfg(feature = "symbols")]
fn restore_transaction(
    filesystem: &FileSystem,
    root: &Path,
    journal: &SymbolTransactionJournal,
) -> Result<(), FlintError> {
    for index in (0..journal.activated).rev() {
        let change = &journal.transaction.files[index];
        let target = filesystem.resolve_for_create(filesystem.root(), &change.path)?;
        let backup = root.join("backups").join(format!("{index}.bin"));
        if backup.exists() {
            filesystem.atomic_replace(&target, &fs::read(backup).map_err(io_error)?)?;
            if let Some(permission) = journal.permissions.get(index).and_then(Option::as_ref) {
                apply_permission(&target, permission)?;
            }
        } else if change.created && target.exists() {
            fs::remove_file(target).map_err(io_error)?;
        }
    }
    Ok(())
}


fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) }
}

fn lexically_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => { normalized.pop(); }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

fn denied(path: &Path) -> FlintError {
    FlintError::new(ErrorCode::PolicyDenied, format!("path escapes workspace: {}", path.display()))
        .construct("path")
        .with_steer(Steer::new("use_workspace_path"))
}

fn io_error(error: std::io::Error) -> FlintError {
    FlintError::new(ErrorCode::IoDenied, error.to_string())
}

fn glob_match(pattern: &str, value: &str) -> bool {
    fn matches(pattern: &[u8], value: &[u8]) -> bool {
        match pattern {
            [] => value.is_empty(),
            [b'*', rest @ ..] => matches(rest, value) || (!value.is_empty() && matches(pattern, &value[1..])),
            [b'?', rest @ ..] => !value.is_empty() && matches(rest, &value[1..]),
            [b'[', rest @ ..] => {
                let Some(end) = rest.iter().position(|byte| *byte == b']') else { return !value.is_empty() && value[0] == b'[' && matches(rest, &value[1..]); };
                !value.is_empty() && rest[..end].contains(&value[0]) && matches(&rest[end + 1..], &value[1..])
            }
            [first, rest @ ..] => !value.is_empty() && *first == value[0] && matches(rest, &value[1..]),
        }
    }
    matches(pattern.as_bytes(), value.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_matching_is_small_and_deterministic() {
        assert!(glob_match("*.rs", "main.rs"));
        assert!(glob_match("file?.[ch]", "file1.c"));
        assert!(!glob_match("*.rs", "main.c"));
    }
}
