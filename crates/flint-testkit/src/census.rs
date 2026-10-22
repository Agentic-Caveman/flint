//! T03/T04: the executable cross-side convergence census.
//!
//! Derives the coverage census from `docs/FLINT_CONVERGENCE_PLAN.md` and the
//! tracked repository sources, with no dependency on untracked files, so the
//! result is reproducible on any checkout of the pinned commit:
//!
//! - ST executable coverage (E-01/E-02): every COMPLETE runtime batch is
//!   referenced by at least one existing test source under `crates/` -- by a
//!   batch-id reference in the file's name or body, or by a `.rs` file
//!   uniquely named in the batch's completion-record section of the plan.
//! - CD executed reference: every COMPLETE runtime batch records provenance
//!   in its row -- hex commit/evidence pins in any column, or a
//!   completion-record reference for the historical `N/A` rows. (The strong
//!   artifact-hash verification against the preserved reference kits is the
//!   separate local audit; the census itself stays reproducible from tracked
//!   content alone.)
//! - E-06: the acceptance/refusal/effect interpretation contract tests exist.
//!
//! Generation is deterministic: every collection is sorted, so two
//! generations are byte-identical (pinned by the t04 test).

use serde::Serialize;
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
    pub hex_pins: Vec<String>,
    pub record_reference: bool,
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

struct RawRow {
    batch: String,
    status: String,
    st_commit: String,
    cd_evidence: String,
    notes: String,
}

fn is_hex_digit(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Hex tokens of 7..64 characters bounded by non-word characters, mirroring
/// the audit's `\b[0-9a-f]{7,64}\b`: git short pins, evidence-hash prefixes,
/// and full sha256 digests.
fn hex_tokens(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if is_hex_digit(bytes[index]) {
            let start = index;
            while index < bytes.len() && is_hex_digit(bytes[index]) {
                index += 1;
            }
            let length = index - start;
            let before_ok = start == 0 || !is_word(bytes[start - 1]);
            let after_ok = index == bytes.len() || !is_word(bytes[index]);
            if (7..=64).contains(&length) && before_ok && after_ok {
                tokens.push(text[start..index].to_string());
            }
        } else {
            index += 1;
        }
    }
    tokens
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

fn parse_execution_rows(text: &str) -> Vec<RawRow> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if !(trimmed.starts_with("| ") && trimmed.ends_with(" |")) {
            continue;
        }
        let cols: Vec<String> = trimmed[1..trimmed.len() - 1]
            .split('|')
            .map(|c| c.trim().to_string())
            .collect();
        let (batch, status, st_commit, cd_evidence, notes) = match cols.len() {
            7 => (
                cols[0].clone(), cols[1].clone(), cols[4].clone(),
                cols[5].clone(), cols[6].clone(),
            ),
            8 => (
                cols[0].clone(), cols[1].clone(), cols[4].clone(),
                cols[5].clone(), cols[7].clone(),
            ),
            _ => continue,
        };
        let is_batch = batch.len() == 3
            && matches!(batch.as_bytes()[0], b'C' | b'T' | b'P' | b'K')
            && batch[1..].bytes().all(|b| b.is_ascii_digit());
        let is_status = matches!(status.as_str(), "COMPLETE" | "PENDING" | "PARTIAL");
        if is_batch && is_status {
            rows.push(RawRow { batch, status, st_commit, cd_evidence, notes });
        }
    }
    rows
}

fn completion_records(text: &str) -> BTreeMap<String, String> {
    let mut records: BTreeMap<String, String> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            let head = rest.trim();
            if let Some(batch) = head.strip_suffix(" completion record") {
                if batch.len() == 3 {
                    current = Some(batch.to_string());
                    records.entry(batch.to_string()).or_default();
                    continue;
                }
            }
            current = None;
        } else if let Some(batch) = &current {
            records.entry(batch.clone()).or_default().push_str(line);
            records.entry(batch.clone()).or_default().push('\n');
        }
    }
    records
}

fn rs_files_named(section: &str, root: &Path, sources: &[PathBuf]) -> Vec<String> {
    let mut resolved = Vec::new();
    for candidate in section.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '/' || c == '\\')) {
        let candidate = candidate.trim();
        if !candidate.ends_with(".rs") || candidate.is_empty() {
            continue;
        }
        let base = candidate.rsplit(['/', '\\']).next().unwrap_or(candidate);
        let matches: Vec<_> = sources.iter()
            .filter(|path| path.file_name().is_some_and(|name| name == base)).collect();
        if matches.len() == 1 {
            if let Ok(rel) = matches[0].strip_prefix(root) {
                resolved.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    resolved.sort();
    resolved.dedup();
    resolved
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

fn coverage_map(root: &Path, records: &BTreeMap<String, String>) -> BTreeMap<String, BTreeSet<String>> {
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
    for (batch, section) in records {
        for file in rs_files_named(section, root, &sources) {
            coverage.entry(batch.clone()).or_default().insert(file);
        }
    }
    coverage
}

/// Generate the census from the repository root (the directory holding
/// `docs/FLINT_CONVERGENCE_PLAN.md` and `crates/`).
pub fn generate(root: &Path) -> Census {
    let ledger = root.join("docs/FLINT_CONVERGENCE_PLAN.md");
    let text = std::fs::read_to_string(&ledger).expect("convergence plan must be readable");
    let records = completion_records(&text);
    let coverage = coverage_map(root, &records);
    let rows = parse_execution_rows(&text);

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
        let haystack = format!("{} {} {}", row.st_commit, row.cd_evidence, row.notes);
        let mut hex_pins: Vec<String> = Vec::new();
        for token in hex_tokens(&haystack) {
            if !hex_pins.contains(&token) {
                hex_pins.push(token);
            }
        }
        let record_reference = haystack.contains(&format!("See {} completion record", row.batch))
            || records.contains_key(&row.batch);
        let st_tests: Vec<String> = coverage
            .get(&row.batch)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default();
        let verified;
        if is_runtime {
            if row.status == "COMPLETE" {
                let mut problems = Vec::new();
                if st_tests.is_empty() {
                    problems.push("no ST test source covers this batch".to_string());
                }
                if hex_pins.is_empty() && !record_reference {
                    problems.push("no CD provenance recorded".to_string());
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
            hex_pins,
            record_reference,
            verified,
        });
    }

    let e06_missing: Vec<String> = E06_TEST_FILES
        .iter()
        .filter(|rel| !root.join(rel).is_file())
        .map(|rel| rel.to_string())
        .collect();

    Census {
        schema: "flint-convergence-census/v1".to_string(),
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
        assert_eq!(super::rs_files_named("kept.rs", area.path(), &sources), vec!["crates/example/src/kept.rs"]);
    }
}
