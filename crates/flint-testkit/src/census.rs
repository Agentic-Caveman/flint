//! Deterministic coverage census for the standalone regression contracts.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The acceptance/refusal/effect interpretation contract tests (E-06).
pub const E06_TEST_FILES: [&str; 4] = [
    "crates/flint-runtime/tests/error_result_contract.rs",
    "crates/flint-runtime/tests/effect_target_contract.rs",
    "crates/flint-runtime/tests/host_wiring_contract.rs",
    "crates/flint-runtime/tests/execution_contract.rs",
];

#[derive(Serialize, Clone)]
pub struct CensusRow {
    pub batch: String,
    pub status: String,
    pub st_tests: Vec<String>,
    pub verified: Option<bool>,
}

#[derive(Serialize, Clone)]
pub struct Hole {
    pub batch: String,
    pub problems: Vec<String>,
}

#[derive(Serialize, Clone, Default)]
pub struct Tally {
    pub total: usize,
    pub complete: usize,
    pub pending: usize,
    pub partial: usize,
}

#[derive(Serialize)]
pub struct Census {
    pub schema: String,
    pub e06_test_files: Vec<String>,
    pub e06_missing: Vec<String>,
    pub unexplained_holes: Vec<Hole>,
    pub tally: Tally,
    pub rows: Vec<CensusRow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LedgerRow {
    batch: String,
    status: String,
    #[serde(default)]
    test_sources: Vec<String>,
}

/// Batch-id references: `c`/`C` + two digits, not preceded by an alphanumeric
/// and not followed by a digit -- so `c22_pipeline_state_contract.rs` matches
/// C22 while `c220` does not.
fn batch_refs(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut refs = Vec::new();
    let mut index = 0;
    while index + 2 < bytes.len() {
        if (bytes[index] == b'c' || bytes[index] == b'C')
            && bytes[index + 1].is_ascii_digit()
            && bytes[index + 2].is_ascii_digit()
            && (index == 0 || !bytes[index - 1].is_ascii_alphanumeric())
            && (index + 3 >= bytes.len() || !bytes[index + 3].is_ascii_digit())
        {
            let batch = format!("{}{}", bytes[index] as char, &text[index + 1..index + 3]);
            let batch = batch.to_ascii_uppercase();
            if !refs.contains(&batch) {
                refs.push(batch);
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    refs
}

fn collect_test_sources(root: &Path) -> Vec<PathBuf> {
    let mut sources = Vec::new();
    let crates = root.join("crates");
    let mut stack = vec![crates];
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    if matches!(name.as_str(), "target" | "node_modules" | ".git" | "vendor") { continue; }
                    // Test sources: tests/ directories and src/ trees.
                    if name == "tests" || name == "src" {
                        let mut inner = vec![path];
                        while let Some(d) = inner.pop() {
                            if let Ok(entries) = std::fs::read_dir(&d) {
                                for e in entries.flatten() {
                                    let p = e.path();
                                    if p.is_dir() {
                                        if !matches!(p.file_name().and_then(|name| name.to_str()), Some("target" | "node_modules" | ".git" | "vendor")) {
                                            inner.push(p);
                                        }
                                    } else if p.extension().map(|x| x == "rs").unwrap_or(false) {
                                        sources.push(p);
                                    }
                                }
                            }
                        }
                    } else {
                        stack.push(path);
                    }
                }
            }
        }
    }
    sources.sort();
    sources
}

fn coverage_map(root: &Path, rows: &[LedgerRow]) -> BTreeMap<String, BTreeSet<String>> {
    let mut coverage: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let sources = collect_test_sources(root);
    for path in &sources {
        let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        let mut refs = batch_refs(&rel);
        if let Ok(body) = std::fs::read_to_string(path) {
            for r in batch_refs(&body) {
                if !refs.contains(&r) {
                    refs.push(r);
                }
            }
        }
        for batch in refs {
            coverage.entry(batch).or_default().insert(rel.clone());
        }
    }
    for row in rows {
        coverage.entry(row.batch.clone()).or_default().extend(row.test_sources.iter().cloned());
    }
    coverage
}

/// Generate the census from the ledger and the standalone test sources.
pub fn generate(root: &Path) -> Census {
    let rows: Vec<LedgerRow> =
        serde_json::from_str(include_str!("../fixtures/coverage-ledger-v1.json"))
            .expect("coverage ledger must be valid JSON");
    let coverage = coverage_map(root, &rows);

    let mut tally = Tally { total: rows.len(), ..Tally::default() };
    let mut census_rows = Vec::new();
    let mut holes = Vec::new();
    for row in &rows {
        match row.status.as_str() {
            "COMPLETE" => tally.complete += 1,
            "PENDING" => tally.pending += 1,
            _ => tally.partial += 1,
        }
        let is_runtime = row.batch.starts_with('C');
        let st_tests: Vec<String> = coverage
            .get(&row.batch)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        let verified;
        if is_runtime {
            if row.status == "COMPLETE" {
                let mut problems = Vec::new();
                if st_tests.is_empty() {
                    problems.push("no standalone test source covers this batch".to_string());
                }
                verified = Some(problems.is_empty());
                if !problems.is_empty() {
                    holes.push(Hole { batch: row.batch.clone(), problems });
                }
            } else {
                verified = Some(false);
            }
        } else {
            verified = Some(true);
        }
        census_rows.push(CensusRow {
            batch: row.batch.clone(),
            status: row.status.clone(),
            st_tests,
            verified,
        });
    }

    let e06_missing: Vec<String> = E06_TEST_FILES
        .iter()
        .filter(|rel| !root.join(rel).is_file())
        .map(|rel| rel.to_string())
        .collect();

    Census {
        schema: "flint-coverage-census/v1".to_string(),
        e06_test_files: E06_TEST_FILES.iter().map(|s| s.to_string()).collect(),
        e06_missing,
        unexplained_holes: holes,
        tally,
        rows: census_rows,
    }
}

impl Census {
    /// Deterministic JSON: struct order + sorted collections.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default() + "\n"
    }

    pub fn runtime_complete_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| r.batch.starts_with('C') && r.status == "COMPLETE")
            .count()
    }

    pub fn runtime_batches_all_complete(&self) -> bool {
        self.rows
            .iter()
            .filter(|r| r.batch.starts_with('C'))
            .all(|r| r.status == "COMPLETE")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn generated_targets_do_not_change_source_coverage() {
        let area = tempfile::tempdir().unwrap();
        let source = area.path().join("crates/example/src/kept.rs");
        for path in [&source,
            &area.path().join("crates/example/target/build/src/kept.rs"),
            &area.path().join("crates/example/src/target/kept.rs")] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "// fixture").unwrap();
        }
        let sources = super::collect_test_sources(area.path());
        assert_eq!(sources, vec![source]);
    }
}
