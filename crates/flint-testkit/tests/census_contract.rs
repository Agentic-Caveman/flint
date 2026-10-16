//! T03/T04: the executable cross-side coverage census pinned as tests.
//!
//! T03 (E-01, E-02, E-06): the coverage map proves the owned builtin and
//! shared shell-semantic boundaries are executable on both sides -- every
//! COMPLETE runtime batch carries ST test coverage and CD provenance, and
//! the acceptance/refusal/effect interpretation contract tests exist.
//!
//! T04 (E-04): the same contract population generates a reproducible census
//! -- generation is deterministic (two runs are byte-identical) and reports
//! no unexplained coverage holes.

use flint_testkit::census;
use std::path::{Path, PathBuf};

fn relocation_child() -> bool {
    // The relocation probe intentionally excludes the gitignored docs/ tree
    // (copy_repository in independence.rs), so a relocated workspace has no
    // convergence plan to census. The census audits the AUTHORITATIVE
    // workspace where the ledger lives; under the relocation child it is out
    // of scope by design, exactly like the relocation test's own guard.
    std::env::var_os("FLINT_RELOCATION_CHILD").is_some()
}

fn workspace_root() -> PathBuf {
    // The testkit crate lives at <root>/crates/flint-testkit.
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn report(census: &census::Census) -> String {
    let mut lines = vec![format!(
        "tally: total={} complete={} pending={} partial={}",
        census.tally.total, census.tally.complete, census.tally.pending, census.tally.partial
    )];
    for hole in &census.unexplained_holes {
        lines.push(format!("HOLE {}: {}", hole.batch, hole.problems.join("; ")));
    }
    lines.join("\n")
}

#[test]
fn t03_coverage_map_protects_both_sides() {
    if relocation_child() {
        return;
    }
    let census = census::generate(&workspace_root());
    // E-06: the acceptance/refusal/effect interpretation contract tests exist.
    assert!(
        census.e06_missing.is_empty(),
        "E-06 contract tests missing: {:?}",
        census.e06_missing
    );
    // E-01/E-02: every runtime batch is COMPLETE and covered on both sides.
    assert!(
        census.runtime_batches_all_complete(),
        "runtime batches must all be COMPLETE: {}",
        report(&census)
    );
    assert_eq!(
        census.runtime_complete_count(),
        58,
        "the plan's runtime population is 58 batches"
    );
    assert!(
        census.unexplained_holes.is_empty(),
        "unexplained coverage holes:\n{}",
        report(&census)
    );
    // The coverage map is non-trivial: every covered batch names real files.
    for row in &census.rows {
        if row.batch.starts_with('C') && row.status == "COMPLETE" {
            assert!(
                !row.st_tests.is_empty(),
                "{}: no ST test source covers this batch",
                row.batch
            );
            for test in &row.st_tests {
                assert!(
                    workspace_root().join(test).is_file(),
                    "{}: coverage file {} does not exist",
                    row.batch,
                    test
                );
            }
            assert!(
                !row.hex_pins.is_empty() || row.record_reference,
                "{}: no CD provenance recorded",
                row.batch
            );
        }
    }
}

#[test]
fn t04_census_is_reproducible_and_hole_free() {
    if relocation_child() {
        return;
    }
    let root = workspace_root();
    // E-04: the same contract population generates the census deterministically.
    let first = census::generate(&root).to_json();
    let second = census::generate(&root).to_json();
    assert_eq!(
        first, second,
        "the census must be byte-identical across generations"
    );
    let census = census::generate(&root);
    assert!(
        census.unexplained_holes.is_empty(),
        "unexplained coverage holes:\n{}",
        report(&census)
    );
    // The census covers exactly the ledger's execution population: 69
    // well-formed rows (58 runtime batches + 5 P + 2 K + 4 T).
    assert_eq!(census.tally.total, 69, "{}", report(&census));
    assert_eq!(census.rows.len(), 69);
}
