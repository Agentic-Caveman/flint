//! The runtime's symbol-component host: safe installation through the
//! existing effect choke points (fetch, archive, filesystem), native install
//! locks, immutable markers, drift verification, repair, and removal.

use flint_symbols::{
    decode_base64,
    parse_catalog, sha256_hex, verify_component, verify_installed_against_marker,
    verify_unpacked_file, ComponentArtifactProvider, InstalledMarker, SpawnedSymbolProcess,
    SymbolError, SymbolErrorCode, SymbolProcessControl, SymbolProcessSpec,
    SymbolProcessSupervisor,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Debug, Default, Clone, Copy)]
pub struct RuntimeSymbolProcessSupervisor;

struct RuntimeSymbolProcessControl {
    process: Mutex<crate::process::OwnedProcess>,
}

#[async_trait::async_trait]
impl SymbolProcessControl for RuntimeSymbolProcessControl {
    async fn wait(&self) -> Result<i32, SymbolError> {
        self.process.lock().await.wait_mut().await.map_err(process_error)
    }

    async fn terminate(&self) -> Result<(), SymbolError> {
        self.process.lock().await.terminate().await.map_err(process_error)
    }
}

#[async_trait::async_trait]
impl SymbolProcessSupervisor for RuntimeSymbolProcessSupervisor {
    async fn spawn_language_server(
        &self,
        spec: &SymbolProcessSpec,
    ) -> Result<SpawnedSymbolProcess, SymbolError> {
        let mut process = crate::process::spawn_owned(&crate::process::ProcessSpec {
            executable: spec.executable.clone(),
            args: spec.args.iter().map(std::ffi::OsString::from).collect(),
            cwd: spec.working_directory.clone(),
            environment: spec
                .environment
                .iter()
                .map(|(key, value)| (std::ffi::OsString::from(key), std::ffi::OsString::from(value)))
                .collect(),
            stdin: crate::process::ProcessStdin::Closed,
        })
        .map_err(process_error)?;
        let stdin = process.stdin_mut().take().ok_or_else(|| missing_pipe("stdin"))?;
        let stdout = process.stdout_mut().take().ok_or_else(|| missing_pipe("stdout"))?;
        let stderr = process.stderr_mut().take().ok_or_else(|| missing_pipe("stderr"))?;
        Ok(SpawnedSymbolProcess {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            stderr: Box::new(stderr),
            control: Arc::new(RuntimeSymbolProcessControl {
                process: Mutex::new(process),
            }),
        })
    }
}

fn process_error(error: flint_core::FlintError) -> SymbolError {
    SymbolError::new(SymbolErrorCode::ServerStartFailed, error.message)
}

fn missing_pipe(name: &str) -> SymbolError {
    SymbolError::new(
        SymbolErrorCode::ServerStartFailed,
        format!("owned language server omitted its {name} pipe"),
    )
}

/// Installer version recorded in every marker.
/// Archive bounds for component artifacts.
const ARCHIVE_ENTRY_LIMIT: u64 = 20_000;
const ARCHIVE_BYTE_LIMIT: u64 = 512 * 1024 * 1024;

pub struct ComponentInstaller {
    state_root: PathBuf,
}

impl ComponentInstaller {
    pub fn new(state_root: &Path) -> Self {
        Self {
            state_root: state_root.to_path_buf(),
        }
    }

    fn symbols_root(&self) -> PathBuf {
        self.state_root.join("symbols")
    }

    pub fn component_dir(&self, component_id: &str, version: &str, target: &str) -> PathBuf {
        self.symbols_root()
            .join("components")
            .join(component_id)
            .join(version)
            .join(target)
    }

    fn marker_path(component_path: &Path) -> PathBuf {
        component_path.join("flint-marker.json")
    }

    /// Install (or reuse) a catalog-selected component.
    ///
    /// The prior verified component stays usable until the newly staged tree
    /// passes every check and is atomically swapped in; any failure before
    /// activation leaves it untouched. Identical inputs produce identical
    /// marker bytes regardless of provider.
    pub async fn install<P: ComponentArtifactProvider + ?Sized>(
        &self,
        catalog_document: &str,
        component_id: &str,
        target: &str,
        provider: &P,
        now_unix_millis: u64,
    ) -> Result<Vec<u8>, flint_core::FlintError> {
        let _lock = crate::process::component_lock::acquire_lock(&self.symbols_root().join("install.lock"))
            .map_err(|error| {
                flint_core::FlintError::new(
                    flint_core::ErrorCode::IoDenied,
                    format!("component install lock failed: {error}"),
                )
            })?;

        let catalog = parse_catalog(catalog_document).map_err(symbols_error)?;
        let record = catalog.select(component_id, target).map_err(symbols_error)?;
        let verified = verify_component(provider, record)
            .await
            .map_err(symbols_error)?;

        // Reuse an already-verified identical installation byte-stably.
        let destination = self.component_dir(
            &verified.manifest.component_id,
            &verified.manifest.server_version,
            &verified.manifest.target,
        );
        if let Some(existing) = self.read_marker(&destination)? {
            if existing.catalog_manifest_sha256 == record.manifest_sha256 {
                self.verify_marker_files(&destination, &existing)?;
                return serde_json::to_vec(&existing)
                    .map_err(|error| internal(format!("marker encode failed: {error}")));
            }
            return Err(flint_core::FlintError::new(
                flint_core::ErrorCode::CapabilityDrift,
                "repair may not change the selected version; uninstall first",
            ));
        }

        let unpacked = unpack(&verified.manifest, &verified.artifact)?;
        if unpacked.len() != verified.manifest.files.len() {
            return Err(internal(format!(
                "archive produced {} files but manifest lists {}",
                unpacked.len(),
                verified.manifest.files.len()
            )));
        }
        let mut staged: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        for (relative, content) in &unpacked {
            let path_text = relative.to_string_lossy().replace('\\', "/");
            verify_unpacked_file(&verified.manifest, &path_text, content)
                .map_err(symbols_error)?;
            staged.push((relative.clone(), content.clone()));
        }

        let marker = InstalledMarker::from_manifest(
            &verified.manifest,
            &record.manifest_sha256,
            now_unix_millis,
        )
        ;
        let marker_bytes = marker
            .to_json_bytes()
            .map_err(|error| internal(error.message))?;
        staged.push((PathBuf::from("flint-marker.json"), marker_bytes.clone()));

        let filesystem = crate::filesystem::FileSystem::new(&self.state_root)?;
        let relative_destination = destination
            .strip_prefix(&self.state_root)
            .map_err(|_| internal("component destination escapes state root"))?
            .to_path_buf();
        if let Some(parent) = relative_destination.parent() {
            filesystem
                .create_dir(filesystem.root(), parent, true)
                .map_err(|error| internal(format!("component staging failed: {error}")))?;
        }
        filesystem
            .replace_tree_with_executables(
                filesystem.root(), &relative_destination, &staged,
                &verified.manifest.files.iter().filter(|file| file.executable)
                    .map(|file| PathBuf::from(&file.path)).collect::<Vec<_>>(),
            )
            .map_err(|error| {
                flint_core::FlintError::new(
                    flint_core::ErrorCode::CapabilitySpawnFailed,
                    format!("component activation failed: {error}"),
                )
            })?;
        Ok(marker_bytes)
    }

    /// Re-verify an installed component against its marker. Any drift blocks
    /// launch.
    pub fn verify_installed(
        &self,
        component_id: &str,
        version: &str,
        target: &str,
    ) -> Result<(), flint_core::FlintError> {
        let dir = self.component_dir(component_id, version, target);
        let marker = self
            .read_marker(&dir)?
            .ok_or_else(|| internal("no installed marker found"))?;
        self.verify_marker_files(&dir, &marker)
    }

    /// Remove one installed component. Rejected while a session uses it.
    pub fn uninstall(
        &self,
        component_id: &str,
        version: &str,
        target: &str,
        in_use: bool,
    ) -> Result<(), flint_core::FlintError> {
        if in_use {
            return Err(flint_core::FlintError::new(
                flint_core::ErrorCode::CapabilityDrift,
                format!("component {component_id} is in use and cannot be removed"),
            ));
        }
        let _lock = crate::process::component_lock::acquire_lock(&self.symbols_root().join("install.lock"))
            .map_err(|error| {
                flint_core::FlintError::new(
                    flint_core::ErrorCode::IoDenied,
                    format!("component install lock failed: {error}"),
                )
            })?;
        let dir = self.component_dir(component_id, version, target);
        if !dir.exists() {
            return Err(internal("component is not installed"));
        }
        let relative = dir
            .strip_prefix(&self.state_root)
            .map_err(|_| internal("component path escapes state root"))?
            .to_path_buf();
        let filesystem = crate::filesystem::FileSystem::new(&self.state_root)?;
        filesystem.remove(filesystem.root(), &relative, true, true)?;
        Ok(())
    }

    fn read_marker(
        &self,
        component_path: &Path,
    ) -> Result<Option<InstalledMarker>, flint_core::FlintError> {
        let path = Self::marker_path(component_path);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path)
            .map_err(|error| internal(format!("marker read failed: {error}")))?;
        let marker: InstalledMarker = serde_json::from_slice(&bytes)
            .map_err(|error| internal(format!("marker parse failed: {error}")))?;
        Ok(Some(marker))
    }

    fn verify_marker_files(
        &self,
        component_path: &Path,
        marker: &InstalledMarker,
    ) -> Result<(), flint_core::FlintError> {
        let filesystem = crate::filesystem::FileSystem::new(component_path)?;
        let executable_files: std::collections::BTreeMap<_, _> = marker.files.iter()
            .map(|entry| (entry.path.as_str(), entry.executable)).collect();
        verify_installed_against_marker(marker, |relative| {
            filesystem.read_component_file(Path::new(relative), executable_files[relative]).ok()
        })
        .map_err(symbols_error)
    }
}

fn unpack(
    manifest: &flint_symbols::ComponentManifest,
    artifact: &[u8],
) -> Result<Vec<(PathBuf, Vec<u8>)>, flint_core::FlintError> {
    use flint_symbols::ArchiveFormat::*;
    match manifest.archive_format {
        TarXz => {
            let omissions = approved_node_link_omissions(manifest);
            if omissions.is_empty() {
                crate::archive::extract_tar_xz(artifact, ARCHIVE_ENTRY_LIMIT, ARCHIVE_BYTE_LIMIT)
            } else {
                crate::archive::extract_component_tar_xz(artifact, ARCHIVE_ENTRY_LIMIT, ARCHIVE_BYTE_LIMIT, &omissions)
            }.map(component_files)
        },
        Zip => crate::archive::extract_component_zip(artifact, ARCHIVE_ENTRY_LIMIT, ARCHIVE_BYTE_LIMIT)
            .map(component_files),
        Files => {
            // Inline container: {"files": [{"path": "...", "base64": "..."}]}.
            #[derive(serde::Deserialize)]
            struct InlineFile {
                path: String,
                base64: String,
            }
            #[derive(serde::Deserialize)]
            struct InlineContainer {
                files: Vec<InlineFile>,
            }
            let container: InlineContainer = serde_json::from_slice(artifact)
                .map_err(|error| internal(format!("inline artifact invalid: {error}")))?;
            let mut entries = Vec::new();
            for file in container.files {
                let decoded = decode_base64(&file.base64).map_err(symbols_error)?;
                entries.push((PathBuf::from(&file.path), decoded));
            }
            Ok(entries)
        }
    }
}

fn component_files(entries: Vec<crate::archive::ArchiveEntry>) -> Vec<(PathBuf, Vec<u8>)> {
    entries.into_iter().filter_map(|entry| match entry {
        crate::archive::ArchiveEntry::File(path, bytes) => Some((path, bytes)),
        crate::archive::ArchiveEntry::Directory(_) => None,
    }).collect()
}

fn approved_node_link_omissions(manifest: &flint_symbols::ComponentManifest) -> std::collections::BTreeMap<PathBuf, String> {
    if manifest.component_id != "node-runtime" || manifest.server_version != "v24.19.0"
        || manifest.archive_format != flint_symbols::ArchiveFormat::TarXz {
        return std::collections::BTreeMap::new();
    }
    let root = match (manifest.target.as_str(), manifest.artifact_sha256.as_str()) {
        ("linux-glibc-x86_64", "14b342e71204f811bde6153be8e04b62aef63c236fef92b55f9c83154b409647") => "node-v24.19.0-linux-x64",
        ("linux-glibc-aarch64", "01443c1e1a29e531ccad5a46fefa6df490d2189c49f7955904aecdbb0fe86fdc") => "node-v24.19.0-linux-arm64",
        _ => return std::collections::BTreeMap::new(),
    };
    [
        ("corepack", "../lib/node_modules/corepack/dist/corepack.js"),
        ("npm", "../lib/node_modules/npm/bin/npm-cli.js"),
        ("npx", "../lib/node_modules/npm/bin/npx-cli.js"),
    ].into_iter().map(|(name, target)| (Path::new(root).join("bin").join(name), target.to_string())).collect()
}

fn internal(message: impl Into<String>) -> flint_core::FlintError {
    flint_core::FlintError::new(flint_core::ErrorCode::InternalError, message)
}

fn symbols_error(error: flint_symbols::SymbolError) -> flint_core::FlintError {
    flint_core::FlintError::new(
        flint_core::ErrorCode::CapabilityDrift,
        format!("{}: {}", serde_json::to_value(error.code).map(|v| v.to_string()).unwrap_or_default(), error.message),
    )
}

/// Convenience re-export so hosts can hash without pulling sha2 directly.
pub fn component_digest(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_link_exception_requires_the_exact_approved_component_identity() {
        let mut manifest = flint_symbols::ComponentManifest {
            schema_version: 1,
            component_id: "node-runtime".into(),
            server_version: "v24.19.0".into(),
            target: "linux-glibc-x86_64".into(),
            source: "https://nodejs.org/dist/v24.19.0/node-v24.19.0-linux-x64.tar.xz".into(),
            artifact_sha256: "14b342e71204f811bde6153be8e04b62aef63c236fef92b55f9c83154b409647".into(),
            archive_format: flint_symbols::ArchiveFormat::TarXz,
            extraction_root: ".".into(), files: Vec::new(), entrypoint: "bin/node".into(),
            entrypoint_sha256: "a".repeat(64), notices: Vec::new(),
        };
        let omissions = approved_node_link_omissions(&manifest);
        assert_eq!(omissions.len(), 3);
        assert_eq!(omissions[Path::new("node-v24.19.0-linux-x64/bin/npm")], "../lib/node_modules/npm/bin/npm-cli.js");
        manifest.artifact_sha256 = "a".repeat(64);
        assert!(approved_node_link_omissions(&manifest).is_empty());
        manifest.artifact_sha256 = "14b342e71204f811bde6153be8e04b62aef63c236fef92b55f9c83154b409647".into();
        manifest.server_version = "v24.18.0".into();
        assert!(approved_node_link_omissions(&manifest).is_empty());
        manifest.server_version = "v24.19.0".into();
        manifest.component_id = "typescript-language-server".into();
        assert!(approved_node_link_omissions(&manifest).is_empty());
    }
}
