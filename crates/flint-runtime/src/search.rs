use crate::api::check_cancellation;
use crate::filesystem::FileSystem;
use flint_core::{ErrorCode, FlintError};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU8;
#[cfg(test)]
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryType {
    File,
    Directory,
}

struct FindOptions<'a> {
    name: Option<&'a str>,
    entry_type: Option<EntryType>,
    max_depth: Option<usize>,
}

pub fn find(
    filesystem: &FileSystem,
    cwd: &Path,
    root: &Path,
    name: Option<&str>,
    entry_type: Option<EntryType>,
    max_depth: Option<usize>,
) -> Result<Vec<PathBuf>, FlintError> {
    let root = filesystem.resolve_entry(cwd, root, crate::filesystem::EffectKind::Read)?;
    let mut results = Vec::new();
    let options = FindOptions {
        name,
        entry_type,
        max_depth,
    };
    visit(filesystem, cwd, &root, 0, &options, &mut results)?;
    results.sort_by(|a, b| {
        a.to_string_lossy()
            .as_bytes()
            .cmp(b.to_string_lossy().as_bytes())
    });
    Ok(results)
}

fn visit(
    filesystem: &FileSystem,
    cwd: &Path,
    path: &Path,
    depth: usize,
    options: &FindOptions<'_>,
    results: &mut Vec<PathBuf>,
) -> Result<(), FlintError> {
    let metadata = filesystem.entry_metadata(cwd, path)?;
    let is_reparse = crate::filesystem::is_reparse_point(&metadata);
    let type_matches = match options.entry_type {
        Some(EntryType::File) => metadata.is_file(),
        Some(EntryType::Directory) => metadata.is_dir(),
        None => true,
    };
    let name_matches = options
        .name
        .map(|pattern| {
            path.file_name()
                .and_then(|value| value.to_str())
                .map(|value| wildcard(pattern, value))
                .unwrap_or(false)
        })
        .unwrap_or(true);
    if type_matches && name_matches {
        results.push(path.to_path_buf());
    }
    if metadata.is_dir()
        && !is_reparse
        && options.max_depth.map(|limit| depth < limit).unwrap_or(true)
    {
        for child in filesystem.read_dir(cwd, path)? {
            visit(filesystem, cwd, &child, depth + 1, options, results)?;
        }
    }
    Ok(())
}

pub(crate) fn wildcard(pattern: &str, value: &str) -> bool {
    let mask = vec![true; pattern.chars().count()];
    flint_core::pattern::matches(pattern, &mask, value)
}

pub(crate) fn grep_files(
    filesystem: &FileSystem,
    cwd: &Path,
    root: &Path,
    exclude_dirs: &[String],
    follow_links: bool,
    cancel_reason: Option<&AtomicU8>,
) -> Result<Vec<(PathBuf, PathBuf)>, FlintError> {
    use crate::filesystem::{is_reparse_point, EffectKind};

    let mut files = Vec::new();
    let mut active = Vec::new();
    let mut pending = vec![(root.to_path_buf(), PathBuf::new(), false)];
    while let Some((path, relative, leaving)) = pending.pop() {
        check_cancellation(cancel_reason)?;
        if leaving {
            active.pop();
            continue;
        }
        let entry = filesystem.entry_metadata(cwd, &path)?;
        let reparse = is_reparse_point(&entry);
        if reparse && !follow_links {
            continue;
        }
        let (identity, metadata) = if reparse {
            let identity = match filesystem.resolve_existing(cwd, &path, EffectKind::Read) {
                Ok(identity) if identity.starts_with(filesystem.root()) => identity,
                Ok(_)
                | Err(FlintError {
                    code: ErrorCode::IoDenied,
                    ..
                }) => continue,
                Err(error) if error.io_failure == Some(flint_core::IoFailure::NotFound) => continue,
                Err(error) => return Err(error),
            };
            let metadata = filesystem.metadata(cwd, &identity)?;
            (identity, metadata)
        } else {
            (path, entry)
        };
        if metadata.is_file() {
            files.push((identity, relative));
            continue;
        }
        let name = relative
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if !metadata.is_dir()
            || active.contains(&identity)
            || (!relative.as_os_str().is_empty()
                && exclude_dirs.iter().any(|pattern| wildcard(pattern, name)))
        {
            continue;
        }
        let children = filesystem.read_dir(cwd, &identity)?;
        active.push(identity.clone());
        pending.push((identity, PathBuf::new(), true));
        for child in children.into_iter().rev() {
            let name = child.file_name().expect("directory entries have a name");
            let display = relative.join(name);
            pending.push((child, display, false));
        }
    }
    Ok(files)
}

const MAX_GREP_LINE: usize = 16 * 1024 * 1024;
pub(crate) const MAX_GREP_SOURCE: usize = 128 * 1024 * 1024;

pub(crate) fn grep_record_body(mut record: &[u8], binary: bool) -> &[u8] {
    while matches!(record.last(), Some(b'\r' | b'\n')) || (binary && record.last() == Some(&0)) {
        record = &record[..record.len() - 1];
    }
    record
}

/// A grep invocation retains its read window size across operands. Binary
/// detection applies to each window before selecting its complete records.
pub(crate) struct GrepReadWindow<'a> {
    page: usize,
    capacity: usize,
    alignment: usize,
    cancel_reason: Option<&'a AtomicU8>,
}

pub(crate) struct GrepSelection<'a> {
    pub lines: Vec<&'a [u8]>,
    pub selected: Vec<usize>,
    pub count: usize,
    pub binary_match: bool,
}

impl<'a> GrepReadWindow<'a> {
    pub fn new(cancel_reason: Option<&'a AtomicU8>) -> Self {
        let page = if cfg!(windows) { 65536 } else { 4096 };
        Self {
            page,
            capacity: 32768usize.div_ceil(page) * page,
            alignment: page,
            cancel_reason,
        }
    }

    fn check_cancellation(&self) -> Result<(), FlintError> {
        check_cancellation(self.cancel_reason)
    }

    fn read_size(&mut self, saved: usize, remaining: Option<usize>, stdin: bool) -> usize {
        let needed = saved.saturating_add(self.page);
        if self.capacity < needed && self.capacity < MAX_GREP_LINE {
            let mut capacity = self.capacity;
            while capacity < needed && capacity < MAX_GREP_LINE {
                capacity = (capacity * 2).min(MAX_GREP_LINE);
            }
            if let Some(remaining) = remaining {
                let useful = saved.saturating_add(remaining);
                if useful >= needed && useful < capacity {
                    capacity = useful;
                }
            }
            self.capacity = capacity;
            // Alignment slack measured for the first 128 KiB MSYS growth.
            self.alignment = if cfg!(windows) && capacity == 2 * self.page {
                if stdin {
                    44928
                } else {
                    44912
                }
            } else {
                self.page
            };
        }
        let slack = self.page - self.alignment;
        let available = (self.capacity + slack) / self.page;
        let saved_pages = saved.saturating_add(slack) / self.page;
        available.saturating_sub(saved_pages).max(1) * self.page
    }

    pub(crate) fn select<'b>(
        &mut self,
        bytes: &'b [u8],
        stdin: bool,
        known_size: bool,
        plan: &crate::builtins::GrepPlan,
        matches: impl Fn(&[u8]) -> bool,
    ) -> Result<GrepSelection<'b>, FlintError> {
        if plan.text_mode && bytes.len() > MAX_GREP_SOURCE {
            return Err(FlintError::new(
                ErrorCode::ExecutionFailed,
                "grep input exceeds 128 MiB",
            ));
        }
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.check_cancellation()?;
            if line.len() > MAX_GREP_LINE {
                return Err(FlintError::new(ErrorCode::ExecutionFailed, "search input has a line exceeding 16 MiB; extract the archive or search smaller source files"));
            }
        }
        let mut result = GrepSelection {
            lines: Vec::new(),
            selected: Vec::new(),
            count: 0,
            binary_match: false,
        };
        let mut binary = false;
        let mut end = 0;
        let mut consumed = 0;
        let mut emitted_through = 0;
        let mut after_remaining = 0;
        let context = plan.context_requested && !plan.count && !plan.files_with_matches;
        while consumed < bytes.len() {
            self.check_cancellation()?;
            if plan.text_mode {
                end = bytes.len();
            } else {
                let leading = if context && !binary {
                    let start = emitted_through.max(result.lines.len().saturating_sub(plan.before));
                    result.lines[start..].iter().map(|line| line.len()).sum()
                } else {
                    0
                };
                let available = known_size.then_some(bytes.len() - end);
                let read = self.read_size(end - consumed + leading, available, stdin);
                end = end.saturating_add(read).min(bytes.len());
            }
            if !plan.text_mode && bytes[consumed..end].contains(&0) {
                binary = true;
            }
            let separator = |byte: &u8| *byte == b'\n' || (binary && *byte == 0);
            let scan_end = if end == bytes.len() {
                end
            } else {
                bytes[consumed..end]
                    .iter()
                    .rposition(separator)
                    .map_or(consumed, |at| consumed + at + 1)
            };
            let context_checkpoint = result.lines.len();
            for record in bytes[consumed..scan_end].split_inclusive(separator) {
                self.check_cancellation()?;
                let logical = grep_record_body(record, binary);
                let selected = matches(logical);
                if binary {
                    if selected {
                        result.count += 1;
                        result.binary_match = true;
                        result.lines.truncate(context_checkpoint);
                        after_remaining = 0;
                        if !plan.count {
                            return Ok(result);
                        }
                    } else if after_remaining > 0 {
                        result.lines.push(logical);
                        after_remaining -= 1;
                    }
                    continue;
                }
                if selected {
                    result.count += 1;
                    if plan.files_with_matches {
                        return Ok(result);
                    }
                    if plan.count {
                        continue;
                    }
                    result.selected.push(result.lines.len());
                    emitted_through = result.lines.len() + 1;
                    after_remaining = if context { plan.after } else { 0 };
                } else if after_remaining > 0 {
                    emitted_through = result.lines.len() + 1;
                    after_remaining -= 1;
                }
                if !plan.count && !plan.files_with_matches {
                    result.lines.push(record);
                }
            }
            consumed = scan_end;
        }
        Ok(result)
    }
}

pub fn parse_type(value: &str) -> Result<EntryType, FlintError> {
    match value {
        "f" => Ok(EntryType::File),
        "d" => Ok(EntryType::Directory),
        _ => Err(FlintError::new(
            ErrorCode::UnsupportedOption,
            format!("unsupported find type: {value}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grep_plan() -> crate::builtins::GrepPlan {
        crate::builtins::interpret_builtin_effects("grep", &["hit".into()])
            .unwrap()
            .grep_plan
            .unwrap()
    }

    #[test]
    fn grep_checks_cancellation_between_records() {
        let flag = AtomicU8::new(0);
        let mut reader = GrepReadWindow::new(Some(&flag));
        let error = reader
            .select(b"hit\nother\nhit\n", false, true, &grep_plan(), |_| {
                flag.store(1, Ordering::Release);
                true
            })
            .err()
            .expect("selection must stop at the next record");
        assert_eq!(error.code, ErrorCode::Cancelled);
    }

    #[test]
    fn grep_nul_separators_cannot_bypass_the_physical_line_limit() {
        let mut bytes = vec![b'x'; MAX_GREP_LINE + 1];
        bytes[..4].copy_from_slice(b"hit\0");
        let mut reader = GrepReadWindow::new(None);
        let error = reader
            .select(&bytes, false, true, &grep_plan(), |line| line == b"hit")
            .err()
            .expect("the physical line exceeds the limit");
        assert_eq!(error.code, ErrorCode::ExecutionFailed);
        assert!(error.message.contains("16 MiB"));
    }
}
