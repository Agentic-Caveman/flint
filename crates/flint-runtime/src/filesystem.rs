use flint_core::{ErrorCode, FlintError, IoFailure, Steer};
use crate::archive::ArchiveEntry;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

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
}

impl FileSystem {
    pub fn new(root: &Path) -> Result<Self, FlintError> {
        let lexical_root = lexically_normalize(&if root.is_absolute() { root.to_path_buf() } else { std::env::current_dir().map_err(io_error)?.join(root) });
        let root = fs::canonicalize(root).map_err(io_error)?;
        Ok(Self { root, lexical_root, protected_state: None, granted: Arc::new(Mutex::new(Vec::new())) })
    }

    /// Command effects cannot administer runtime-owned state.
    pub(crate) fn for_execution(root: &Path, state: &Path) -> Result<Self, FlintError> {
        let mut broker = Self::new(root)?;
        broker.protected_state = Some(lexically_normalize(&canonicalize_for_create(state).map_err(io_error)?));
        Ok(broker)
    }

    pub fn root(&self) -> &Path { &self.root }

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
        if is_null(identity) { return; }
        let canonical = canonicalize_for_create(identity)
            .unwrap_or_else(|_| lexically_normalize(&absolute(&self.root, identity)));
        if let Ok(mut granted) = self.granted.lock() {
            if !granted.iter().any(|(existing, path)| *existing == kind && *path == canonical) {
                granted.push((kind, canonical));
            }
        }
    }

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

    pub fn resolve_existing(&self, cwd: &Path, path: &Path, kind: EffectKind) -> Result<PathBuf, FlintError> {
        if is_null(path) { return Ok(PathBuf::from("NUL")); }
        let candidate = absolute(cwd, path);
        let canonical = fs::canonicalize(&candidate).map_err(|error| io_error_for_path(&candidate, error))?;
        self.ensure_effect(kind, &canonical)?;
        Ok(canonical)
    }

    pub fn resolve_entry(&self, cwd: &Path, path: &Path, kind: EffectKind) -> Result<PathBuf, FlintError> {
        if is_null(path) { return Ok(PathBuf::from("NUL")); }
        if !matches!(path.components().next_back(), Some(Component::Normal(_))) {
            return self.resolve_existing(cwd, path, kind);
        }
        let candidate = absolute(cwd, path);
        if candidate == self.root {
            return Ok(self.root.clone());
        }
        let parent = candidate.parent().ok_or_else(|| denied(&candidate))?;
        let canonical_parent = fs::canonicalize(parent).map_err(|error| io_error_for_path(parent, error))?;
        let name = candidate.file_name().expect("checked above");
        let target = canonical_parent.join(name);
        self.ensure_effect(kind, &target)?;
        fs::symlink_metadata(&target).map_err(|error| io_error_for_path(&target, error))?;
        Ok(target)
    }

    pub fn resolve_for_create(&self, cwd: &Path, path: &Path, kind: EffectKind) -> Result<PathBuf, FlintError> {
        if is_null(path) { return Ok(PathBuf::from("NUL")); }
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

    pub fn read(&self, cwd: &Path, path: &Path) -> Result<Vec<u8>, FlintError> {
        if is_null(path) { return Ok(Vec::new()); }
        fs::read(self.resolve_existing(cwd, path, EffectKind::Read)?).map_err(io_error)
    }

    pub fn read_dir(&self, cwd: &Path, path: &Path) -> Result<Vec<PathBuf>, FlintError> {
        let directory = self.resolve_existing(cwd, path, EffectKind::Read)?;
        let mut entries = fs::read_dir(directory).map_err(io_error)?
            .map(|entry| entry.map(|entry| entry.path()).map_err(io_error))
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort_by(|a, b| a.to_string_lossy().as_bytes().cmp(b.to_string_lossy().as_bytes()));
        Ok(entries)
    }

    pub fn metadata(&self, cwd: &Path, path: &Path) -> Result<fs::Metadata, FlintError> {
        fs::metadata(self.resolve_existing(cwd, path, EffectKind::Read)?).map_err(io_error)
    }

    pub fn entry_metadata(&self, cwd: &Path, path: &Path) -> Result<fs::Metadata, FlintError> {
        fs::symlink_metadata(self.resolve_entry(cwd, path, EffectKind::Read)?).map_err(io_error)
    }

    /// C45: the symlink-read primitive the inventory previously lacked. The
    /// operand passes the same declared-entry gate as every other read.
    pub fn read_link(&self, cwd: &Path, path: &Path) -> Result<PathBuf, FlintError> {
        let target = self.resolve_entry(cwd, path, EffectKind::Read)?;
        fs::read_link(&target).map_err(io_error)
    }

    pub fn create_dir(&self, cwd: &Path, path: &Path, parents: bool) -> Result<PathBuf, FlintError> {
        let target = self.resolve_for_create(cwd, path, EffectKind::Write)?;
        if parents { fs::create_dir_all(&target) } else { fs::create_dir(&target) }.map_err(io_error)?;
        Ok(target)
    }

    pub fn touch(
        &self,
        cwd: &Path,
        path: &Path,
        stamp: Option<std::time::SystemTime>,
    ) -> Result<PathBuf, FlintError> {
        let target = self.resolve_for_create(cwd, path, EffectKind::Write)?;
        let file = OpenOptions::new().create(true).append(true).open(&target).map_err(io_error)?;
        if let Some(stamp) = stamp {
            file.set_times(fs::FileTimes::new().set_modified(stamp).set_accessed(stamp))
                .map_err(io_error)?;
        }
        Ok(target)
    }

    pub fn recursive_delete_targets(&self, cwd: &Path, path: &Path) -> Result<Vec<PathBuf>, FlintError> {
        let target = match self.resolve_entry(cwd, path, EffectKind::Delete) {
            Ok(target) => target,
            Err(error) if error.io_failure == Some(IoFailure::NotFound) => {
                return Ok(vec![absolute(cwd, path)]);
            }
            Err(error) => return Err(error),
        };
        let mut targets = vec![target.clone()];
        if target != self.root {
            let metadata = fs::symlink_metadata(&target).map_err(io_error)?;
            if metadata.is_dir() && !is_reparse_point(&metadata) {
                self.collect_recursive_delete_targets(cwd, &target, &mut targets)?;
            }
        }
        Ok(targets)
    }

    fn collect_recursive_delete_targets(
        &self,
        cwd: &Path,
        directory: &Path,
        targets: &mut Vec<PathBuf>,
    ) -> Result<(), FlintError> {
        for child in self.read_dir(cwd, directory)? {
            targets.push(child.clone());
            let metadata = fs::symlink_metadata(&child).map_err(io_error)?;
            if metadata.is_dir() && !is_reparse_point(&metadata) {
                self.collect_recursive_delete_targets(cwd, &child, targets)?;
            }
        }
        Ok(())
    }

    pub fn write(&self, cwd: &Path, path: &Path, bytes: &[u8], append: bool) -> Result<PathBuf, FlintError> {
        if is_null(path) { return Ok(PathBuf::from("NUL")); }
        let target = self.resolve_for_create(cwd, path, EffectKind::Write)?;
        if append {
            OpenOptions::new().create(true).append(true).open(&target).and_then(|mut file| file.write_all(bytes)).map_err(io_error)?;
        } else {
            self.atomic_replace(&target, bytes)?;
        }
        Ok(target)
    }

    pub fn remove(&self, cwd: &Path, path: &Path, recursive: bool, force: bool) -> Result<PathBuf, FlintError> {
        let target = match self.resolve_entry(cwd, path, EffectKind::Delete) {
            Ok(target) => target,
            Err(error)
                if force && error.io_failure == Some(IoFailure::NotFound) =>
            {
                return Ok(absolute(cwd, path));
            }
            Err(error) => return Err(error),
        };
        if target == self.root { return Err(denied(&target)); }
        let metadata = fs::symlink_metadata(&target).map_err(io_error)?;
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

    pub fn copy(&self, cwd: &Path, source: &Path, destination: &Path, recursive: bool) -> Result<Vec<PathBuf>, FlintError> {
        let source = self.resolve_entry(cwd, source, EffectKind::Read)?;
        let destination = self.resolve_for_create(cwd, destination, EffectKind::Write)?;
        let mut changed = Vec::new();
        self.copy_resolved(&source, &destination, recursive, &mut changed)?;
        Ok(changed)
    }

    pub fn rename(&self, cwd: &Path, source: &Path, destination: &Path) -> Result<Vec<PathBuf>, FlintError> {
        let source = self.resolve_entry(cwd, source, EffectKind::Read)?;
        let destination = self.resolve_for_create(cwd, destination, EffectKind::Write)?;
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
        let destination = self.resolve_for_create(cwd, destination, EffectKind::Write)?;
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

    pub(crate) fn commit_entries(&self, cwd: &Path, destination: &Path, entries: &[ArchiveEntry]) -> Result<Vec<PathBuf>, FlintError> {
        let base = self.lexical(cwd, destination);
        // Scope publication to the exact authorized destination, not later commands.
        let authorized = self.resolve_for_create(cwd, &base, EffectKind::Write)?;
        if let Ok(metadata) = fs::symlink_metadata(&base) {
            if is_reparse_point(&metadata) { return Err(denied(&base)); }
        }
        if !authorized.starts_with(&self.root) {
            let mut anchor = authorized.parent().ok_or_else(|| denied(&authorized))?;
            while !anchor.exists() { anchor = anchor.parent().ok_or_else(|| denied(&authorized))?; }
            let scoped = Self::new(anchor)?;
            return scoped.commit_entries(anchor, &authorized, entries);
        }
        self.ensure_within(&base)?;
        self.preflight_archive_entries(&base, entries)?;
        let mut changed = Vec::new();
        for entry in entries {
            let target = base.join(entry.path());
            let result = match entry {
                ArchiveEntry::Directory(_) => self.create_confined_directories(&base, &target, &mut changed),
                ArchiveEntry::File(_, bytes) => self
                    .create_confined_directories(&base, target.parent().expect("archive file has a parent"), &mut changed)
                    .and_then(|_| self.atomic_replace_confined(&base, &target, bytes))
                    .map(|_| changed.push(target)),
            };
            if let Err(error) = result {
                if changed.is_empty() { return Err(error); }
                return Err(FlintError::new(
                    ErrorCode::ExecutionFailed,
                    format!("archive extraction partially published {} path(s) before failure: {error}", changed.len()),
                ).construct("archive_partial_publication").cleanup(false).partial_mutations(changed));
            }
        }
        Ok(changed)
    }

    fn preflight_archive_entries(&self, base: &Path, entries: &[ArchiveEntry]) -> Result<(), FlintError> {
        self.validate_archive_chain(base, true)?;
        for entry in entries {
            let target = base.join(entry.path());
            self.ensure_within(&target)?;
            self.validate_archive_chain(target.parent().unwrap_or(base), true)?;
            match fs::symlink_metadata(&target) {
                Ok(metadata) if is_reparse_point(&metadata) => return Err(denied(&target)),
                Ok(metadata) if entry.is_directory() && !metadata.is_dir() => return Err(archive_conflict(&target)),
                Ok(metadata) if !entry.is_directory() && !metadata.is_file() => return Err(archive_conflict(&target)),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_error_for_path(&target, error)),
            }
        }
        Ok(())
    }

    fn validate_archive_chain(&self, target: &Path, require_directories: bool) -> Result<(), FlintError> {
        self.ensure_within(target)?;
        let relative = target.strip_prefix(&self.root).map_err(|_| denied(target))?;
        let mut current = self.root.clone();
        for component in relative.components() {
            current.push(component.as_os_str());
            match fs::symlink_metadata(&current) {
                Ok(metadata) if is_reparse_point(&metadata) => return Err(denied(&current)),
                Ok(metadata) if require_directories && !metadata.is_dir() => return Err(archive_conflict(&current)),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => return Err(io_error_for_path(&current, error)),
            }
        }
        Ok(())
    }

    fn create_confined_directories(&self, base: &Path, target: &Path, changed: &mut Vec<PathBuf>) -> Result<(), FlintError> {
        self.ensure_within(target)?;
        let relative = target.strip_prefix(&self.root).map_err(|_| denied(target))?;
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
                    if is_reparse_point(&metadata) || !metadata.is_dir() { return Err(denied(&current)); }
                    if current.starts_with(base) { changed.push(current.clone()); }
                }
                Err(error) => return Err(io_error_for_path(&current, error)),
            }
        }
        Ok(())
    }

    fn atomic_replace_confined(&self, base: &Path, target: &Path, bytes: &[u8]) -> Result<(), FlintError> {
        let parent = target.parent().ok_or_else(|| denied(target))?;
        self.validate_archive_chain(parent, true)?;
        if !parent.starts_with(base) && parent != base { return Err(denied(parent)); }
        if let Ok(metadata) = fs::symlink_metadata(target) {
            if is_reparse_point(&metadata) || !metadata.is_file() { return Err(denied(target)); }
        }
        self.atomic_replace(target, bytes)
    }

    pub fn glob(&self, cwd: &Path, pattern: &str) -> Result<Vec<String>, FlintError> {
        let mask = vec![true; pattern.chars().count()];
        self.glob_with_mask(cwd, pattern, &mask)
    }

    pub fn glob_with_mask(&self, cwd: &Path, pattern: &str, mask: &[bool]) -> Result<Vec<String>, FlintError> {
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
        if !has_active_glob(pattern, mask) { return Ok(vec![pattern.to_string()]); }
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
            .any(|component| component.text.chars().any(|ch| matches!(ch, '*' | '?' | '[')));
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
                        let Some(entry_name) = entry.file_name().and_then(|value| value.to_str()) else {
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
        if matches.is_empty() { matches.push(pattern.to_string()); }
        Ok(matches)
    }

    fn glob_read_dir(&self, cwd: &Path, path: &Path) -> Result<Vec<PathBuf>, FlintError> {
        match self.read_dir(cwd, path) {
            Ok(entries) => Ok(entries),
            Err(error)
                if matches!(error.io_failure, Some(IoFailure::NotFound | IoFailure::NotADirectory)) =>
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
                if matches!(error.io_failure, Some(IoFailure::NotFound | IoFailure::NotADirectory)) =>
            {
                self.ensure_missing_path_is_confined(cwd, Path::new(path), EffectKind::Read)?;
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn ensure_within(&self, candidate: &Path) -> Result<(), FlintError> {
        if candidate.starts_with(&self.root) { Ok(()) } else { Err(denied(candidate)) }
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
                if crate::policy::identity_starts_with(candidate, state) || crate::policy::identity_starts_with(state, candidate) {
                    return Err(FlintError::new(ErrorCode::PolicyDenied,
                        "command-channel mutation of runtime control-plane state is forbidden")
                        .construct("control_plane").with_steer(Steer::new("ask_operator")));
                }
            }
        }
        if candidate.starts_with(&self.root) { return Ok(()); }
        if let Ok(granted) = self.granted.lock() {
            let covered = granted
                .iter()
                .any(|(granted_kind, identity)| *granted_kind == kind && *identity == candidate);
            if covered { return Ok(()); }
        }
        Err(undeclared_effect(kind, candidate))
    }

    fn ensure_missing_path_is_confined(&self, cwd: &Path, path: &Path, kind: EffectKind) -> Result<(), FlintError> {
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
                        Ok(metadata) if is_reparse_point(&metadata) => return Err(denied(ancestor)),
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

    fn atomic_replace(&self, target: &Path, bytes: &[u8]) -> Result<(), FlintError> {
        let parent = target.parent().ok_or_else(|| denied(target))?;
        fs::create_dir_all(parent).map_err(io_error)?;
        let temporary = parent.join(format!(".flint-{}-{}.tmp", std::process::id(), TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)));
        let result = fs::write(&temporary, bytes).and_then(|_| fs::rename(&temporary, target));
        if result.is_err() { let _ = fs::remove_file(&temporary); }
        result.map_err(io_error)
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

pub fn is_null(path: &Path) -> bool {
    path == Path::new("/dev/null") || path.to_string_lossy().eq_ignore_ascii_case("NUL")
}

pub(crate) fn absolute(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) }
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

fn undeclared_effect(kind: EffectKind, path: &Path) -> FlintError {
    let kind = match kind {
        EffectKind::Read => "Read",
        EffectKind::Write => "Write",
        EffectKind::Delete => "Delete",
    };
    FlintError::new(
        ErrorCode::IoDenied,
        format!("FlintIo rejected an undeclared {kind} effect on {}", path.display()),
    )
    .construct("path")
    .with_steer(Steer::new("use_workspace_path"))
}

fn archive_conflict(path: &Path) -> FlintError {
    FlintError::new(ErrorCode::ExecutionFailed, format!("archive entry conflicts with existing filesystem object: {}", path.display()))
        .construct("archive_entry")
}

fn io_error(error: std::io::Error) -> FlintError {
    let failure = IoFailure::from(error.kind());
    FlintError::new(ErrorCode::ExecutionFailed, error.to_string()).with_io_failure(failure)
}

fn io_error_for_path(path: &Path, error: std::io::Error) -> FlintError {
    let failure = if error.kind() == std::io::ErrorKind::NotFound
        && path
            .parent()
            .is_some_and(has_non_directory_ancestor)
    {
        IoFailure::NotADirectory
    } else {
        IoFailure::from(error.kind())
    };
    FlintError::new(ErrorCode::ExecutionFailed, error.to_string()).with_io_failure(failure)
}

fn has_non_directory_ancestor(path: &Path) -> bool {
    let mut current = Some(path);
    while let Some(candidate) = current {
        match fs::metadata(candidate) {
            Ok(metadata) => return !metadata.is_dir(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                current = candidate.parent();
            }
            Err(_) => return false,
        }
    }
    false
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
            || (cfg!(windows)
                && ch == '\\'
                && separator_mask.get(index).copied().unwrap_or(false));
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

enum GlobToken {
    AnyRun,
    AnyOne,
    Set(GlobSet),
    Literal(char),
}

enum GlobSetMember {
    Character(char),
    Range(char, char),
}

struct GlobSet {
    negated: bool,
    members: Vec<GlobSetMember>,
}

impl GlobSet {
    fn matches(&self, ch: char) -> bool {
        let matched = self.members.iter().any(|member| match member {
            GlobSetMember::Character(character) => *character == ch,
            GlobSetMember::Range(start, end) => (*start..=*end).contains(&ch),
        });
        matched != self.negated
    }
}

fn has_active_glob(pattern: &str, mask: &[bool]) -> bool {
    pattern
        .chars()
        .enumerate()
        .any(|(index, ch)| mask.get(index).copied().unwrap_or(false) && matches!(ch, '*' | '?' | '['))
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
    let pattern = pattern.chars().collect::<Vec<_>>();
    let tokens = glob_tokens_masked(&pattern, mask);
    let value = value.chars().collect::<Vec<_>>();
    let mut table = vec![vec![false; value.len() + 1]; tokens.len() + 1];
    table[0][0] = true;
    for row in 1..=tokens.len() {
        if matches!(tokens[row - 1], GlobToken::AnyRun) {
            table[row][0] = table[row - 1][0];
        }
        for column in 1..=value.len() {
            table[row][column] = match &tokens[row - 1] {
                GlobToken::AnyRun => table[row - 1][column] || table[row][column - 1],
                GlobToken::AnyOne => table[row - 1][column - 1],
                GlobToken::Set(set) => set.matches(value[column - 1]) && table[row - 1][column - 1],
                GlobToken::Literal(ch) => {
                    *ch == value[column - 1] && table[row - 1][column - 1]
                }
            };
        }
    }
    table[tokens.len()][value.len()]
}

fn glob_tokens_masked(pattern: &[char], mask: &[bool]) -> Vec<GlobToken> {
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < pattern.len() {
        let active = mask.get(index).copied().unwrap_or(false);
        match pattern[index] {
            '*' if active => {
                tokens.push(GlobToken::AnyRun);
                index += 1;
            }
            '?' if active => {
                tokens.push(GlobToken::AnyOne);
                index += 1;
            }
            '[' if active => {
                let mut scan = index + 1;
                if matches!(pattern.get(scan), Some('!') | Some('^'))
                    && mask.get(scan).copied().unwrap_or(false)
                {
                    scan += 1;
                }
                if pattern.get(scan) == Some(&']') && mask.get(scan).copied().unwrap_or(false) {
                    scan += 1;
                }
                let close = pattern[scan..]
                    .iter()
                    .enumerate()
                    .find(|(offset, ch)| {
                        **ch == ']'
                            && mask
                                .get(scan + *offset)
                                .copied()
                                .unwrap_or(false)
                    })
                    .map(|(offset, _)| scan + offset);
                if let Some(close) = close {
                    tokens.push(GlobToken::Set(glob_set(pattern, mask, index + 1, close)));
                    index = close + 1;
                } else {
                    tokens.push(GlobToken::Literal('['));
                    index += 1;
                }
            }
            literal => {
                tokens.push(GlobToken::Literal(literal));
                index += 1;
            }
        }
    }
    tokens
}

fn glob_set(pattern: &[char], mask: &[bool], start: usize, end: usize) -> GlobSet {
    let mut index = start;
    let negated = matches!(pattern.get(index), Some('!') | Some('^'))
        && mask.get(index).copied().unwrap_or(false);
    if negated {
        index += 1;
    }
    let mut members = Vec::new();
    if index < end && pattern[index] == ']' && mask.get(index).copied().unwrap_or(false) {
        members.push(GlobSetMember::Character(']'));
        index += 1;
    }
    while index < end {
        if index + 2 < end
            && pattern[index + 1] == '-'
            && mask.get(index + 1).copied().unwrap_or(false)
            && pattern[index] <= pattern[index + 2]
        {
            members.push(GlobSetMember::Range(pattern[index], pattern[index + 2]));
            index += 3;
        } else {
            members.push(GlobSetMember::Character(pattern[index]));
            index += 1;
        }
    }
    GlobSet { negated, members }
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
