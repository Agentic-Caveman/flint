use flate2::write::GzEncoder;
use flate2::Compression;
use flint_core::{ErrorCode, FlintError};
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

pub(crate) fn create_zip(mut files: Vec<(PathBuf, Vec<u8>)>) -> Result<Vec<u8>, FlintError> {
    sort_files(&mut files);
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in files { writer.start_file(path_text(&name)?, options).map_err(archive_error)?; writer.write_all(&bytes).map_err(archive_error)?; }
    Ok(writer.finish().map_err(archive_error)?.into_inner())
}

pub(crate) fn create_tar(mut files: Vec<(PathBuf, Vec<u8>)>, gzip: bool) -> Result<Vec<u8>, FlintError> {
    sort_files(&mut files);
    let mut builder = tar::Builder::new(Vec::new());
    for (name, bytes) in files {
        let mut header = tar::Header::new_gnu(); header.set_size(bytes.len() as u64); header.set_mode(0o644); header.set_cksum();
        builder.append_data(&mut header, name, bytes.as_slice()).map_err(archive_error)?;
    }
    builder.finish().map_err(archive_error)?;
    let tar = builder.into_inner().map_err(archive_error)?;
    if !gzip { return Ok(tar); }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default()); encoder.write_all(&tar).map_err(archive_error)?; encoder.finish().map_err(archive_error)
}

pub fn extract_zip(bytes: &[u8], entry_limit: u64, byte_limit: u64) -> Result<Vec<(PathBuf, Vec<u8>)>, FlintError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(archive_error)?;
    if archive.len() as u64 > entry_limit { return Err(limit_error("archive entry limit exceeded")); }
    let mut entries = Vec::new(); let mut total = 0u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(archive_error)?;
        if entry.is_dir() { continue; }
        if entry.unix_mode().map(|mode| mode & 0o170000 == 0o120000).unwrap_or(false) { return Err(unsafe_entry(entry.name())); }
        let path = safe_path(entry.name())?; total = total.checked_add(entry.size()).ok_or_else(|| limit_error("archive size overflow"))?;
        if total > byte_limit { return Err(limit_error("archive expansion limit exceeded")); }
        let mut content = Vec::new(); entry.read_to_end(&mut content).map_err(archive_error)?; entries.push((path, content));
    }
    Ok(entries)
}

pub fn extract_tar(bytes: &[u8], gzip: bool, entry_limit: u64, byte_limit: u64) -> Result<Vec<(PathBuf, Vec<u8>)>, FlintError> {
    let reader: Box<dyn Read> = if gzip { Box::new(flate2::read::GzDecoder::new(bytes)) } else { Box::new(Cursor::new(bytes)) };
    let mut archive = tar::Archive::new(reader); let mut entries = Vec::new(); let mut count = 0u64; let mut total = 0u64;
    for entry in archive.entries().map_err(archive_error)? {
        let mut entry = entry.map_err(archive_error)?; count += 1; if count > entry_limit { return Err(limit_error("archive entry limit exceeded")); }
        let kind = entry.header().entry_type();
        if kind.is_dir() { continue; }
        if !kind.is_file() { return Err(unsafe_entry("link or special TAR entry")); }
        let path = safe_path(&entry.path().map_err(archive_error)?.to_string_lossy())?;
        total = total.checked_add(entry.size()).ok_or_else(|| limit_error("archive size overflow"))?; if total > byte_limit { return Err(limit_error("archive expansion limit exceeded")); }
        let mut content = Vec::new(); entry.read_to_end(&mut content).map_err(archive_error)?; entries.push((path, content));
    }
    Ok(entries)
}

fn sort_files(files: &mut [(PathBuf, Vec<u8>)]) {
    files.sort_by(|a, b| a.0.to_string_lossy().as_bytes().cmp(b.0.to_string_lossy().as_bytes()));
}

fn safe_path(raw: &str) -> Result<PathBuf, FlintError> {
    let path = PathBuf::from(raw.replace('\\', "/"));
    if path.is_absolute() || path.components().any(|part| !matches!(part, Component::Normal(_))) || raw.contains(':') { return Err(unsafe_entry(raw)); }
    if path
        .components()
        .filter_map(|part| match part { Component::Normal(value) => value.to_str(), _ => None })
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

fn path_text(path: &Path) -> Result<String, FlintError> { path.to_str().map(|value| value.replace('\\', "/")).ok_or_else(|| unsafe_entry("non-UTF-8 archive path")) }
pub(crate) fn unsafe_entry(path: &str) -> FlintError { FlintError::new(ErrorCode::IoDenied, format!("unsafe archive entry: {path}")).construct("archive_entry") }
fn limit_error(message: &str) -> FlintError { FlintError::new(ErrorCode::ArchiveLimitExceeded, message) }
fn archive_error(error: impl std::fmt::Display) -> FlintError { FlintError::new(ErrorCode::IoDenied, error.to_string()).construct("archive") }
