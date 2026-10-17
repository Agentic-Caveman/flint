use base64::Engine;
use flint_runtime::symbol_release::materialize_source_component;
use flint_symbols::selection::{parse_selection, SourceVerification};
use sha2::{Digest, Sha512};
use std::collections::BTreeMap;
use std::io::Write;

fn fixture(include_license: bool) -> (flint_symbols::selection::ComponentSelection, Vec<u8>, Vec<u8>) {
    let mut tar = tar::Builder::new(Vec::new());
    for (path, bytes, mode) in [
        ("package/lib/cli.mjs", b"console.log('fixture');\n".as_slice(), 0o755),
        ("package/LICENSE", b"Apache-2.0 fixture notice\n".as_slice(), 0o644),
    ] {
        if !include_license && path.ends_with("LICENSE") { continue; }
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64); header.set_mode(mode); header.set_cksum();
        tar.append_data(&mut header, path, bytes).unwrap();
    }
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(&tar.into_inner().unwrap()).unwrap();
    let artifact = gzip.finish().unwrap();
    let mut selection = parse_selection(include_str!("../../../packaging/symbols/component-selection-v1.json")).unwrap();
    let expected = format!("sha512-{}", base64::engine::general_purpose::STANDARD.encode(Sha512::digest(&artifact)));
    let selected = &mut selection.components[1].artifacts[0];
    selected.verification = SourceVerification::SriSha512 {
        value: expected.clone(), metadata_url: selected.verification.metadata_url().to_string(),
    };
    let metadata = serde_json::to_vec(&serde_json::json!({
        "version": "5.3.0", "dist": {"tarball": selected.url, "integrity": expected},
    })).unwrap();
    (selection, artifact, metadata)
}

#[test]
fn source_materialization_is_deterministic_and_pins_every_file_and_mode() {
    let (selection, artifact, metadata) = fixture(true);
    let build = || materialize_source_component(&selection, "typescript-language-server", "windows-x86_64",
        &artifact, &metadata, &BTreeMap::new()).unwrap();
    let first = build();
    assert_eq!(first.manifest_bytes, build().manifest_bytes);
    assert_eq!(first.catalog_record.manifest_sha256, flint_symbols::sha256_hex(&first.manifest_bytes));
    let parsed = flint_symbols::parse_manifest(std::str::from_utf8(&first.manifest_bytes).unwrap()).unwrap();
    assert_eq!(parsed.files.len(), 2);
    assert!(parsed.files.iter().find(|entry| entry.path == "package/lib/cli.mjs").unwrap().executable);
    flint_symbols::validate_against_catalog(&parsed, &first.catalog_record).unwrap();
}

#[test]
fn materialization_rejects_payload_drift_and_missing_or_unreviewed_notices() {
    let (selection, mut artifact, metadata) = fixture(true);
    artifact.push(0);
    assert!(materialize_source_component(&selection, "typescript-language-server", "windows-x86_64",
        &artifact, &metadata, &BTreeMap::new()).is_err());
    let (selection, artifact, metadata) = fixture(false);
    assert!(materialize_source_component(&selection, "typescript-language-server", "windows-x86_64",
        &artifact, &metadata, &BTreeMap::new()).is_err());
    let (selection, artifact, metadata) = fixture(true);
    assert!(materialize_source_component(&selection, "typescript-language-server", "windows-x86_64",
        &artifact, &metadata, &BTreeMap::from([("../extra".into(), "unreviewed".into())])).is_err());
}

struct Provider { manifest: Vec<u8>, artifact: Vec<u8> }

#[async_trait::async_trait]
impl flint_symbols::ComponentArtifactProvider for Provider {
    async fn fetch_manifest(&self, _: &flint_symbols::CatalogRecord) -> Result<Vec<u8>, flint_symbols::SymbolError> {
        Ok(self.manifest.clone())
    }
    async fn fetch_artifact(&self, _: &flint_symbols::CatalogRecord) -> Result<Vec<u8>, flint_symbols::SymbolError> {
        Ok(self.artifact.clone())
    }
}

#[tokio::test]
async fn generated_source_manifest_installs_without_reinterpreting_its_inventory() {
    let (selection, artifact, metadata) = fixture(true);
    let built = materialize_source_component(&selection, "typescript-language-server", "windows-x86_64",
        &artifact, &metadata, &BTreeMap::new()).unwrap();
    let mut node = built.catalog_record.clone();
    node.component_id = "node-runtime".into(); node.language = flint_symbols::CatalogLanguage::Shared;
    node.server_version = "v24.19.0".into(); node.runtime_component = None; node.entrypoint = "node.exe".into();
    let catalog = flint_symbols::Catalog { schema_version: 1, records: vec![built.catalog_record, node] };
    let state = tempfile::tempdir().unwrap();
    let installer = flint_runtime::symbol_host::ComponentInstaller::new(state.path());
    let marker = installer.install(&serde_json::to_string(&catalog).unwrap(), "typescript-language-server", "windows-x86_64",
        &Provider { manifest: built.manifest_bytes, artifact }, 0).await.unwrap();
    let marker: flint_symbols::InstalledMarker = serde_json::from_slice(&marker).unwrap();
    assert!(marker.files.iter().find(|entry| entry.path == "package/lib/cli.mjs").unwrap().executable);
    installer.verify_installed("typescript-language-server", "5.3.0", "windows-x86_64").unwrap();
}
