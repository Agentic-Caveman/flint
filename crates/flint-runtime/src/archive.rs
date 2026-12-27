use flate2::write::GzEncoder;
use flate2::Compression;
use flint_core::{ErrorCode, FlintError};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::api::check_cancellation;
use std::sync::atomic::AtomicU8;

// Only archive preparation is interruptible. Filesystem publication uses its
// existing transaction, and any error from that transaction remains primary.
const TRANSFER_CHUNK: usize = 64 * 1024;

struct Interruptible<'a, R>(R, Option<&'a AtomicU8>);

impl<R: Read> Read for Interruptible<'_, R> {
    fn read(&mut self, dest: &mut [u8]) -> std::io::Result<usize> {
        check_cancellation(self.1).map_err(std::io::Error::other)?;
        let size = dest.len().min(TRANSFER_CHUNK);
        self.0.read(&mut dest[..size])
    }
}

fn archive_io_error(e: std::io::Error) -> FlintError {
    // tar can add its own contextual io::Error around our reader error.
    // Follow *that error*, never the flag after an unrelated failure.
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(err) = cause {
        if let Some(stop) = err.downcast_ref::<FlintError>() {
            return stop.clone();
        }
        cause = if let Some(io) = err.downcast_ref::<std::io::Error>() {
            io.get_ref()
                .map(|e| e as &(dyn std::error::Error + 'static))
        } else {
            err.source()
        };
    }
    archive_error(e)
}

fn write_interruptible(
    writer: &mut impl Write,
    bytes: &[u8],
    cancel: Option<&AtomicU8>,
) -> Result<(), FlintError> {
    for part in bytes.chunks(TRANSFER_CHUNK) {
        check_cancellation(cancel)?;
        writer.write_all(part).map_err(archive_error)?;
    }
    Ok(())
}

pub(crate) fn create_zip(
    entries: Vec<ArchiveEntry>,
    cancel: Option<&AtomicU8>,
) -> Result<Vec<u8>, FlintError> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for entry in entries {
        check_cancellation(cancel)?;
        match entry {
            ArchiveEntry::Directory(name) => {
                let options = zip::write::SimpleFileOptions::default()
                    .last_modified_time(zip::DateTime::default())
                    .unix_permissions(0o755);
                writer
                    .add_directory(path_text(&name)?, options)
                    .map_err(archive_error)?;
            }
            ArchiveEntry::File(name, bytes) => {
                let options = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated)
                    .last_modified_time(zip::DateTime::default())
                    .unix_permissions(0o644);
                writer
                    .start_file(path_text(&name)?, options)
                    .map_err(archive_error)?;
                write_interruptible(&mut writer, &bytes, cancel)?;
            }
        }
    }
    Ok(writer.finish().map_err(archive_error)?.into_inner())
}

pub(crate) fn create_tar(
    entries: Vec<ArchiveEntry>,
    gzip: bool,
    cancel: Option<&AtomicU8>,
) -> Result<Vec<u8>, FlintError> {
    let mut builder = tar::Builder::new(Vec::new());
    builder.mode(tar::HeaderMode::Deterministic);
    for entry in entries {
        check_cancellation(cancel)?;
        match entry {
            ArchiveEntry::Directory(name) => {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Directory);
                header.set_size(0);
                header.set_mode(0o755);
                header.set_mtime(0);
                header.set_cksum();
                let mut name = path_text(&name)?;
                if !name.ends_with('/') {
                    name.push('/');
                }
                builder
                    .append_data(&mut header, name, std::io::empty())
                    .map_err(archive_error)?;
            }
            ArchiveEntry::File(name, bytes) => {
                let mut header = tar::Header::new_gnu();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o644);
                header.set_mtime(0);
                header.set_cksum();
                builder
                    .append_data(
                        &mut header,
                        path_text(&name)?,
                        Interruptible(bytes.as_slice(), cancel),
                    )
                    .map_err(archive_io_error)?;
            }
        }
    }
    builder.finish().map_err(archive_error)?;
    let mut tar = builder.into_inner().map_err(archive_error)?;
    const RECORD_SIZE: usize = 512 * 20;
    if tar.len() % RECORD_SIZE != 0 {
        tar.resize(tar.len().div_ceil(RECORD_SIZE) * RECORD_SIZE, 0);
    }
    if !gzip {
        return Ok(tar);
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    write_interruptible(&mut encoder, &tar, cancel)?;
    encoder.finish().map_err(archive_error)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ArchiveEntry {
    Directory(PathBuf),
    File(PathBuf, Vec<u8>),
}

impl ArchiveEntry {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Directory(path) | Self::File(path, _) => path,
        }
    }

    pub(crate) fn is_directory(&self) -> bool {
        matches!(self, Self::Directory(_))
    }
}

#[derive(Debug)]
enum PlannedEntry {
    Directory,
    File(Vec<u8>),
}

pub(crate) fn extract_zip(
    bytes: &[u8],
    entry_limit: u64,
    byte_limit: u64,
    cancel: Option<&AtomicU8>,
) -> Result<Vec<ArchiveEntry>, FlintError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(archive_error)?;
    if archive.len() as u64 > entry_limit {
        return Err(limit_error("archive entry limit exceeded"));
    }
    let mut entries = BTreeMap::new();
    let mut total = 0u64;
    for index in 0..archive.len() {
        check_cancellation(cancel)?;
        let mut entry = archive.by_index(index).map_err(archive_error)?;
        let path = safe_path(entry.name())?;
        let kind = entry.unix_mode().map(|mode| mode & 0o170000).unwrap_or(0);
        if entry.is_dir() || kind == 0o040000 {
            insert_entry(&mut entries, path, PlannedEntry::Directory)?;
            continue;
        }
        if !matches!(kind, 0 | 0o100000) {
            return Err(unsafe_entry(entry.name()));
        }
        total = total
            .checked_add(entry.size())
            .ok_or_else(|| limit_error("archive size overflow"))?;
        if total > byte_limit {
            return Err(limit_error("archive expansion limit exceeded"));
        }
        let mut content = Vec::new();
        Interruptible(&mut entry, cancel)
            .read_to_end(&mut content)
            .map_err(archive_io_error)?;
        insert_entry(&mut entries, path, PlannedEntry::File(content))?;
    }
    finish_plan(entries, cancel)
}

pub(crate) fn extract_tar(
    bytes: &[u8],
    gzip: bool,
    entry_limit: u64,
    byte_limit: u64,
    cancel: Option<&AtomicU8>,
) -> Result<Vec<ArchiveEntry>, FlintError> {
    let reader: Box<dyn Read> = if gzip {
        Box::new(flate2::read::GzDecoder::new(bytes))
    } else {
        Box::new(Cursor::new(bytes))
    };
    let mut archive = tar::Archive::new(Interruptible(reader, cancel));
    let mut entries = BTreeMap::new();
    let mut count = 0u64;
    let mut total = 0u64;
    for entry in archive.entries().map_err(archive_io_error)? {
        check_cancellation(cancel)?;
        let mut entry = entry.map_err(archive_io_error)?;
        count = count
            .checked_add(1)
            .ok_or_else(|| limit_error("archive entry count overflow"))?;
        if count > entry_limit {
            return Err(limit_error("archive entry limit exceeded"));
        }
        let kind = entry.header().entry_type();
        let path = safe_path(&entry.path().map_err(archive_error)?.to_string_lossy())?;
        if kind.is_dir() {
            insert_entry(&mut entries, path, PlannedEntry::Directory)?;
            continue;
        }
        if !kind.is_file() {
            return Err(unsafe_entry("link or special TAR entry"));
        }
        total = total
            .checked_add(entry.size())
            .ok_or_else(|| limit_error("archive size overflow"))?;
        if total > byte_limit {
            return Err(limit_error("archive expansion limit exceeded"));
        }
        let mut content = Vec::new();
        Interruptible(&mut entry, cancel)
            .read_to_end(&mut content)
            .map_err(archive_io_error)?;
        insert_entry(&mut entries, path, PlannedEntry::File(content))?;
    }
    finish_plan(entries, cancel)
}

pub(crate) fn list_zip(
    bytes: &[u8],
    entry_limit: u64,
    cancel: Option<&AtomicU8>,
) -> Result<Vec<String>, FlintError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(archive_error)?;
    if archive.len() as u64 > entry_limit {
        return Err(limit_error("archive entry limit exceeded"));
    }
    (0..archive.len())
        .map(|index| {
            check_cancellation(cancel)?;
            archive
                .by_index(index)
                .map(|entry| entry.name().to_string())
                .map_err(archive_error)
        })
        .collect()
}

pub(crate) fn list_tar(
    bytes: &[u8],
    gzip: bool,
    entry_limit: u64,
    cancel: Option<&AtomicU8>,
) -> Result<Vec<String>, FlintError> {
    let reader: Box<dyn Read> = if gzip {
        Box::new(flate2::read::GzDecoder::new(bytes))
    } else {
        Box::new(Cursor::new(bytes))
    };
    let mut archive = tar::Archive::new(Interruptible(reader, cancel));
    let mut names = Vec::new();
    for entry in archive.entries().map_err(archive_io_error)? {
        check_cancellation(cancel)?;
        if names.len() as u64 >= entry_limit {
            return Err(limit_error("archive entry limit exceeded"));
        }
        names.push(
            entry
                .map_err(archive_io_error)?
                .path()
                .map_err(archive_error)?
                .to_string_lossy()
                .into_owned(),
        );
    }
    Ok(names)
}

fn insert_entry(
    entries: &mut BTreeMap<PathBuf, PlannedEntry>,
    path: PathBuf,
    entry: PlannedEntry,
) -> Result<(), FlintError> {
    if let Some(existing) = entries.get(&path) {
        if !matches!(
            (existing, &entry),
            (PlannedEntry::File(_), PlannedEntry::File(_))
                | (PlannedEntry::Directory, PlannedEntry::Directory)
        ) {
            return Err(unsafe_entry(&format!(
                "file/directory conflict at {}",
                path.display()
            )));
        }
    }
    entries.insert(path, entry);
    Ok(())
}

fn finish_plan(
    entries: BTreeMap<PathBuf, PlannedEntry>,
    cancel: Option<&AtomicU8>,
) -> Result<Vec<ArchiveEntry>, FlintError> {
    for (path, entry) in &entries {
        check_cancellation(cancel)?;
        let mut parent = path.parent();
        while let Some(candidate) = parent.filter(|value| !value.as_os_str().is_empty()) {
            if matches!(entries.get(candidate), Some(PlannedEntry::File(_))) {
                return Err(unsafe_entry(&format!(
                    "file parent conflict at {}",
                    candidate.display()
                )));
            }
            parent = candidate.parent();
        }
        if matches!(entry, PlannedEntry::File(_))
            && entries
                .iter()
                .any(|(other, _)| other != path && other.starts_with(path))
        {
            return Err(unsafe_entry(&format!(
                "file/directory conflict at {}",
                path.display()
            )));
        }
    }
    Ok(entries
        .into_iter()
        .map(|(path, entry)| match entry {
            PlannedEntry::Directory => ArchiveEntry::Directory(path),
            PlannedEntry::File(bytes) => ArchiveEntry::File(path, bytes),
        })
        .collect())
}

pub(crate) fn safe_path(raw: &str) -> Result<PathBuf, FlintError> {
    let normalized = raw.replace('\\', "/");
    let path = PathBuf::from(&normalized);
    if normalized
        .split('/')
        .any(|component| matches!(component, "." | ".."))
    {
        return Err(unsafe_entry(raw));
    }
    if path.is_absolute()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        || raw.contains(':')
    {
        return Err(unsafe_entry(raw));
    }
    if path
        .components()
        .filter_map(|part| match part {
            Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .any(is_windows_device_name)
    {
        return Err(unsafe_entry(raw));
    }
    Ok(path)
}

fn is_windows_device_name(component: &str) -> bool {
    let stem = component
        .trim_end_matches([' ', '.'])
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .map(|suffix| matches!(suffix, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
            .unwrap_or(false)
}

fn path_text(path: &Path) -> Result<String, FlintError> {
    path.to_str()
        .map(|value| value.replace('\\', "/"))
        .ok_or_else(|| unsafe_entry("non-UTF-8 archive path"))
}
pub(crate) fn unsafe_entry(path: &str) -> FlintError {
    FlintError::new(ErrorCode::IoDenied, format!("unsafe archive entry: {path}"))
        .construct("archive_entry")
}
fn limit_error(message: &str) -> FlintError {
    FlintError::new(ErrorCode::ArchiveLimitExceeded, message)
}
fn archive_error(error: impl std::fmt::Display) -> FlintError {
    FlintError::new(ErrorCode::IoDenied, error.to_string()).construct("archive")
}

#[cfg(test)]
mod c48_tests {
    use super::*;

    #[test]
    fn interrupted_archive_read_retains_the_typed_reason_and_stops_consumption() {
        use std::sync::atomic::Ordering;
        for (reason, expected) in [(1, ErrorCode::Cancelled), (2, ErrorCode::TimedOut)] {
            let flag = AtomicU8::new(0);
            let mut reader = Interruptible(Cursor::new(vec![1; 2 * TRANSFER_CHUNK]), Some(&flag));
            let mut buf = vec![0; 2 * TRANSFER_CHUNK];
            assert_eq!(reader.read(&mut buf).unwrap(), TRANSFER_CHUNK);
            flag.store(reason, Ordering::Release);
            let err = reader.read(&mut buf).unwrap_err();
            assert_eq!(archive_io_error(std::io::Error::other(err)).code, expected);
            assert_eq!(reader.0.position(), TRANSFER_CHUNK as u64);
            let entries = || vec![ArchiveEntry::File("f".into(), vec![1])];
            assert_eq!(
                create_zip(entries(), Some(&flag)).unwrap_err().code,
                expected
            );
            assert_eq!(
                create_tar(entries(), false, Some(&flag)).unwrap_err().code,
                expected
            );
            let zip = create_zip(entries(), None).unwrap();
            let tar = create_tar(entries(), false, None).unwrap();
            assert_eq!(list_zip(&zip, 2, Some(&flag)).unwrap_err().code, expected);
            assert_eq!(
                list_tar(&tar, false, 2, Some(&flag)).unwrap_err().code,
                expected
            );
            assert_eq!(
                extract_zip(&zip, 2, 2, Some(&flag)).unwrap_err().code,
                expected
            );
            assert_eq!(
                extract_tar(&tar, false, 2, 2, Some(&flag))
                    .unwrap_err()
                    .code,
                expected
            );
            assert_eq!(
                archive_io_error(std::io::Error::other("broken input")).code,
                ErrorCode::IoDenied
            );
        }
    }

    fn tar_with(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, kind, bytes) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(*kind);
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, name, *bytes).unwrap();
        }
        builder.into_inner().unwrap()
    }

    #[test]
    fn c48_tar_keeps_empty_directories_in_the_extraction_plan() {
        let bytes = tar_with(&[("empty/", tar::EntryType::Directory, b"")]);
        let plan = extract_tar(&bytes, false, u64::MAX, u64::MAX, None).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].path(), Path::new("empty"));
        assert!(plan[0].is_directory());
    }

    #[test]
    fn c48_preflight_rejects_file_parent_conflicts() {
        let bytes = tar_with(&[
            ("foo", tar::EntryType::Regular, b"file"),
            ("foo/bar.txt", tar::EntryType::Regular, b"child"),
        ]);
        assert!(extract_tar(&bytes, false, u64::MAX, u64::MAX, None).is_err());
    }

    #[test]
    fn c48_zip_rejects_unix_symlink_metadata() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .add_symlink("link", "target", zip::write::SimpleFileOptions::default())
            .unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        assert!(extract_zip(&bytes, u64::MAX, u64::MAX, None).is_err());
    }

    #[test]
    fn c48_duplicate_regular_file_uses_the_later_entry() {
        let bytes = tar_with(&[
            ("same.txt", tar::EntryType::Regular, b"first"),
            ("same.txt", tar::EntryType::Regular, b"second"),
        ]);
        let plan = extract_tar(&bytes, false, u64::MAX, u64::MAX, None).unwrap();
        assert_eq!(
            plan,
            vec![ArchiveEntry::File(
                PathBuf::from("same.txt"),
                b"second".to_vec()
            )]
        );
    }

    #[test]
    fn c48_tar_rejects_links_and_special_types() {
        for kind in [
            tar::EntryType::Symlink,
            tar::EntryType::Link,
            tar::EntryType::Char,
            tar::EntryType::Block,
            tar::EntryType::Fifo,
        ] {
            let bytes = tar_with(&[("special", kind, b"")]);
            assert!(
                extract_tar(&bytes, false, u64::MAX, u64::MAX, None).is_err(),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn c48_paths_reject_absolute_unc_mixed_and_dot_components() {
        for path in [
            "/absolute",
            "C:/drive",
            "//server/share",
            "..\\escape",
            "a/./b",
        ] {
            assert!(safe_path(path).is_err(), "{path}");
        }
    }
}
