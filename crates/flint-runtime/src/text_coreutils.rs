//! C34-C36 owned text algorithms. Plans are produced once, before authorization.
//! Compatibility details are pinned by the literal CD public-runtime probe bank.
use super::*;

pub(super) fn unsupported(construct: String) -> FlintError {
    FlintError::new(
        ErrorCode::UnsupportedConstruct,
        format!(
            "Flint does not support {construct}; rewrite using the supported batch-shell subset"
        ),
    )
    .construct(construct)
    .with_steer(flint_core::steer::Steer::new("unsupported_construct"))
}
fn bad_flag(name: &str, flag: &str, supported: &str) -> FlintError {
    unsupported(format!("{name} flag {flag} (supported: {supported})"))
}
pub(super) fn real_path(path: &str) -> bool {
    !matches!(path, "-" | "/dev/stdin" | "/dev/null")
}

pub(super) fn parse_head_tail(name: &str, args: &[String]) -> Result<HeadTailPlan, FlintError> {
    let mut plan = HeadTailPlan {
        count: SliceCount::Take(10),
        bytes_mode: false,
        paths: Vec::new(),
        refusal: None,
    };
    let mut iter = args.iter().map(String::as_str);
    let mut options = true;
    while let Some(arg) = iter.next() {
        if options && arg == "--" {
            options = false;
            continue;
        }
        if !options || !arg.starts_with('-') || arg == "-" {
            plan.paths.push(arg.to_owned());
            continue;
        }
        let (bytes, raw, legacy) = if matches!(arg, "-n" | "-c" | "--lines" | "--bytes") {
            let raw = iter
                .next()
                .ok_or_else(|| FlintError::new(ErrorCode::ParseError, "missing count"))?;
            (matches!(arg, "-c" | "--bytes"), raw, false)
        } else if let Some(raw) = arg
            .strip_prefix("--lines=")
            .or_else(|| arg.strip_prefix("-n"))
        {
            (false, raw, false)
        } else if let Some(raw) = arg
            .strip_prefix("--bytes=")
            .or_else(|| arg.strip_prefix("-c"))
        {
            (true, raw, false)
        } else if arg[1..].bytes().all(|byte| byte.is_ascii_digit()) {
            (false, &arg[1..], true)
        } else {
            return Err(bad_flag(name, arg, "-n --lines -c --bytes"));
        };
        let digits = raw.strip_prefix(['+', '-']).unwrap_or(raw);
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(FlintError::new(ErrorCode::ParseError, "invalid count"));
        }
        let count = digits
            .parse::<usize>()
            .map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid count"))?;
        plan.bytes_mode = bytes;
        plan.count = match (name, raw.as_bytes()[0], legacy) {
            ("head", b'-', false) => SliceCount::ExceptLast(count),
            ("tail", b'+', false) => SliceCount::From(count.saturating_sub(1)),
            _ => SliceCount::Take(count),
        };
    }
    Ok(plan)
}

pub(super) fn parse_wc(args: &[String]) -> Result<WcPlan, FlintError> {
    let (mut line, mut word, mut byte) = (false, false, false);
    let mut paths = Vec::new();
    let mut options = true;
    for a in args {
        if options && a == "--" {
            options = false;
        } else if options && matches!(a.as_str(), "--lines" | "--words" | "--bytes") {
            line |= a == "--lines";
            word |= a == "--words";
            byte |= a == "--bytes";
        } else if options && a.starts_with('-') && a != "-" {
            let flags = &a[1..];
            if flags.is_empty() || !flags.chars().all(|c| matches!(c, 'l' | 'w' | 'c')) {
                return Err(bad_flag("wc", a, "-l --lines -w --words -c --bytes"));
            }
            line |= flags.contains('l');
            word |= flags.contains('w');
            byte |= flags.contains('c');
        } else {
            paths.push(a.clone());
        }
    }
    Ok(WcPlan {
        line,
        word,
        byte,
        paths,
    })
}
pub(super) fn parse_sort(args: &[String]) -> Result<SortPlan, FlintError> {
    let (mut reverse, mut numeric, mut unique) = (false, false, false);
    let mut paths = Vec::new();
    let mut options = true;
    for a in args {
        if options && a == "--" {
            options = false;
        } else if options && matches!(a.as_str(), "--reverse" | "--unique" | "--numeric-sort") {
            reverse |= a == "--reverse";
            unique |= a == "--unique";
            numeric |= a == "--numeric-sort";
        } else if options && a.starts_with('-') && a != "-" {
            let flags = &a[1..];
            if flags.is_empty() || !flags.chars().all(|c| matches!(c, 'r' | 'n' | 'u')) {
                return Err(bad_flag(
                    "sort",
                    a,
                    "-r --reverse -u --unique -n --numeric-sort",
                ));
            }
            reverse |= flags.contains('r');
            numeric |= flags.contains('n');
            unique |= flags.contains('u');
        } else {
            paths.push(a.clone());
        }
    }
    Ok(SortPlan {
        reverse,
        numeric,
        unique,
        paths,
        refusal: None,
    })
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UniqPlan {
    pub count: bool,
    pub paths: Vec<String>,
    pub refusal: Option<String>,
}
pub(super) fn parse_uniq(args: &[String]) -> Result<UniqPlan, FlintError> {
    let mut count = false;
    let mut paths = Vec::new();
    let mut options = true;
    for a in args {
        if options && a == "--" {
            options = false;
        } else if options && matches!(a.as_str(), "-c" | "--count") {
            count = true;
        } else if options && a.starts_with('-') && a != "-" {
            return Err(bad_flag("uniq", a, "-c --count"));
        } else {
            paths.push(a.clone());
        }
    }
    Ok(UniqPlan {
        count,
        paths,
        refusal: None,
    })
}
// Outer Err is a refusal (including confinement/authorization). Only an
// explicitly classified operational error can become a command diagnostic.
pub(super) fn read_input(
    fs: &FileSystem,
    cwd: &Path,
    path: Option<&str>,
    input: &[u8],
) -> Result<Result<Vec<u8>, OperandFailure>, FlintError> {
    match path {
        None | Some("-" | "/dev/stdin") => return Ok(Ok(input.to_vec())),
        Some("/dev/null") => return Ok(Ok(Vec::new())),
        _ => {}
    }
    let path = path.unwrap();
    let meta = match fs.metadata(cwd, Path::new(path)) {
        Ok(m) => m,
        Err(e) if e.io_failure == Some(IoFailure::NotFound) => {
            return Ok(Err(OperandFailure::Missing))
        }
        Err(e) if e.io_failure == Some(IoFailure::PermissionDenied) => {
            return Ok(Err(OperandFailure::PermissionDenied))
        }
        Err(e) if e.io_failure == Some(IoFailure::NotADirectory) => {
            return Ok(Err(OperandFailure::NotADirectory))
        }
        Err(e) => return Err(e),
    };
    if meta.is_dir() {
        return Ok(Err(OperandFailure::IsDirectory));
    }
    match read_path(fs, path, cwd) {
        Ok(b) => Ok(Ok(b)),
        Err(e) if e.io_failure.is_some() => Ok(Err(OperandFailure::Unreadable(e.message))),
        Err(e) => Err(e),
    }
}
pub(super) fn head_tail(
    name: &str,
    plan: &HeadTailPlan,
    fs: &FileSystem,
    cwd: &Path,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    if let Some(construct) = &plan.refusal {
        return Err(unsupported(construct.clone()));
    }
    let operand = plan.paths.first().map(|p| p.as_str()).unwrap_or("-");
    let bytes = match read_input(fs, cwd, Some(operand), input)? {
        Ok(b) => b,
        Err(f) => return Ok(operand_failure(name, operand, f, cwd)),
    };
    let slice = |len: usize| match plan.count {
        SliceCount::Take(count) if name == "head" => 0..len.min(count),
        SliceCount::Take(count) => len.saturating_sub(count)..len,
        SliceCount::ExceptLast(count) => 0..len.saturating_sub(count),
        SliceCount::From(start) => len.min(start)..len,
    };
    let out = if plan.bytes_mode {
        bytes[slice(bytes.len())].to_vec()
    } else {
        let mut offsets = vec![0];
        for (block, chunk) in bytes.chunks(65536).enumerate() {
            check_cancellation(cancel_reason)?;
            for (index, byte) in chunk.iter().enumerate() {
                if *byte == b'\n' {
                    offsets.push(block * 65536 + index + 1);
                }
            }
        }
        if offsets.last().copied() != Some(bytes.len()) {
            offsets.push(bytes.len());
        }
        let range = slice(offsets.len() - 1);
        bytes[offsets[range.start]..offsets[range.end]].to_vec()
    };
    Ok(output(out, 0, cwd))
}
/// Count bounded spans without splitting a valid Unicode whitespace character.
fn count_wc(bytes: &[u8], flags: [bool; 3], cancel_reason: Option<&std::sync::atomic::AtomicU8>) -> Result<[u64; 3], FlintError> {
    let (mut lines, mut words, mut in_word) = (0u64, 0u64, false);
    let mut start = 0;
    while start < bytes.len() && (flags[0] || flags[1]) {
        check_cancellation(cancel_reason)?;
        let target = (start + 64 * 1024).min(bytes.len());
        let mut end = target;
        // At most three UTF-8 continuation bytes can belong to a scalar
        // starting in this span. Additional stray continuation bytes are
        // replacement characters (non-whitespace), as in the original scan.
        while end < bytes.len() && end - target < 3 && bytes[end] & 0xc0 == 0x80 {
            end += 1;
        }
        let span = &bytes[start..end];
        if flags[0] { lines += span.iter().filter(|&&b| b == b'\n').count() as u64; }
        if flags[1] {
            for c in String::from_utf8_lossy(span).chars() {
                let word = !c.is_whitespace();
                words += u64::from(word && !in_word);
                in_word = word;
            }
        }
        start = end;
    }
    Ok([lines, words, bytes.len() as u64])
}

pub(super) fn wc(
    plan: &WcPlan,
    fs: &FileSystem,
    cwd: &Path,
    input: &[u8],
    stdin_is_file: bool,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    let defaults = !plan.line && !plan.word && !plan.byte;
    let flags = [
        plan.line || defaults,
        plan.word || defaults,
        plan.byte || defaults,
    ];
    let selected = flags.iter().filter(|f| **f).count();
    let paths: Vec<Option<&str>> = if plan.paths.is_empty() {
        vec![None]
    } else {
        plan.paths.iter().map(|p| Some(p.as_str())).collect()
    };
    let mut rows = Vec::new();
    let mut totals = [0u64; 3];
    let mut stderr = Vec::new();
    let mut status = 0;
    let mut size = 0u64;
    let mut fallback = false;
    let mut unread_stdin = input;
    for path in &paths {
        check_cancellation(cancel_reason)?;
        let stdin = if matches!(path, None | Some("-" | "/dev/stdin")) {
            std::mem::take(&mut unread_stdin)
        } else {
            &[]
        };
        match read_input(fs, cwd, *path, stdin)? {
            Ok(b) => {
                let counts = count_wc(&b, flags, cancel_reason)?;
                let is_stdin = matches!(path, None | Some("-" | "/dev/stdin"));
                if (is_stdin && !stdin_is_file) || matches!(path, Some("/dev/null")) {
                    fallback = true;
                } else {
                    size = size.saturating_add(b.len() as u64);
                }
                for i in 0..3 {
                    totals[i] = totals[i].saturating_add(counts[i]);
                }
                rows.push((counts, *path));
            }
            Err(f) => {
                status = 1;
                let directory = matches!(f, OperandFailure::IsDirectory);
                let result = operand_failure("wc", path.unwrap_or("-"), f, cwd);
                stderr.extend(result.stderr);
                if directory {
                    fallback = true;
                    rows.push(([0; 3], *path));
                }
            }
        }
    }
    let width = if paths.len() == 1 && selected == 1 {
        1
    } else if fallback {
        7
    } else {
        size.to_string().len()
    };
    if paths.len() > 1 {
        rows.push((totals, Some("total")));
    }
    let mut out = String::new();
    for (counts, path) in rows {
        let fields: Vec<_> = counts
            .iter()
            .zip(flags)
            .filter(|(_, f)| *f)
            .map(|(v, _)| format!("{v:>width$}"))
            .collect();
        out.push_str(&fields.join(" "));
        if let Some(p) = path {
            out.push(' ');
            out.push_str(p);
        }
        out.push('\n');
    }
    let mut result = output(out.into_bytes(), status, cwd);
    result.stderr = stderr;
    Ok(result)
}
pub(super) fn byte_records(input: &[u8]) -> impl Iterator<Item = &[u8]> {
    input
        .split_inclusive(|byte| *byte == b'\n')
        .map(|record| record.strip_suffix(b"\n").unwrap_or(record))
}

// GNU numeric sort compares the leading decimal number, not an i64
// parsed from the entire record. Keep borrowed digit slices so the order
// is exact even for values beyond machine integer or floating precision.
#[derive(Clone, Copy)]
struct DecimalKey<'a> {
    negative: bool,
    integer: &'a [u8],
    fraction: &'a [u8],
}
impl<'a> DecimalKey<'a> {
    fn new(mut raw: &'a [u8]) -> Self {
        while raw.first().is_some_and(|b| matches!(b, b' ' | b'\t')) {
            raw = &raw[1..];
        }
        let negative = raw.first() == Some(&b'-');
        if negative {
            raw = &raw[1..];
        }
        let digits = raw.iter().take_while(|b| b.is_ascii_digit()).count();
        let mut integer = &raw[..digits];
        while integer.first() == Some(&b'0') {
            integer = &integer[1..];
        }
        let mut fraction = if raw.get(digits) == Some(&b'.') {
            let rest = &raw[digits + 1..];
            &rest[..rest.iter().take_while(|b| b.is_ascii_digit()).count()]
        } else {
            &raw[..0]
        };
        while fraction.last() == Some(&b'0') {
            fraction = &fraction[..fraction.len() - 1];
        }
        Self {
            negative: negative && (!integer.is_empty() || !fraction.is_empty()),
            integer,
            fraction,
        }
    }
    fn cmp(self, other: Self) -> std::cmp::Ordering {
        if self.negative != other.negative {
            return other.negative.cmp(&self.negative);
        }
        let magnitude = self
            .integer
            .len()
            .cmp(&other.integer.len())
            .then_with(|| self.integer.cmp(other.integer))
            .then_with(|| self.fraction.cmp(other.fraction));
        if self.negative {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
}

/// Keep the standard stable sort for small runs, then merge them stably.
/// A run bounds uninterrupted comparison work, not the accepted input size.
fn sort_with_stop<T: Copy>(
    items: &mut Vec<T>,
    compare: impl Fn(&T, &T) -> std::cmp::Ordering,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<(), FlintError> {
    const RUN: usize = 1024;
    if cancel_reason.is_none() || items.len() <= RUN {
        items.sort_by(&compare);
        return Ok(());
    }
    for chunk in items.chunks_mut(RUN) {
        check_cancellation(cancel_reason)?;
        chunk.sort_by(&compare);
    }
    let mut scratch = Vec::with_capacity(items.len());
    let mut width = RUN;
    while width < items.len() {
        scratch.clear();
        for pair in items.chunks(width.saturating_mul(2)) {
            let (left, right) = pair.split_at(width.min(pair.len()));
            let (mut a, mut b) = (0, 0);
            while a < left.len() || b < right.len() {
                check_cancellation(cancel_reason)?;
                if b == right.len() || (a < left.len() && !compare(&left[a], &right[b]).is_gt()) {
                    scratch.push(left[a]);
                    a += 1;
                } else {
                    scratch.push(right[b]);
                    b += 1;
                }
            }
        }
        std::mem::swap(items, &mut scratch);
        width = width.saturating_mul(2);
    }
    Ok(())
}

pub(super) fn sort(
    plan: &SortPlan,
    fs: &FileSystem,
    cwd: &Path,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    if let Some(construct) = &plan.refusal {
        return Err(unsupported(construct.clone()));
    }
    let operand = plan.paths.first().map(String::as_str).unwrap_or("-");
    let bytes = match read_input(fs, cwd, Some(operand), input)? {
        Ok(bytes) => bytes,
        Err(failure) => return Ok(operand_failure("sort", operand, failure, cwd)),
    };
    let mut lines = Vec::new();
    for line in byte_records(&bytes) {
        check_cancellation(cancel_reason)?;
        lines.push((line, plan.numeric.then(|| DecimalKey::new(line))));
    }
    let compare = |left: &(&[u8], Option<DecimalKey<'_>>),
                   right: &(&[u8], Option<DecimalKey<'_>>)| {
        match (left.1, right.1) {
            (Some(left), Some(right)) => left.cmp(right),
            _ => left.0.cmp(right.0),
        }
    };
    sort_with_stop(&mut lines, |left, right| {
        let mut order = compare(left, right);
        if plan.numeric && !plan.unique {
            order = order.then_with(|| left.0.cmp(right.0));
        }
        if plan.reverse {
            order.reverse()
        } else {
            order
        }
    }, cancel_reason)?;
    let mut out = Vec::new();
    let mut previous = None;
    for row in lines {
        check_cancellation(cancel_reason)?;
        if plan.unique && previous.as_ref().is_some_and(|p| compare(p, &row).is_eq()) {
            continue;
        }
        previous = Some(row);
        out.extend_from_slice(row.0);
        out.push(b'\n');
    }
    Ok(output(out, 0, cwd))
}

pub(super) fn uniq(
    plan: &UniqPlan,
    fs: &FileSystem,
    cwd: &Path,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    if let Some(construct) = &plan.refusal {
        return Err(unsupported(construct.clone()));
    }
    let operand = plan.paths.first().map(String::as_str).unwrap_or("-");
    let bytes = match read_input(fs, cwd, Some(operand), input)? {
        Ok(bytes) => bytes,
        Err(OperandFailure::IsDirectory) => {
            return Ok(output_with_stderr(
                format!("uniq: error reading '{operand}'\n").into_bytes(),
                1,
                cwd,
            ));
        }
        Err(failure) => return Ok(operand_failure("uniq", operand, failure, cwd)),
    };
    let mut out = Vec::new();
    let mut lines = byte_records(&bytes).peekable();
    while let Some(line) = lines.next() {
        check_cancellation(cancel_reason)?;
        let mut count = 1;
        while lines.next_if(|next| *next == line).is_some() {
            check_cancellation(cancel_reason)?;
            count += 1;
        }
        if plan.count {
            out.extend_from_slice(format!("{count:>7} ").as_bytes());
        }
        out.extend_from_slice(line);
        out.push(b'\n');
    }
    Ok(output(out, 0, cwd))
}

// ---------------------------------------------------------------------------
// C40 â€” diff
// ---------------------------------------------------------------------------

/// A refusal whose `construct` field stays `None`.
///
/// CD's observed contract splits its rejections two ways: structural refusals
/// (`cut with multiple files`) and `tee`/`wc` flag rejections carry a construct
/// through the shared rejector, while `diff`/`cut`/`tr` unknown-flag and
/// bad-class refusals carry `construct = None`. Both are `UnsupportedConstruct`;
/// only the construct field differs, and that difference is itself asserted.
pub(super) fn unsupported_plain(message: String) -> FlintError {
    FlintError::new(ErrorCode::UnsupportedConstruct, message)
}
fn runtime_error(message: &str) -> FlintError {
    FlintError::new(ErrorCode::ExecutionFailed, message.to_string())
}

pub(super) fn open_failure(resolved: &Path, io_message: &str) -> FlintError {
    FlintError::new(
        ErrorCode::ExecutionFailed,
        format!("Flint could not open {}: {io_message}", resolved.display()),
    )
}

pub(super) fn diff_unknown_flag(flag: &str) -> FlintError {
    unsupported_plain(format!(
        "diff supports normal, unified, brief and recursive comparison; got {flag}"
    ))
}
pub(super) fn diff_label_missing() -> FlintError {
    runtime_error("diff: --label requires a value")
}

/// CD's builtin line cap for `diff` inputs.
const DIFF_LINE_CAP: usize = 20_000;
/// Unified-diff context width.
///
/// Every observed CD case has at most three lines per side, so the reference
/// bank cannot distinguish a context width â€” 3 is the GNU default and is used
/// here. This is the one diff parameter the executed evidence does not pin.
const DIFF_CONTEXT: usize = 3;

pub(crate) fn diff_files(
    plan: &DiffPlan,
    filesystem: &FileSystem,
    cwd: &Path,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    let [left, right] = plan.operands.as_slice() else {
        return Ok(output_with_stderr(
            b"diff: expected exactly two files\n".to_vec(),
            2,
            cwd,
        ));
    };
    let left_label = plan.labels.first().unwrap_or(left);
    let right_label = plan.labels.get(1).unwrap_or(right);
    let mut values = Vec::with_capacity(2);
    for operand in [left, right] {
        match read_input(filesystem, cwd, Some(operand), input)? {
            Ok(bytes) => values.push(bytes),
            Err(failure) => {
                let diagnostic = format!("diff: {operand}: {}\n", failure.reason());
                return Ok(output_with_stderr(diagnostic.into_bytes(), 2, cwd));
            }
        }
    }
    let left = &values[0];
    let right = &values[1];
    let stdout = if plan.mode == DiffMode::Brief {
        if left == right {
            Vec::new()
        } else {
            format!("Files {left_label} and {right_label} differ\n").into_bytes()
        }
    } else if left.contains(&0) || right.contains(&0) {
        if left == right {
            Vec::new()
        } else {
            format!("Binary files {left_label} and {right_label} differ\n").into_bytes()
        }
    } else {
        render_diff(left, right, left_label, right_label, plan.mode, cancel_reason)?
    };
    Ok(output(stdout, i32::from(left != right), cwd))
}

fn diff_lines<'a>(bytes: &'a [u8], cancel_reason: Option<&std::sync::atomic::AtomicU8>) -> Result<Vec<&'a [u8]>, FlintError> {
    let mut lines = Vec::new();
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        check_cancellation(cancel_reason)?;
        lines.push(line);
    }
    if lines.len() > DIFF_LINE_CAP {
        return Err(runtime_error(
            "diff inputs exceed the 20000-line builtin cap",
        ));
    }
    Ok(lines)
}

enum Edit {
    Equal(usize),
    Delete(usize),
    Insert(usize),
}

/// Longest-common-subsequence edit script over line slices.
///
/// Common prefix and suffix are trimmed first, which keeps the dynamic-program
/// table small for the realistic case. Beyond `CELL_BUDGET` the remaining
/// middle is emitted as one delete-all/insert-all block: correct output, but
/// not minimal. That degradation is deliberate and bounded rather than an
/// unbounded table or a silently wrong script.
fn lcs_edits(a: &[&[u8]], b: &[&[u8]], offset: usize, cancel_reason: Option<&std::sync::atomic::AtomicU8>) -> Result<Vec<Edit>, FlintError> {
    const CELL_BUDGET: usize = 4_000_000;
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 || n.saturating_mul(m) > CELL_BUDGET {
        let mut out = Vec::new();
        out.extend((0..n).map(|i| Edit::Delete(offset + i)));
        out.extend((0..m).map(|j| Edit::Insert(offset + j)));
        return Ok(out);
    }
    let mut table = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        check_cancellation(cancel_reason)?;
        for j in (0..m).rev() {
            table[i][j] = if a[i] == b[j] {
                table[i + 1][j + 1] + 1
            } else {
                table[i][j + 1].max(table[i + 1][j])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        check_cancellation(cancel_reason)?;
        if a[i] == b[j] {
            out.push(Edit::Equal(offset + i));
            i += 1;
            j += 1;
        } else if table[i + 1][j] >= table[i][j + 1] {
            out.push(Edit::Delete(offset + i));
            i += 1;
        } else {
            out.push(Edit::Insert(offset + j));
            j += 1;
        }
    }
    out.extend((i..n).map(|k| Edit::Delete(offset + k)));
    out.extend((j..m).map(|k| Edit::Insert(offset + k)));
    Ok(out)
}

fn line_edits(a: &[&[u8]], b: &[&[u8]], cancel_reason: Option<&std::sync::atomic::AtomicU8>) -> Result<Vec<Edit>, FlintError> {
    check_cancellation(cancel_reason)?;
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        check_cancellation(cancel_reason)?;
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        check_cancellation(cancel_reason)?;
        suffix += 1;
    }
    let mut edits: Vec<Edit> = (0..prefix).map(Edit::Equal).collect();
    edits.extend(lcs_edits(
        &a[prefix..a.len() - suffix],
        &b[prefix..b.len() - suffix],
        prefix,
        cancel_reason,
    )?);
    edits.extend((0..suffix).map(|k| Edit::Equal(a.len() - suffix + k)));
    Ok(edits)
}

fn render_diff(
    left: &[u8],
    right: &[u8],
    left_label: &str,
    right_label: &str,
    mode: DiffMode,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<Vec<u8>, FlintError> {
    let left = diff_lines(left, cancel_reason)?;
    let right = diff_lines(right, cancel_reason)?;
    let edits = line_edits(&left, &right, cancel_reason)?;
    if edits.iter().all(|edit| matches!(edit, Edit::Equal(..))) {
        return Ok(Vec::new());
    }
    if mode == DiffMode::Normal {
        return normal_diff(&left, &right, &edits, cancel_reason);
    }
    // Group change runs, merging runs separated by no more than 2*CONTEXT
    // equal lines so their expanded context windows stay disjoint.
    let total = edits.len();
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < total {
        check_cancellation(cancel_reason)?;
        if matches!(edits[i], Edit::Equal(..)) {
            i += 1;
            continue;
        }
        let mut end = i;
        loop {
            while end < total && !matches!(edits[end], Edit::Equal(..)) {
                check_cancellation(cancel_reason)?;
                end += 1;
            }
            let mut look = end;
            while look < total && matches!(edits[look], Edit::Equal(..)) {
                check_cancellation(cancel_reason)?;
                look += 1;
            }
            if look < total && look - end <= 2 * DIFF_CONTEXT {
                end = look;
                continue;
            }
            break;
        }
        groups.push((i, end));
        i = end;
    }
    let mut out = format!("--- {left_label}\n+++ {right_label}\n").into_bytes();
    for (start, end) in groups {
        check_cancellation(cancel_reason)?;
        let from = start.saturating_sub(DIFF_CONTEXT);
        let to = (end + DIFF_CONTEXT).min(total);
        let mut left_before = 0usize;
        let mut right_before = 0usize;
        let mut left_count = 0usize;
        let mut right_count = 0usize;
        for edit in &edits[..from] {
            check_cancellation(cancel_reason)?;
            match edit {
                // An equal line advances BOTH sides' line numbers. Counting it
                // for the left side only corrupts every hunk after the first.
                Edit::Equal(..) => {
                    left_before += 1;
                    right_before += 1;
                }
                Edit::Delete(_) => left_before += 1,
                Edit::Insert(_) => right_before += 1,
            }
        }
        for edit in &edits[from..to] {
            check_cancellation(cancel_reason)?;
            match edit {
                Edit::Equal(..) => {
                    left_count += 1;
                    right_count += 1;
                }
                Edit::Delete(_) => left_count += 1,
                Edit::Insert(_) => right_count += 1,
            }
        }
        let header = |before: usize, count: usize| {
            if count == 0 {
                format!("{before},0")
            } else if count == 1 {
                format!("{}", before + 1)
            } else {
                format!("{},{}", before + 1, count)
            }
        };
        out.extend_from_slice(
            format!(
                "@@ -{} +{} @@\n",
                header(left_before, left_count),
                header(right_before, right_count)
            )
            .as_bytes(),
        );
        for edit in &edits[from..to] {
            check_cancellation(cancel_reason)?;
            match edit {
                Edit::Equal(l) => emit_diff_line(&mut out, b" ", left[*l]),
                Edit::Delete(l) => emit_diff_line(&mut out, b"-", left[*l]),
                Edit::Insert(r) => emit_diff_line(&mut out, b"+", right[*r]),
            }
        }
    }
    Ok(out)
}

fn emit_diff_line(out: &mut Vec<u8>, prefix: &[u8], line: &[u8]) {
    out.extend_from_slice(prefix);
    out.extend_from_slice(line);
    if !line.ends_with(b"\n") {
        out.extend_from_slice(b"\n\\ No newline at end of file\n");
    }
}

fn normal_diff(left: &[&[u8]], right: &[&[u8]], edits: &[Edit], cancel_reason: Option<&std::sync::atomic::AtomicU8>) -> Result<Vec<u8>, FlintError> {
    let range = |start: usize, end: usize| match end - start {
        0 => start.to_string(),
        1 => (start + 1).to_string(),
        _ => format!("{},{}", start + 1, end),
    };
    let mut output = Vec::new();
    let (mut l, mut r, mut index) = (0, 0, 0);
    while index < edits.len() {
        check_cancellation(cancel_reason)?;
        if matches!(edits[index], Edit::Equal(..)) {
            l += 1;
            r += 1;
            index += 1;
            continue;
        }
        let (left_start, right_start) = (l, r);
        while let Some(edit) = edits.get(index) {
            check_cancellation(cancel_reason)?;
            match edit {
                Edit::Equal(..) => break,
                Edit::Delete(_) => l += 1,
                Edit::Insert(_) => r += 1,
            }
            index += 1;
        }
        let opcode = if left_start == l {
            'a'
        } else if right_start == r {
            'd'
        } else {
            'c'
        };
        output.extend_from_slice(
            format!(
                "{}{opcode}{}\n",
                range(left_start, l),
                range(right_start, r)
            )
            .as_bytes(),
        );
        for line in &left[left_start..l] {
            check_cancellation(cancel_reason)?;
            emit_diff_line(&mut output, b"< ", line);
        }
        if opcode == 'c' {
            output.extend_from_slice(b"---\n");
        }
        for line in &right[right_start..r] {
            check_cancellation(cancel_reason)?;
            emit_diff_line(&mut output, b"> ", line);
        }
    }
    Ok(output)
}

// ---------------------------------------------------------------------------
// C41 â€” cut
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FieldRange {
    pub start: usize,
    pub end: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CutPlan {
    pub delimiter: Option<String>,
    pub fields: Option<Vec<FieldRange>>,
    pub chars: Option<Vec<FieldRange>>,
    pub suppress: bool,
    pub paths: Vec<String>,
}

fn parse_field_list(spec: &str) -> Result<Vec<FieldRange>, FlintError> {
    let mut ranges = Vec::new();
    for part in spec.split(',') {
        if part.is_empty() {
            return Err(runtime_error("cut: invalid field value"));
        }
        let (head, tail) = match part.split_once('-') {
            Some((head, tail)) => (head, Some(tail)),
            None => (part, None),
        };
        let start: usize = if head.is_empty() && tail.is_some() {
            1
        } else {
            head.parse()
                .map_err(|_| runtime_error("cut: invalid field value"))?
        };
        if start == 0 {
            return Err(runtime_error("cut: invalid field value: 0"));
        }
        // `None` means open-ended (`N-`). A bare `N` selects exactly field N,
        // so it carries an explicit end; conflating the two made `-f1,3`
        // return every field.
        let end = match tail {
            None => Some(start),
            Some("") => None,
            Some(rest) => Some(
                rest.parse::<usize>()
                    .map_err(|_| runtime_error("cut: invalid field value"))?,
            ),
        };
        ranges.push(FieldRange { start, end });
    }
    Ok(ranges)
}

pub(super) fn parse_cut(args: &[String]) -> Result<CutPlan, FlintError> {
    let mut delimiter = None;
    let mut fields = None;
    let mut chars = None;
    let mut suppress = false;
    let mut paths = Vec::new();
    let mut operands_only = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if operands_only {
            paths.push(arg.to_string());
            i += 1;
            continue;
        }
        // Attached values (`-d:`, `-f1,2`) and detached values (`-d :`) are
        // both accepted, matching the observed CD grammar.
        let (flag, attached) = if arg.starts_with("--") {
            (arg, None)
        } else if matches!(arg.as_bytes().get(1), Some(b'd' | b'f' | b'c'))
            && arg.starts_with('-')
            && arg.len() > 2
        {
            (&arg[..2], Some(&arg[2..]))
        } else {
            (arg, None)
        };
        match flag {
            "--" => operands_only = true,
            "-s" | "--only-delimited" => suppress = true,
            "-d" | "--delimiter" => {
                let value = match attached {
                    Some(value) => value.to_string(),
                    None => {
                        i += 1;
                        args.get(i)
                            .cloned()
                            .ok_or_else(|| runtime_error("cut: -d requires a value"))?
                    }
                };
                delimiter = Some(value);
            }
            "-f" | "--fields" => {
                let value = match attached {
                    Some(value) => value.to_string(),
                    None => {
                        i += 1;
                        args.get(i)
                            .cloned()
                            .ok_or_else(|| runtime_error("cut: -f requires a value"))?
                    }
                };
                fields = Some(parse_field_list(&value)?);
            }
            "-c" | "--characters" => {
                let value = match attached {
                    Some(value) => value.to_string(),
                    None => {
                        i += 1;
                        args.get(i)
                            .cloned()
                            .ok_or_else(|| runtime_error("cut: -c requires a value"))?
                    }
                };
                chars = Some(parse_field_list(&value)?);
            }
            other if other.starts_with('-') && other != "-" => {
                return Err(unsupported_plain(format!(
                    "cut supports -d -f -c -s; got {other}"
                )));
            }
            _ => paths.push(arg.to_string()),
        }
        i += 1;
    }
    if paths.len() > 1 {
        return Err(unsupported("cut with multiple files".to_string()));
    }
    Ok(CutPlan {
        delimiter,
        fields,
        chars,
        suppress,
        paths,
    })
}

fn in_ranges(ranges: &[FieldRange], position: usize) -> bool {
    ranges
        .iter()
        .any(|range| position >= range.start && range.end.is_none_or(|end| position <= end))
}

/// Convert only typed operand failures into the command diagnostic channel.
fn operand_io_diagnostic(error: &FlintError) -> Option<&'static str> {
    if error.code != ErrorCode::ExecutionFailed || !error.partial_mutations.is_empty() {
        return None;
    }
    match error.io_failure? {
        flint_core::IoFailure::NotFound => Some("No such file or directory"),
        flint_core::IoFailure::NotADirectory => Some("Not a directory"),
        flint_core::IoFailure::IsDirectory => Some("Is a directory"),
        _ => None,
    }
}

pub(super) fn cut(
    plan: &CutPlan,
    fs: &FileSystem,
    cwd: &Path,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    let operand = plan.paths.first().map(String::as_str).unwrap_or("-");
    let input = match read_input(fs, cwd, Some(operand), input)? {
        Ok(bytes) => bytes,
        Err(failure) => {
            return Ok(output_with_stderr(
                format!("cut: {operand}: {}\n", failure.reason()).into_bytes(),
                1,
                cwd,
            ));
        }
    };
    let delimiter = plan.delimiter.as_deref().unwrap_or("\t").as_bytes();
    let mut out = Vec::new();
    for line in byte_records(&input) {
        check_cancellation(cancel_reason)?;
        if let Some(ranges) = &plan.chars {
            out.extend(
                line.iter()
                    .enumerate()
                    .filter_map(|(index, &byte)| in_ranges(ranges, index + 1).then_some(byte)),
            );
        } else if let Some(ranges) = &plan.fields {
            if delimiter.is_empty() {
                return Ok(output_with_stderr(
                    b"cut: delimiter must not be empty\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            let mut fields = Vec::new();
            let mut cursor = 0;
            while let Some(relative) = line[cursor..]
                .windows(delimiter.len())
                .position(|bytes| bytes == delimiter)
            {
                let end = cursor + relative;
                fields.push(&line[cursor..end]);
                cursor = end + delimiter.len();
            }
            if fields.is_empty() {
                if !plan.suppress {
                    out.extend_from_slice(line);
                    out.push(b'\n');
                }
                continue;
            }
            fields.push(&line[cursor..]);
            let mut first = true;
            for (index, field) in fields.into_iter().enumerate() {
                if in_ranges(ranges, index + 1) {
                    if !first {
                        out.extend_from_slice(delimiter);
                    }
                    out.extend_from_slice(field);
                    first = false;
                }
            }
        } else {
            return Ok(output_with_stderr(
                b"cut: you must specify a list of fields (-f) or characters (-c)\n".to_vec(),
                1,
                cwd,
            ));
        }
        out.push(b'\n');
    }
    Ok(output(out, 0, cwd))
}

// ---------------------------------------------------------------------------
// C41 â€” tr
// ---------------------------------------------------------------------------

/// A parsed character set is byte-oriented, like GNU tr in the C locale.
/// In particular a complement is over 0..=255, not over Unicode scalar values.
fn expand_tr_set(raw: &str) -> Result<Vec<u8>, FlintError> {
    fn atom(bytes: &[u8], i: &mut usize) -> u8 {
        let ch = bytes[*i];
        *i += 1;
        if ch != b'\\' || *i == bytes.len() {
            return ch;
        }
        let ch = bytes[*i];
        *i += 1;
        if (b'0'..=b'7').contains(&ch) {
            let mut value = u16::from(ch - b'0');
            for _ in 0..2 {
                if *i == bytes.len() || !(b'0'..=b'7').contains(&bytes[*i]) {
                    break;
                }
                let next = value * 8 + u16::from(bytes[*i] - b'0');
                if next > 255 {
                    break;
                }
                value = next;
                *i += 1;
            }
            return value as u8;
        }
        match ch {
            b'a' => 7,
            b'b' => 8,
            b'f' => 12,
            b'n' => 10,
            b'r' => 13,
            b't' => 9,
            b'v' => 11,
            other => other,
        }
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"[:") {
            if let Some(close) = bytes[i + 2..].windows(2).position(|w| w == b":]") {
                let end = i + 2 + close;
                let name = &raw[i + 2..end];
                let members: Vec<u8> = match name {
                    "upper" => (b'A'..=b'Z').collect(),
                    "lower" => (b'a'..=b'z').collect(),
                    "digit" => (b'0'..=b'9').collect(),
                    "alpha" => (b'A'..=b'Z').chain(b'a'..=b'z').collect(),
                    "alnum" => (b'0'..=b'9')
                        .chain(b'A'..=b'Z')
                        .chain(b'a'..=b'z')
                        .collect(),
                    "space" => vec![9, 10, 11, 12, 13, 32],
                    "print" => (32..=126).collect(),
                    other => {
                        return Err(unsupported_plain(format!(
                            "tr does not support the [:{other}:] class"
                        )))
                    }
                };
                out.extend(members);
                i = end + 2;
                continue;
            }
        }
        let first = atom(bytes, &mut i);
        if i + 1 < bytes.len() && bytes[i] == b'-' {
            let mut end = i + 1;
            let last = atom(bytes, &mut end);
            if first <= last {
                out.extend(first..=last);
                i = end;
                continue;
            }
        }
        out.push(first);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrPlan {
    delete: bool,
    from: Option<Vec<u8>>,
    to: Option<Vec<u8>>,
}

/// The same interpretation is used by the non-executing census and dispatch.
/// Unknown flags and character classes are refused here, not later at runtime.
pub(super) fn parse_tr(args: &[String]) -> Result<TrPlan, FlintError> {
    let mut delete = false;
    let mut complement = false;
    let mut operands_only = false;
    let mut sets = Vec::new();
    for arg in args {
        if operands_only {
            sets.push(arg.as_str());
            continue;
        }
        match arg.as_str() {
            "--" => operands_only = true,
            "--delete" => delete = true,
            "--complement" => complement = true,
            a if a.starts_with('-') && a.len() > 1 => {
                if !a[1..].chars().all(|c| matches!(c, 'c' | 'C' | 'd')) {
                    return Err(unsupported_plain(format!(
                        "tr supports SET1 SET2, -d and -c; got {arg}"
                    )));
                }
                delete |= a.contains('d');
                complement |= a.contains('c') || a.contains('C');
            }
            _ => sets.push(arg.as_str()),
        }
    }
    // Missing operands retain their existing command-level failure. Interpret
    // every supplied, used set here so a runtime parser cannot disagree.
    let mut from = sets.first().map(|s| expand_tr_set(s)).transpose()?;
    if complement {
        if let Some(set) = &mut from {
            let mut present = [false; 256];
            for &b in set.iter() {
                present[b as usize] = true;
            }
            *set = (0..=255u8).filter(|&b| !present[b as usize]).collect();
        }
    }
    let to = if delete {
        None
    } else {
        sets.get(1).map(|s| expand_tr_set(s)).transpose()?
    };
    Ok(TrPlan { delete, from, to })
}

pub(super) fn tr(
    plan: &TrPlan,
    _fs: &FileSystem,
    cwd: &Path,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    let Some(from) = &plan.from else {
        return Ok(output_with_stderr(
            b"tr: missing operand\n".to_vec(),
            1,
            cwd,
        ));
    };
    if plan.delete {
        let mut present = [false; 256];
        for &byte in from {
            present[byte as usize] = true;
        }
        let mut out = Vec::new();
        for chunk in input.chunks(64 * 1024) {
            check_cancellation(cancel_reason)?;
            out.extend(chunk.iter().copied().filter(|&byte| !present[byte as usize]));
        }
        return Ok(output(out, 0, cwd));
    }
    let Some(to) = &plan.to else {
        return Ok(output_with_stderr(
            b"tr: missing operand\n".to_vec(),
            1,
            cwd,
        ));
    };
    let Some(&padding) = to.last() else {
        return Ok(output_with_stderr(
            b"tr: when not truncating set1, string2 must be non-empty\n".to_vec(),
            1,
            cwd,
        ));
    };
    let mut translation = std::array::from_fn::<_, 256, _>(|byte| byte as u8);
    for (index, &byte) in from.iter().enumerate() {
        translation[byte as usize] = to.get(index).copied().unwrap_or(padding);
    }
    let mut out = Vec::with_capacity(input.len());
    for chunk in input.chunks(64 * 1024) {
        check_cancellation(cancel_reason)?;
        out.extend(chunk.iter().map(|&byte| translation[byte as usize]));
    }
    Ok(output(out, 0, cwd))
}

// ---------------------------------------------------------------------------
// C41 â€” tee
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TeePlan {
    pub append: bool,
    pub paths: Vec<String>,
}

pub(super) fn parse_tee(args: &[String]) -> Result<TeePlan, FlintError> {
    let mut append = false;
    let mut paths = Vec::new();
    let mut operands_only = false;
    for arg in args {
        if operands_only {
            paths.push(arg.clone());
            continue;
        }
        match arg.as_str() {
            "--" => operands_only = true,
            "-a" | "--append" => append = true,
            // tee's flag rejection carries a construct through the shared
            // rejector, unlike cut/tr/diff whose flag refusals carry none.
            other if other.starts_with('-') && other != "-" => {
                return Err(bad_flag("tee", other, "-a --append"));
            }
            _ => paths.push(arg.clone()),
        }
    }
    Ok(TeePlan { append, paths })
}

pub(super) fn tee(
    plan: &TeePlan,
    fs: &FileSystem,
    cwd: &Path,
    input: &[u8],
) -> Result<BuiltinOutput, FlintError> {
    let mut result = output(input.to_vec(), 0, cwd);
    for path in &plan.paths {
        match fs.write(cwd, Path::new(path), input, plan.append) {
            Ok(written) => result.mutations.push(written),
            Err(error) => match operand_io_diagnostic(&error) {
                Some(message) => {
                    result.code = 1;
                    result
                        .stderr
                        .extend_from_slice(format!("tee: {path}: {message}\n").as_bytes());
                }
                None => {
                    result
                        .mutations
                        .extend(error.partial_mutations.iter().cloned());
                    let cleanup_complete = result.mutations.is_empty();
                    return Err(error
                        .partial_mutations(result.mutations)
                        .cleanup(cleanup_complete));
                }
            },
        }
    }
    Ok(result)
}

#[cfg(test)]
mod text_native_work_stop_tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU8, Ordering};

    #[test]
    fn chunked_wc_preserves_whole_buffer_unicode_whitespace_semantics() {
        for offset in 0..4 {
            let mut bytes = vec![b'a'; 64 * 1024 - offset];
            bytes.extend_from_slice("\u{2003}\u{2001}second\n".as_bytes());
            bytes.extend(std::iter::repeat_n(0x80, 64 * 1024 + 8));
            bytes.extend_from_slice(b"\nthird");
            let words = String::from_utf8_lossy(&bytes).split_whitespace().count() as u64;
            assert_eq!(count_wc(&bytes, [true; 3], Some(&AtomicU8::new(0))).unwrap(),
                       [2, words, bytes.len() as u64]);
            assert_eq!(count_wc(&bytes, [false, false, true], None).unwrap(), [0, 0, bytes.len() as u64]);
        }
    }

    #[test]
    fn chunked_sort_is_stable_and_stops_during_comparison_work() {
        let source: Vec<_> = (0..5_000).map(|i| ((i * 13) % 61, i)).collect();
        let mut expected = source.clone();
        expected.sort_by_key(|p| p.0);
        let mut actual = source.clone();
        let reason = AtomicU8::new(0);
        sort_with_stop(&mut actual, |a,b| a.0.cmp(&b.0), Some(&reason)).unwrap();
        assert_eq!(actual, expected);
        let mut interrupted = source;
        let comparisons = Cell::new(0);
        let result = sort_with_stop(&mut interrupted, |a,b| {
            comparisons.set(comparisons.get() + 1);
            if comparisons.get() == 300 { reason.store(1, Ordering::Release); }
            a.0.cmp(&b.0)
        }, Some(&reason));
        assert_eq!(result.unwrap_err().code, ErrorCode::Cancelled);
    }
}
