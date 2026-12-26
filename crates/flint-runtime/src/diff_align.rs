//! Exact line alignment shared by every Standalone diff renderer.
use crate::diff_options::Op;
use flint_core::{ErrorCode, FlintError};

// Follow exactly the former full LCS matrix: a match is kept immediately;
// on equal suffix scores, consume a left record (Remove before Add).
// Track the column where that particular path first reaches the middle row.
// Choosing an arbitrary maximum-score split instead can change repeated-line hunks.
fn diff_middle_column(
    rows: &[&[u8]],
    cols: &[&[u8]],
    remove_row: bool,
    check: &impl Fn() -> Result<(), FlintError>,
) -> Result<usize, FlintError> {
    let mid = rows.len() / 2;
    let width = cols.len();
    let mut work = Vec::new();
    work.try_reserve_exact(width.checked_add(1).ok_or_else(|| {
        FlintError::new(
            ErrorCode::ExecutionFailed,
            "diff comparison row exceeds address space",
        )
    })?)
    .map_err(|e| {
        FlintError::new(
            ErrorCode::ExecutionFailed,
            format!("diff: cannot allocate comparison row: {e}"),
        )
    })?;
    work.resize(
        width.checked_add(1).ok_or_else(|| {
            FlintError::new(
                ErrorCode::ExecutionFailed,
                "diff comparison row exceeds address space",
            )
        })?,
        (0usize, width),
    ); // (suffix score, crossing column)
    for i in (0..rows.len()).rev() {
        check()?;
        let mut diagonal = work[width];
        for j in (0..width).rev() {
            if j % 2048 == 0 {
                check()?;
            }
            let below = work[j];
            let right = work[j + 1];
            let (score, crossing) = if rows[i] == cols[j] {
                (diagonal.0 + 1, diagonal.1)
            } else if below.0 > right.0 || (below.0 == right.0 && remove_row) {
                below
            } else {
                right
            };
            work[j] = (score, if i == mid { j } else { crossing });
            diagonal = below;
        }
    }
    Ok(work[0].1)
}

fn diff_repeat(
    out: &mut Vec<Op>,
    op: Op,
    n: usize,
    check: &impl Fn() -> Result<(), FlintError>,
) -> Result<(), FlintError> {
    out.try_reserve(n).map_err(|e| {
        FlintError::new(
            ErrorCode::ExecutionFailed,
            format!("diff: cannot allocate edit operations: {e}"),
        )
    })?;
    for start in (0..n).step_by(2048) {
        check()?;
        out.extend(std::iter::repeat_n(op, (n - start).min(2048)));
    }
    Ok(())
}

// If the sets of records do not intersect, the reference tie rule
// removes all left records before adding any right records. Avoid running
// a quadratic-time comparison solely to establish a zero-length LCS.
fn diff_disjoint(
    small: &[&[u8]],
    large: &[&[u8]],
    check: &impl Fn() -> Result<(), FlintError>,
) -> Result<bool, FlintError> {
    let mut values = std::collections::HashSet::new();
    for (i, &line) in small.iter().enumerate() {
        if i % 256 == 0 {
            check()?;
        }
        values.try_reserve(1).map_err(|e| {
            FlintError::new(
                ErrorCode::ExecutionFailed,
                format!("diff: cannot index records: {e}"),
            )
        })?;
        values.insert(line);
    }
    for (i, line) in large.iter().enumerate() {
        if i % 256 == 0 {
            check()?;
        }
        if values.contains(line) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn align_diff(
    mut left: &[&[u8]],
    mut right: &[&[u8]],
    out: &mut Vec<Op>,
    check: &impl Fn() -> Result<(), FlintError>,
) -> Result<(), FlintError> {
    check()?;
    let mut prefix = 0;
    while prefix < left.len().min(right.len()) && left[prefix] == right[prefix] {
        if prefix % 256 == 0 {
            check()?;
        }
        prefix += 1;
    }
    diff_repeat(out, Op::Keep, prefix, check)?;
    left = &left[prefix..];
    right = &right[prefix..];

    if left.is_empty() || right.is_empty() {
        diff_repeat(out, Op::Del, left.len(), check)?;
        return diff_repeat(out, Op::Add, right.len(), check);
    }

    // Removing a common suffix blindly is not exact: an earlier duplicate
    // can be the old matrix's preferred match. Strip it only when there is no
    // equal record across either middle/suffix boundary.
    let mut tail = 0;
    while tail < left.len().min(right.len())
        && left[left.len() - 1 - tail] == right[right.len() - 1 - tail]
    {
        if tail % 256 == 0 {
            check()?;
        }
        tail += 1;
    }
    if tail > 0 {
        let mut suffix = std::collections::HashSet::new();
        for (i, &line) in left[left.len() - tail..].iter().enumerate() {
            if i % 256 == 0 {
                check()?;
            }
            suffix.try_reserve(1).map_err(|e| {
                FlintError::new(
                    ErrorCode::ExecutionFailed,
                    format!("diff: cannot index common suffix: {e}"),
                )
            })?;
            suffix.insert(line);
        }
        for (i, line) in left[..left.len() - tail]
            .iter()
            .chain(&right[..right.len() - tail])
            .enumerate()
        {
            if i % 256 == 0 {
                check()?;
            }
            if suffix.contains(line) {
                tail = 0;
                break;
            }
        }
        left = &left[..left.len() - tail];
        right = &right[..right.len() - tail];
    }

    // O(min(n,m)) scratch. The middle-row scan releases its workspace
    // before recursion, and each split halves the longer dimension.
    let remove_row = left.len() >= right.len();
    let (rows, cols) = if remove_row {
        (left, right)
    } else {
        (right, left)
    };
    if cols.len() <= 1 {
        let mut at = None;
        if let Some(&needle) = cols.first() {
            for (i, &line) in rows.iter().enumerate() {
                if i % 256 == 0 {
                    check()?;
                }
                if line == needle {
                    at = Some(i);
                    break;
                }
            }
        }
        if let Some(i) = at {
            let op = if remove_row { Op::Del } else { Op::Add };
            diff_repeat(out, op, i, check)?;
            diff_repeat(out, Op::Keep, 1, check)?;
            diff_repeat(out, op, rows.len() - i - 1, check)?;
        } else {
            diff_repeat(out, Op::Del, left.len(), check)?;
            diff_repeat(out, Op::Add, right.len(), check)?;
        }
    } else if diff_disjoint(cols, rows, check)? {
        diff_repeat(out, Op::Del, left.len(), check)?;
        diff_repeat(out, Op::Add, right.len(), check)?;
    } else {
        let row = rows.len() / 2;
        let col = diff_middle_column(rows, cols, remove_row, check)?;
        let (i, j) = if remove_row { (row, col) } else { (col, row) };
        align_diff(&left[..i], &right[..j], out, check)?;
        align_diff(&left[i..], &right[j..], out, check)?;
    }
    diff_repeat(out, Op::Keep, tail, check)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diff_alignment_matches_original_matrix_with_repeated_lines() {
        fn reference(a: &[&[u8]], b: &[&[u8]]) -> Vec<Op> {
            let mut table = vec![vec![0usize; b.len() + 1]; a.len() + 1];
            for i in (0..a.len()).rev() {
                for j in (0..b.len()).rev() {
                    table[i][j] = if a[i] == b[j] {
                        1 + table[i + 1][j + 1]
                    } else {
                        table[i + 1][j].max(table[i][j + 1])
                    };
                }
            }
            let (mut i, mut j) = (0, 0);
            let mut out = Vec::new();
            while i < a.len() && j < b.len() {
                if a[i] == b[j] {
                    out.push(Op::Keep);
                    i += 1;
                    j += 1;
                } else if table[i + 1][j] >= table[i][j + 1] {
                    out.push(Op::Del);
                    i += 1;
                } else {
                    out.push(Op::Add);
                    j += 1;
                }
            }
            out.extend(std::iter::repeat_n(Op::Del, a.len() - i));
            out.extend(std::iter::repeat_n(Op::Add, b.len() - j));
            out
        }
        let mut inputs = Vec::new();
        for len in 0..=7 {
            for mask in 0..1usize << len {
                inputs.push(
                    (0..len)
                        .map(|i| {
                            if mask & (1 << i) == 0 {
                                &b"a"[..]
                            } else {
                                &b"b"[..]
                            }
                        })
                        .collect::<Vec<_>>(),
                );
            }
        }
        for a in &inputs {
            for b in &inputs {
                let mut actual = Vec::new();
                align_diff(a, b, &mut actual, &|| Ok(())).unwrap();
                assert_eq!(actual, reference(a, b), "{a:?} -> {b:?}");
            }
        }
    }

    #[test]
    fn stop_during_overlapping_alignment() {
        let a = [b"A".as_slice(), b"K"].repeat(1100);
        let b = [b"B".as_slice(), b"K", b"Q"].repeat(850);
        let calls = std::cell::Cell::new(0);
        let mut ops = Vec::new();
        let e = align_diff(&a, &b, &mut ops, &|| {
            let n = calls.get() + 1;
            calls.set(n);
            if n == 70 {
                Err(FlintError::new(ErrorCode::Cancelled, "stopped"))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Cancelled);
    }
}
