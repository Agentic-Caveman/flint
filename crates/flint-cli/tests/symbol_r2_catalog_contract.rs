//! Admitted R2 catalog identities and preserved offline-baseline delta.
use flint_symbols::{parse_catalog, parse_manifest, sha256_hex, validate_against_catalog};
use serde_json::Value;
use std::path::Path;

#[test]
fn r2_candidate_changes_only_three_gopls_delivery_sources_and_preserves_all_pins() {
    let active_bytes =
        include_bytes!("../../../packaging/symbols/review-candidates/catalog-offline-v1.json");
    let candidate_bytes =
        include_bytes!("../../../packaging/symbols/review-candidates/catalog-r2-online-v1.json");
    assert_eq!(
        sha256_hex(candidate_bytes),
        "45597c94101528813ce026fa5252021ea3a7ed9e9851b6ec1292576bf726b7ee"
    );
    assert_eq!(
        candidate_bytes.as_slice(),
        include_bytes!("../../../packaging/symbols/catalog-embedded-v1.json").as_slice()
    );
    assert_eq!(
        candidate_bytes.as_slice(),
        include_bytes!("../../../packaging/symbols/catalog-v1.json").as_slice()
    );
    assert_eq!(
        sha256_hex(active_bytes),
        "176cd6196064ffc52918a1a6e6f9997fea5f52470d8b52c642d1ae996f8872f7"
    );
    let active: Value = serde_json::from_slice(active_bytes).unwrap();
    let candidate: Value = serde_json::from_slice(candidate_bytes).unwrap();
    let parsed = parse_catalog(std::str::from_utf8(candidate_bytes).unwrap()).unwrap();
    assert_eq!(parsed.records.len(), 24);
    let rows = active["components"].as_array().unwrap();
    let next = candidate["components"].as_array().unwrap();
    assert_eq!(rows.len(), next.len());
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/symbols");
    let mut changed = 0;
    for (before, after) in rows.iter().zip(next) {
        let mut expected = before.clone();
        let record = parsed
            .select(
                after["componentId"].as_str().unwrap(),
                after["target"].as_str().unwrap(),
            )
            .unwrap();
        let raw = std::fs::read(
            root.join("manifests")
                .join(&record.component_id)
                .join(&record.server_version)
                .join(&record.target)
                .join(format!("{}.json", record.manifest_sha256)),
        )
        .unwrap();
        assert_eq!(sha256_hex(&raw), record.manifest_sha256);
        let manifest = parse_manifest(std::str::from_utf8(&raw).unwrap()).unwrap();
        validate_against_catalog(&manifest, record).unwrap();
        if record.component_id == "gopls" {
            changed += 1;
            assert_eq!(before["artifactSource"]["kind"], "offline-bundle");
            let url = format!(
                "https://dl.agenticcaveman.com/flint/symbol-components-v1.0.0/{}.gz",
                manifest.artifact_sha256
            );
            expected["artifactSource"] = serde_json::json!({"kind": "https", "url": url});
        } else {
            assert_eq!(after["artifactSource"]["url"], manifest.source);
        }
        assert_eq!(&expected, after, "only gopls artifactSource may change");
    }
    assert_eq!(changed, 3);
}
