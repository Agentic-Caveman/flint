//! Operator-only production component materialization from the reviewed matrix.

use flint_core::{ErrorCode, FlintError};
use flint_symbols::selection::{ComponentSelection, InstallLayout, SourceFormat};
use flint_symbols::{ArtifactSource, CatalogLanguage, CatalogRecord, ComponentManifest, EmbeddedFile, FileEntry, LanguageKey};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub struct MaterializedComponent {
    pub manifest: ComponentManifest,
    pub manifest_bytes: Vec<u8>,
    pub catalog_record: CatalogRecord,
}

fn failed(message: impl Into<String>) -> FlintError {
    FlintError::new(ErrorCode::ExecutionFailed, message).construct("symbol_component_materialization")
}

pub fn materialize_source_component(
    selection: &ComponentSelection,
    id: &str,
    target: &str,
    artifact_bytes: &[u8],
    published_metadata: &[u8],
    supplied_notices: &BTreeMap<String, String>,
) -> Result<MaterializedComponent, FlintError> {
    let component = selection.components.iter().find(|component| component.id == id)
        .ok_or_else(|| failed("component is absent from the reviewed selection"))?;
    let artifact = component.artifacts.iter().find(|artifact| artifact.target == target)
        .ok_or_else(|| failed("target is absent from the reviewed selection"))?;
    selection.verify_published_metadata(id, target, published_metadata).map_err(|error| failed(error.message))?;
    artifact.verification.verify_bytes(artifact_bytes).map_err(|error| failed(error.message))?;
    if supplied_notices.keys().any(|path| !component.notices.contains(path)) {
        return Err(failed("supplied notice is not declared by the reviewed selection"));
    }
    let archive_format = match artifact.format {
        SourceFormat::Zip => flint_symbols::ArchiveFormat::Zip,
        SourceFormat::TarXz | SourceFormat::RustDistribution => flint_symbols::ArchiveFormat::TarXz,
        SourceFormat::TarGzip => flint_symbols::ArchiveFormat::TarGzip,
        SourceFormat::Gzip => flint_symbols::ArchiveFormat::Gzip,
        SourceFormat::GoModule => return Err(failed("gopls requires the reproducible source-build pipeline")),
    };
    let mut manifest = ComponentManifest {
        schema_version: 1, component_id: id.to_string(), server_version: component.version.clone(),
        target: target.to_string(), source: artifact.url.clone(), artifact_sha256: flint_symbols::sha256_hex(artifact_bytes),
        source_verification: Some(artifact.verification.clone()), archive_format,
        extraction_root: ".".into(), archive_root: artifact.archive_root.clone(), layout: artifact.layout,
        embedded_files: Vec::new(), files: Vec::new(),
        entrypoint: artifact.entrypoints.first().ok_or_else(|| failed("component has no entrypoint"))?.clone(),
        entrypoint_sha256: String::new(), notices: component.notices.clone(),
    };
    let unpacked = crate::symbol_host::unpack(&manifest, artifact_bytes)?;
    let mut files: BTreeMap<String, Vec<u8>> = unpacked.into_iter()
        .map(|(path, bytes)| (path.to_string_lossy().replace('\\', "/"), bytes)).collect();
    let raw_executables = crate::archive::component_executable_paths(&manifest, artifact_bytes)?;
    let mut executables = BTreeSet::new();
    let rust_prefixes = crate::symbol_host::rust_payload_prefixes(&manifest)?;
    for path in raw_executables {
        let normalized = match manifest.layout {
            InstallLayout::Preserve => Some(path.clone()),
            InstallLayout::StripRoot => path.strip_prefix(&manifest.archive_root).ok().map(Path::to_path_buf),
            InstallLayout::RustPayloads => rust_prefixes.iter().take(3)
                .find_map(|prefix| path.strip_prefix(prefix).ok().map(Path::to_path_buf)),
            InstallLayout::BuildGoModule => None,
        };
        if let Some(path) = normalized { executables.insert(path.to_string_lossy().replace('\\', "/")); }
    }
    if matches!(id, "node-runtime" | "rust-analyzer" | "rust-toolchain" | "go-toolchain" | "gopls") {
        for entrypoint in &artifact.entrypoints {
            if !files.contains_key(entrypoint) { return Err(failed(format!("required entrypoint missing: {entrypoint}"))); }
            executables.insert(entrypoint.clone());
        }
    }
    for path in &component.notices {
        match (files.get(path), supplied_notices.get(path)) {
            (Some(bytes), Some(text)) if bytes.as_slice() != text.as_bytes() => return Err(failed("supplied notice disagrees with the upstream file")),
            (Some(_), _) => {},
            (None, Some(text)) if !text.is_empty() => {
                manifest.embedded_files.push(EmbeddedFile { path: path.clone(), content: text.clone() });
                files.insert(path.clone(), text.as_bytes().to_vec());
            }
            _ => return Err(failed(format!("required reviewed notice missing: {path}"))),
        }
    }
    manifest.files = files.iter().map(|(path, bytes)| FileEntry {
        path: path.clone(), sha256: flint_symbols::sha256_hex(bytes), size: bytes.len() as u64,
        executable: executables.contains(path),
    }).collect();
    manifest.entrypoint_sha256 = files.get(&manifest.entrypoint).map(|bytes| flint_symbols::sha256_hex(bytes))
        .ok_or_else(|| failed("selected entrypoint is absent from the source"))?;
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| failed(error.to_string()))?;
    manifest_bytes.push(b'\n');
    flint_symbols::parse_manifest(std::str::from_utf8(&manifest_bytes).map_err(|error| failed(error.to_string()))?)
        .map_err(|error| failed(error.message))?;
    let language = match id {
        "typescript-language-server" => CatalogLanguage::Language(LanguageKey::TypeScript),
        "pyright" => CatalogLanguage::Language(LanguageKey::Python),
        "rust-analyzer" => CatalogLanguage::Language(LanguageKey::Rust),
        "gopls" => CatalogLanguage::Language(LanguageKey::Go),
        _ => CatalogLanguage::Shared,
    };
    let catalog_record = CatalogRecord {
        component_id: id.into(), language, server_version: component.version.clone(), adapter_version: 1,
        protocol_profile: "flint-symbols-v1".into(), target: target.into(),
        artifact_source: ArtifactSource::Https(artifact.url.clone()),
        manifest_sha256: flint_symbols::sha256_hex(&manifest_bytes), entrypoint: manifest.entrypoint.clone(),
        argv: if matches!(id, "typescript-language-server" | "pyright") { vec!["--stdio".into()] } else { Vec::new() },
        runtime_component: matches!(id, "typescript-language-server" | "typescript" | "pyright").then(|| "node-runtime".into()),
        license: component.license.clone(), source_url: upstream_repository(id)?.into(),
    };
    flint_symbols::validate_against_catalog(&manifest, &catalog_record).map_err(|error| failed(error.message))?;
    Ok(MaterializedComponent { manifest, manifest_bytes, catalog_record })
}

fn upstream_repository(id: &str) -> Result<&'static str, FlintError> {
    Ok(match id {
        "node-runtime" => "https://nodejs.org",
        "typescript-language-server" => "https://github.com/typescript-language-server/typescript-language-server",
        "typescript" => "https://github.com/microsoft/TypeScript",
        "pyright" => "https://github.com/microsoft/pyright",
        "rust-analyzer" => "https://github.com/rust-lang/rust-analyzer",
        "rust-toolchain" => "https://www.rust-lang.org",
        "go-toolchain" | "gopls" => "https://go.dev",
        _ => return Err(failed("unknown upstream repository")),
    })
}
