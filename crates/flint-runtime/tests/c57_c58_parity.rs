//! C57/C58 sed/awk parity against Code Dweller's executed receipt.
//!
//! Cases preserve Code Dweller's executed reference results. Expectations
//! below retain observed outcomes, including documented deltas.
use flint_core::error::ErrorCode;
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::collections::BTreeMap;

enum Expect {
    Ok {
        status: i32,
        stdout: &'static str,
        stderr: &'static str,
    },
    Refusal {
        message: &'static str,
    },
}

async fn check(
    id: &str,
    script: &str,
    fixtures: &[(&str, &[u8])],
    expect: Expect,
) -> (tempfile::TempDir, flint_runtime::ExecutionResult) {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    for (path, body) in fixtures {
        if path.ends_with('/') {
            std::fs::create_dir_all(root.path().join(path)).unwrap();
        } else {
            std::fs::write(root.path().join(path), body).unwrap();
        }
    }
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let result = host
        .runtime()
        .execute(ExecutionRequest {
            script: script.to_string(),
            cwd: root.path().into(),
            state_root: state.path().into(),
            environment: BTreeMap::new(),
            limits: ExecutionLimits::default(),
            correlation: BTreeMap::new(),
        })
        .await
        .unwrap();
    match expect {
        Expect::Ok { status, stdout, stderr } => assert!(
            result.outcome == ExecutionOutcome::Completed
                && result.shell_exit_code == Some(status)
                && String::from_utf8_lossy(&result.stdout.retained) == stdout
                && String::from_utf8_lossy(&result.stderr.retained) == stderr,
            "{id}: wanted {status} {stdout:?} {stderr:?}; got outcome={:?} status={:?} stdout={:?} stderr={:?} error={:?}",
            result.outcome,
            result.shell_exit_code,
            String::from_utf8_lossy(&result.stdout.retained),
            String::from_utf8_lossy(&result.stderr.retained),
            result.runtime_error,
        ),
        Expect::Refusal { message } => assert!(
            result.outcome == ExecutionOutcome::Failed
                && result
                    .runtime_error
                    .as_ref()
                    .is_some_and(|e| e.code == ErrorCode::UnsupportedConstruct && e.message == message),
            "{id}: wanted refusal {message:?}; got outcome={:?} error={:?}",
            result.outcome,
            result.runtime_error,
        ),
    }
    (root, result)
}

const A: &[u8] = b"one\ntwo\nthree\n";
const DATA: &[u8] = b"alpha 12\nbeta 7\ngamma 25\n";
const PIPE: &[u8] = b"a|b\nc\n";
const LINES: &[u8] = b"L1\nL2\nL3\nL4\nL5\n";
const BLOCK: &[u8] = b"START\nmid\nEND\n";
const CODE: &[u8] = b"pub(crate) fn f() {}\nother\n";
const RECORDS: &[u8] = b"alpha 12\nbeta 7\ngamma 25\n";
const NUMS: &[u8] = b"1\n2\n3\n4\n5\n";
const CSV: &[u8] = b"a,b,c\nd,e,f\n";
const NL3: &[u8] = b"x\ny\nz";

#[tokio::test]
async fn c57_sed_rows_match_the_executed_reference() {
    check(
        "c57-01",
        "sed 's/one/ONE/' a.txt",
        &[("a.txt", A)],
        Expect::Ok {
            status: 0,
            stdout: "ONE\ntwo\nthree\n",
            stderr: "",
        },
    )
    .await;
    // c57-02 OBSERVED: g replaces every match (the matrix's first-match-only
    // expectation was an authoring error).
    check(
        "c57-02",
        "sed 's/a/@/g' data.txt",
        &[("data.txt", DATA)],
        Expect::Ok {
            status: 0,
            stdout: "@lph@ 12\nbet@ 7\ng@mm@ 25\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-03",
        "sed 's/ALPHA/X/I' data.txt",
        &[("data.txt", DATA)],
        Expect::Ok {
            status: 0,
            stdout: "X 12\nbeta 7\ngamma 25\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-04",
        "sed 's|one|ONE|' a.txt",
        &[("a.txt", A)],
        Expect::Ok {
            status: 0,
            stdout: "ONE\ntwo\nthree\n",
            stderr: "",
        },
    )
    .await;
    // c57-05 OBSERVED: the whole `a|b` text was replaced (literal pattern).
    check(
        "c57-05",
        "sed 's|a\\|b|X|' pipe.txt",
        &[("pipe.txt", PIPE)],
        Expect::Ok {
            status: 0,
            stdout: "X\nc\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-06",
        "sed 's/one/1/;s/two/2/' a.txt",
        &[("a.txt", A)],
        Expect::Ok {
            status: 0,
            stdout: "1\n2\nthree\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-07",
        "sed 's/one/ONE/3' a.txt",
        &[("a.txt", A)],
        Expect::Refusal { message: "Flint does not support sed s/// flag '3'; rewrite using the supported batch-shell subset" },
    )
    .await;
    check(
        "c57-08",
        "sed 's/\\(a*\\) \\1/X/' code.txt",
        &[("code.txt", CODE)],
        Expect::Refusal {
            message: "Flint does not support sed backreference (no backreference support): \\1; rewrite using the supported batch-shell subset",
        },
    )
    .await;
    check(
        "c57-09",
        "sed -n '2p' lines.txt",
        &[("lines.txt", LINES)],
        Expect::Ok {
            status: 0,
            stdout: "L2\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-10",
        "sed '2p' lines.txt",
        &[("lines.txt", LINES)],
        Expect::Refusal {
            message: "Flint does not support sed N,Mp without -n (the reference prints matched lines twice); rewrite using the supported batch-shell subset",
        },
    )
    .await;
    check(
        "c57-11",
        "sed -n '2,4p' lines.txt",
        &[("lines.txt", LINES)],
        Expect::Ok {
            status: 0,
            stdout: "L2\nL3\nL4\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-12",
        "sed -n '4,2p' lines.txt",
        &[("lines.txt", LINES)],
        Expect::Ok {
            status: 0,
            stdout: "L4\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-13",
        "sed -n '2,3p;1,2p' lines.txt",
        &[("lines.txt", LINES)],
        Expect::Ok {
            status: 0,
            stdout: "L1\nL2\nL2\nL3\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-14",
        "sed '1p;2p' lines.txt",
        &[("lines.txt", LINES)],
        Expect::Refusal {
            message: "Flint does not support sed multi-clause selection without -n (the reference also auto-prints); rewrite using the supported batch-shell subset",
        },
    )
    .await;
    check(
        "c57-15",
        "sed '2d' lines.txt",
        &[("lines.txt", LINES)],
        Expect::Ok {
            status: 0,
            stdout: "L1\nL3\nL4\nL5\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-16",
        "sed '0d' lines.txt",
        &[("lines.txt", LINES)],
        Expect::Refusal { message: "Flint does not support sed line address 0; rewrite using the supported batch-shell subset" },
    )
    .await;
    check(
        "c57-17",
        "sed -n '/START/,/END/p' block.txt",
        &[("block.txt", BLOCK)],
        Expect::Ok {
            status: 0,
            stdout: "START\nmid\nEND\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-18",
        "sed '/mid/d' block.txt",
        &[("block.txt", BLOCK)],
        Expect::Ok {
            status: 0,
            stdout: "START\nEND\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-19",
        "sed '$d' lines.txt",
        &[("lines.txt", LINES)],
        Expect::Ok {
            status: 0,
            stdout: "L1\nL2\nL3\nL4\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-20",
        "sed -n '/pub(crate)/p' code.txt",
        &[("code.txt", CODE)],
        Expect::Ok {
            status: 0,
            stdout: "pub(crate) fn f() {}\n",
            stderr: "",
        },
    )
    .await;

    // c57-21: in-place — stdout empty, the file mutated.
    let (root, _) = check(
        "c57-21",
        "sed -i 's/one/ONE/' a.txt",
        &[("a.txt", A)],
        Expect::Ok {
            status: 0,
            stdout: "",
            stderr: "",
        },
    )
    .await;
    assert_eq!(
        std::fs::read(root.path().join("a.txt")).unwrap(),
        b"ONE\ntwo\nthree\n"
    );

    // c57-22: in-place with a .bak backup — original bytes preserved.
    let (root, _) = check(
        "c57-22",
        "sed -i.bak 's/one/ONE/' a.txt",
        &[("a.txt", A)],
        Expect::Ok {
            status: 0,
            stdout: "",
            stderr: "",
        },
    )
    .await;
    assert_eq!(
        std::fs::read(root.path().join("a.txt")).unwrap(),
        b"ONE\ntwo\nthree\n"
    );
    assert_eq!(std::fs::read(root.path().join("a.txt.bak")).unwrap(), A);

    check(
        "c57-23",
        "sed -i 's/one/ONE/'",
        &[],
        Expect::Ok {
            status: 1,
            stdout: "",
            stderr: "sed: -i requires a file operand\n",
        },
    )
    .await;
    check(
        "c57-24",
        "sed",
        &[],
        Expect::Ok {
            status: 1,
            stdout: "",
            stderr: "sed: missing expression\n",
        },
    )
    .await;
    check(
        "c57-25",
        "sed -e 's/one/ONE/' a.txt",
        &[("a.txt", A)],
        Expect::Refusal {
            message: "Flint does not support sed flag -e (supported: -n --quiet --silent -i --in-place); rewrite using the supported batch-shell subset",
        },
    )
    .await;
    check(
        "c57-26",
        "sed 's/one/ONE/' a.txt lines.txt",
        &[("a.txt", A), ("lines.txt", LINES)],
        Expect::Ok {
            status: 0,
            stdout: "ONE\ntwo\nthree\nL1\nL2\nL3\nL4\nL5\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-27",
        "sed 's/one/ONE/' missing.txt",
        &[],
        Expect::Ok {
            status: 2,
            stdout: "",
            stderr: "sed: can't read missing.txt: No such file or directory\n",
        },
    )
    .await;
    check(
        "c57-28",
        "sed -n '1,2p;s/one/ONE/' a.txt",
        &[("a.txt", A)],
        Expect::Refusal { message: "Flint does not support this sed expression; rewrite using the supported batch-shell subset" },
    )
    .await;
    check(
        "c57-29",
        "sed -i 's/one/ONE/3' a.txt",
        &[("a.txt", A)],
        Expect::Refusal { message: "Flint does not support sed s/// flag '3'; rewrite using the supported batch-shell subset" },
    )
    .await;
}

#[tokio::test]
async fn c57_sed_gnu_bre_alternation_matches_each_branch() {
    check(
        "c57-gnu-bre-alternation",
        "sed 's/a\\|b/X/g' pipe.txt",
        &[("pipe.txt", PIPE)],
        Expect::Ok {
            status: 0,
            stdout: "X|X\nc\n",
            stderr: "",
        },
    )
    .await;
}

#[tokio::test]
async fn c57_sed_v78_accepts_address_whitespace_and_lowercase_i_flags() {
    let range = b"l1\nl2\nl3\nl4\nl5\n";
    for (id, program) in [
        ("c57-v78-space-after-comma", "1, 3p"),
        ("c57-v78-space-before-comma", "1 ,3p"),
        ("c57-v78-space-before-command", "1,3 p"),
    ] {
        check(
            id,
            &format!("sed -n '{program}' f"),
            &[("f", range)],
            Expect::Ok {
                status: 0,
                stdout: "l1\nl2\nl3\n",
                stderr: "",
            },
        )
        .await;
    }
    check(
        "c57-v78-whitespace-between-clauses",
        "sed -n '2, 3p ; 5p' f",
        &[("f", b"L1\nL2\nL3\nL4\nL5\nL6\n")],
        Expect::Ok {
            status: 0,
            stdout: "L2\nL3\nL5\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-v78-lowercase-i-per-command",
        "sed 's/a/1/g;s/L/x/i' f",
        &[("f", b"alpha beta\ngamma alpha\ndelta\n")],
        Expect::Ok {
            status: 0,
            stdout: "1xph1 bet1\ng1mm1 1xph1\ndext1\n",
            stderr: "",
        },
    )
    .await;
}

#[tokio::test]
async fn c57_sed_v78_numeric_range_end_before_regex_start_closes_at_start() {
    let two_blocks = b"a1\nSTART\nb2\nc3\nEND\nd4\nSTART\ne5\nEND\nf6\n";
    check(
        "c57-v78-regex-start-numeric-end-5",
        "sed -n '/START/,5p' f",
        &[("f", two_blocks)],
        Expect::Ok {
            status: 0,
            stdout: "START\nb2\nc3\nEND\nSTART\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-v78-regex-start-numeric-end-1",
        "sed -n '/START/,1p' f",
        &[("f", two_blocks)],
        Expect::Ok {
            status: 0,
            stdout: "START\nSTART\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c57-v78-regex-start-numeric-end-delete",
        "sed '/START/,4d' f",
        &[("f", b"head\nSTART\nm00\nEND\nSTART\nm10\ntail\n")],
        Expect::Ok {
            status: 0,
            stdout: "head\nm10\ntail\n",
            stderr: "",
        },
    )
    .await;
}

#[tokio::test]
async fn c57_sed_v75_in_place_numeric_range_delete_refuses_before_writing() {
    let (root, result) = check(
        "c57-v75-in-place-range-delete",
        "sed -i '1,2d' a",
        &[("a", b"one\ntwo\nthree\n")],
        Expect::Refusal {
            message: "Flint does not support sed numeric range deletion; rewrite using the supported batch-shell subset",
        },
    )
    .await;
    assert!(result.stdout.retained.is_empty());
    assert_eq!(
        std::fs::read(root.path().join("a")).unwrap(),
        b"one\ntwo\nthree\n"
    );
}

#[tokio::test]
async fn c57_sed_relative_second_address_matches_gnu() {
    for (id, script, stdout) in [
        ("numeric", "sed -n '2,+3p' f", "2\n3\n4\n5\n"),
        ("numeric-delete", "sed '2,+3d' f", "1\n6\n"),
        ("per-clause", "sed -n '2,+2p;3,+0p' f", "2\n3\n3\n4\n"),
        ("numeric-start-skipped", "sed -n '2d;2,+2p' f", "3\n4\n5\n"),
        ("end-skipped", "sed -n '3d;/2/,+1p' f", "2\n4\n"),
        ("absolute-missed-end", "sed -n '3,+0d;/1/,3p' f", "1\n2\n"),
        ("absolute-missed-start", "sed -n '2,+0d;2,/4/p' f", "3\n4\n"),
        (
            "absolute-missed-start-last",
            "sed -n '2,+0d;2,$p' f",
            "3\n4\n5\n6\n",
        ),
        ("legacy-absolute-only", "sed -n '2d;2,/4/p' f", ""),
        (
            "repeat-no-overlap",
            "sed -n '/[2346]/,+1p' f",
            "2\n3\n4\n5\n6\n",
        ),
        ("last", "sed -n '$,+2p' f", "6\n"),
        ("empty", "sed -n '2,+0p' empty", ""),
        ("missing-start", "sed -n '12,+4p' f", ""),
        ("space", "sed -n '3, + 002 p' f", "3\n4\n5\n"),
        ("bare-count", "sed -n '3,+p' f", "3\n"),
        (
            "unsigned-wrap",
            "sed -n '3,+18446744073709551615p' f",
            "3\n4\n",
        ),
        (
            "substitute",
            "sed '/2/,+2s/[0-9]/X/' f",
            "1\nX\nX\nX\n5\n6\n",
        ),
        ("stream-across-files", "cat f f | sed -n '6,+1p'", "6\n1\n"),
        ("stdin", "cat f | sed -n '3,+0p'", "3\n"),
    ] {
        check(
            id,
            script,
            &[("f", b"1\n2\n3\n4\n5\n6\n"), ("empty", b"")],
            Expect::Ok {
                status: 0,
                stdout,
                stderr: "",
            },
        )
        .await;
    }
}

#[tokio::test]
async fn c57_sed_relative_in_place_preserves_backup_and_bad_addresses_never_write() {
    for script in [
        "sed -n '2,+1p2p' f",
        "sed -n '2p2,+1p' f",
        "sed -n '2,+1p 3,+0p' f",
        "sed -n '2,+1p;2p3p' f",
    ] {
        check("missing-separator", script, &[("f", b"1\n2\n3")], Expect::Refusal {
            message: "Flint does not support sed missing command separator; rewrite using the supported batch-shell subset",
        }).await;
    }
    let initial = b"1\n2\n3";
    let (dir, _) = check(
        "single-file-backup",
        "sed -i.bak '2,+0d' f",
        &[("f", initial)],
        Expect::Ok {
            status: 0,
            stdout: "",
            stderr: "",
        },
    )
    .await;
    assert_eq!(std::fs::read(dir.path().join("f")).unwrap(), b"1\n3");
    assert_eq!(std::fs::read(dir.path().join("f.bak")).unwrap(), initial);
    let (dir, _) = check("invalid-in-place", "sed -i.bak '2,++2d' f", &[("f", initial)],
        Expect::Refusal {message: "Flint does not support this sed expression; rewrite using the supported batch-shell subset"}).await;
    assert_eq!(std::fs::read(dir.path().join("f")).unwrap(), initial);
    assert!(!dir.path().join("f.bak").exists());
    let (dir, _) = check(
        "multi-file-independent-addresses",
        "sed -i '2,+1d' f g",
        &[("f", initial), ("g", initial)],
        Expect::Ok {
            status: 0,
            stdout: "",
            stderr: "",
        },
    )
    .await;
    for name in ["f", "g"] {
        assert_eq!(std::fs::read(dir.path().join(name)).unwrap(), b"1\n");
    }
}

#[tokio::test]
async fn c57_sed_gnu_capture_and_whole_match_replacement_expand() {
    check(
        "c57-gnu-capture-replacement",
        "sed 's/\\(a\\)b/\\1-&/' pair.txt",
        &[("pair.txt", b"ab\n")],
        Expect::Ok {
            status: 0,
            stdout: "a-ab\n",
            stderr: "",
        },
    )
    .await;
}

#[tokio::test]
async fn c57_sed_preserves_invalid_utf8_crlf_and_unterminated_records() {
    let (root, result) = check(
        "c57-byte-records",
        "sed 's/a/@/g' bytes.txt",
        &[("bytes.txt", b"a\xff a\r\nz\xfe")],
        Expect::Ok {
            status: 0,
            stdout: "@\u{fffd} @\r\nz\u{fffd}",
            stderr: "",
        },
    )
    .await;
    assert_eq!(
        result.stdout.retained, b"@\xff @\r\nz\xfe",
        "sed must preserve non-UTF-8 bytes, CRLF data, and a missing final LF"
    );
    assert_eq!(
        std::fs::read(root.path().join("bytes.txt")).unwrap(),
        b"a\xff a\r\nz\xfe"
    );
}

#[tokio::test]
async fn c58_awk_rows_match_the_executed_reference() {
    check(
        "c58-01",
        "awk '{print $2}' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "12\n7\n25\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-02",
        "awk '{print}' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "alpha 12\nbeta 7\ngamma 25\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-03",
        "awk '{print $1, $2}' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "alpha 12\nbeta 7\ngamma 25\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-04",
        "awk '{print $1 $2}' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "alpha12\nbeta7\ngamma25\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-05",
        "awk '{print NR\": \"$0}' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "1: alpha 12\n2: beta 7\n3: gamma 25\n",
            stderr: "",
        },
    )
    .await;
    // c58-06 OBSERVED: field 2 of line 2 is `e` in the pinned bytes.
    check(
        "c58-06",
        "awk -F, '{print $2}' csv.txt",
        &[("csv.txt", CSV)],
        Expect::Ok {
            status: 0,
            stdout: "b\ne\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-07",
        "awk 'NR>=2 && NR<=3' nums.txt",
        &[("nums.txt", NUMS)],
        Expect::Ok {
            status: 0,
            stdout: "2\n3\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-08",
        "awk 'NR>=1 && NR<=3' nl3.txt",
        &[("nl3.txt", NL3)],
        Expect::Ok {
            status: 0,
            stdout: "x\ny\nz\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-09",
        "awk 'NR==3' nums.txt",
        &[("nums.txt", NUMS)],
        Expect::Ok {
            status: 0,
            stdout: "3\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-10",
        "awk 'NR>3' nums.txt",
        &[("nums.txt", NUMS)],
        Expect::Ok {
            status: 0,
            stdout: "4\n5\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-11",
        "awk 'NR<3' nums.txt",
        &[("nums.txt", NUMS)],
        Expect::Ok {
            status: 0,
            stdout: "1\n2\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-12",
        "awk '/beta/' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "beta 7\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-13",
        "awk '!/beta/' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "alpha 12\ngamma 25\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-14",
        "awk '$2 > 10' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "alpha 12\ngamma 25\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-15",
        "awk '$1 == \"alpha\" && $2 == 12' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "alpha 12\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-16",
        "awk '{ s += $2 } END { print s }' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "44\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-17",
        "awk 'BEGIN { print \"hi\" }'",
        &[],
        Expect::Ok {
            status: 0,
            stdout: "hi\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-18",
        "awk '{ n++ } END { print n }' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "3\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-19",
        "awk 'BEGIN { print t+0 }'",
        &[],
        Expect::Ok {
            status: 0,
            stdout: "0\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-20",
        "awk 'BEGIN { print t }'",
        &[],
        Expect::Ok {
            status: 0,
            stdout: "\n",
            stderr: "",
        },
    )
    .await;
    // This fixture supplies no stdin, so there are no records. The stdinwrap
    // twin below confirms the '-' contract.
    check(
        "c58-21",
        "awk '{ print FILENAME }'",
        &[],
        Expect::Ok {
            status: 0,
            stdout: "",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-22",
        "awk",
        &[],
        Expect::Ok {
            status: 1,
            stdout: "",
            stderr: "awk: missing program\n",
        },
    )
    .await;
    // GNU Awk 5.4 skips a directory operand with a warning.
    check(
        "c58-23",
        "awk '{print}' sub",
        &[("sub/", b"")],
        Expect::Ok {
            status: 0,
            stdout: "",
            stderr: "awk: warning: command line argument `sub' is a directory: skipped\n",
        },
    )
    .await;
    check(
        "c58-24",
        "awk '{print}' missing.txt",
        &[],
        Expect::Ok { status: 2, stdout: "", stderr: "awk: fatal: cannot open file `missing.txt' for reading: No such file or directory\n" },
    )
    .await;
    check(
        "c58-25",
        "awk 'BEGIN{ printf \"hi\" }'",
        &[],
        Expect::Refusal {
            message: "Flint does not support awk program 'BEGIN{ printf \"hi\" }'; supported: numeric line ranges; per-record patterns and print actions; or stateful rule lists with BEGIN/END, scalar assignment, arithmetic, comparisons, concatenation, and printing; rewrite using the supported batch-shell subset",
        },
    )
    .await;
    // c58-26: the redirection program refuses AND out.txt MUST NOT exist.
    let (root, _) = check(
        "c58-26",
        "awk '{ print $1 > \"out.txt\" }' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Refusal {
            message: "Flint does not support awk program '{ print $1 > \"out.txt\" }'; supported: numeric line ranges; per-record patterns and print actions; or stateful rule lists with BEGIN/END, scalar assignment, arithmetic, comparisons, concatenation, and printing; rewrite using the supported batch-shell subset",
        },
    )
    .await;
    assert!(
        !root.path().join("out.txt").exists(),
        "the refused program must not have written out.txt"
    );
    check(
        "c58-27",
        "awk '{ print substr($1, 1) }' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Refusal {
            message: "Flint does not support awk program '{ print substr($1, 1) }'; supported: numeric line ranges; per-record patterns and print actions; or stateful rule lists with BEGIN/END, scalar assignment, arithmetic, comparisons, concatenation, and printing; rewrite using the supported batch-shell subset",
        },
    )
    .await;
    check(
        "c58-28",
        "awk '/START/,/END/' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Refusal {
            message: "Flint does not support awk program '/START/,/END/'; supported: numeric line ranges; per-record patterns and print actions; or stateful rule lists with BEGIN/END, scalar assignment, arithmetic, comparisons, concatenation, and printing; rewrite using the supported batch-shell subset",
        },
    )
    .await;
    check(
        "c58-29",
        "awk '{print}' records.txt nums.txt",
        &[("records.txt", RECORDS), ("nums.txt", NUMS)],
        Expect::Ok {
            status: 0,
            stdout: "alpha 12\nbeta 7\ngamma 25\n1\n2\n3\n4\n5\n",
            stderr: "",
        },
    )
    .await;
    // c58-30 OBSERVED: `-v n=1` is silently skipped, so `n=1` becomes the
    // program and `{print}` + records.txt become two files.
    check(
        "c58-30",
        "awk -v n=1 '{print}' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Refusal { message: "Flint does not support awk program 'n=1'; supported: numeric line ranges; per-record patterns and print actions; or stateful rule lists with BEGIN/END, scalar assignment, arithmetic, comparisons, concatenation, and printing; rewrite using the supported batch-shell subset" },
    )
    .await;
    // c58-31 OBSERVED: unknown dash tokens are silently skipped.
    check(
        "c58-31",
        "awk --quack '{print}' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "alpha 12\nbeta 7\ngamma 25\n",
            stderr: "",
        },
    )
    .await;
    check(
        "c58-32",
        "awk 'END { print $0 }' records.txt",
        &[("records.txt", RECORDS)],
        Expect::Ok {
            status: 0,
            stdout: "gamma 25\n",
            stderr: "",
        },
    )
    .await;
}

/// The disclosed stdinwrap twin: FILENAME is `-` when the input comes from
/// stdin (executed through a pipe on CD).
#[tokio::test]
async fn c58_stdinwrap_filename_is_dash() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: root.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let result = host
        .runtime()
        .execute(ExecutionRequest {
            script: "printf 'alpha 12\\n' | awk '{ print FILENAME }'".to_string(),
            cwd: root.path().into(),
            state_root: state.path().into(),
            environment: BTreeMap::new(),
            limits: ExecutionLimits::default(),
            correlation: BTreeMap::new(),
        })
        .await
        .unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(String::from_utf8_lossy(&result.stdout.retained), "-\n");
}
