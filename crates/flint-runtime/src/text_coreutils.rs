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
    let (order, paths) = sort_keys::Options::parse(args).map_err(unsupported)?;
    Ok(SortPlan { order, paths })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UniqPlan {
    pub count: bool,
    pub paths: Vec<String>,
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
    Ok(UniqPlan { count, paths })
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

pub(super) fn read_input_interruptible(
    fs: &FileSystem,
    cwd: &Path,
    path: Option<&str>,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<Result<Vec<u8>, OperandFailure>, FlintError> {
    check_cancellation(cancel_reason)?;
    match path {
        None | Some("-" | "/dev/stdin") => return Ok(Ok(input.to_vec())),
        Some("/dev/null") => return Ok(Ok(Vec::new())),
        _ => {}
    }
    let path = path.expect("non-pseudo input path");
    let meta = match fs.metadata(cwd, Path::new(path)) {
        Ok(metadata) => metadata,
        Err(error) if error.io_failure == Some(IoFailure::NotFound) => {
            return Ok(Err(OperandFailure::Missing))
        }
        Err(error) if error.io_failure == Some(IoFailure::PermissionDenied) => {
            return Ok(Err(OperandFailure::PermissionDenied))
        }
        Err(error) if error.io_failure == Some(IoFailure::NotADirectory) => {
            return Ok(Err(OperandFailure::NotADirectory))
        }
        Err(error) => return Err(error),
    };
    if meta.is_dir() {
        return Ok(Err(OperandFailure::IsDirectory));
    }
    match fs.read_interruptible(cwd, Path::new(path), None, cancel_reason) {
        Ok(bytes) => Ok(Ok(bytes)),
        Err(error) if error.io_failure.is_some() => {
            Ok(Err(OperandFailure::Unreadable(error.message)))
        }
        Err(error) => Err(error),
    }
}
// Locate a line boundary without a file-sized buffer or a per-line index.
// A final LF ends a record and does not introduce an empty trailing record.
fn selected_bytes(
    reader: &mut (impl std::io::Read + std::io::Seek),
    head: bool,
    plan: &HeadTailPlan,
    budget: usize,
    cancel: Option<&std::sync::atomic::AtomicU8>,
) -> Result<Vec<u8>, FlintError> {
    use std::io::SeekFrom;
    let io_error = |e: std::io::Error| {
        FlintError::new(ErrorCode::ExecutionFailed, e.to_string())
            .with_io_failure(IoFailure::from(e.kind()))
    };
    let len = reader.seek(SeekFrom::End(0)).map_err(io_error)?;
    let (mut count, reverse) = match plan.count {
        SliceCount::Take(n) => (n, !head),
        SliceCount::From(n) => (n, false),
        SliceCount::ExceptLast(n) => (n, true),
    };
    let mut block = [0u8; 8192];
    let mut pos = if reverse { len } else { 0 };
    if plan.bytes_mode {
        pos = if reverse {
            len.saturating_sub(count as u64)
        } else {
            len.min(count as u64)
        };
    } else {
        while count > 0 {
            check_cancellation(cancel)?;
            let available = if reverse { pos } else { len - pos };
            let size = available.min(block.len() as u64) as usize;
            if size == 0 {
                break;
            }
            let start = if reverse { pos - size as u64 } else { pos };
            reader.seek(SeekFrom::Start(start)).map_err(io_error)?;
            reader.read_exact(&mut block[..size]).map_err(io_error)?;
            for i in 0..size {
                let index = if reverse { size - 1 - i } else { i };
                if reverse {
                    pos -= 1;
                } else {
                    pos += 1;
                }
                if block[index] == b'\n' && (!reverse || pos + 1 != len) {
                    count -= 1;
                    if count == 0 {
                        if reverse {
                            pos += 1;
                        }
                        break;
                    }
                }
            }
        }
    }
    let (start, mut remaining) = if head { (0, pos) } else { (pos, len - pos) };
    if remaining > budget as u64 {
        return Err(FlintError::new(
            ErrorCode::OutputLimitExceeded,
            "combined output limit exceeded",
        ));
    }
    reader.seek(SeekFrom::Start(start)).map_err(io_error)?;
    let mut out = Vec::new();
    while remaining > 0 {
        check_cancellation(cancel)?;
        let n = remaining.min(block.len() as u64) as usize;
        reader.read_exact(&mut block[..n]).map_err(io_error)?;
        out.extend_from_slice(&block[..n]);
        remaining -= n as u64;
    }
    Ok(out)
}

pub(super) fn head_tail(
    name: &str,
    plan: &HeadTailPlan,
    fs: &FileSystem,
    cwd: &Path,
    mut input: &[u8],
    stdin_is_file: bool,
    output_budget: u64,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    let head = name == "head";
    if !head && plan.count == SliceCount::Take(0) {
        return Ok(output(Vec::new(), 0, cwd));
    }
    let paths: Vec<&str> = if plan.paths.is_empty() {
        vec!["-"]
    } else {
        plan.paths.iter().map(String::as_str).collect()
    };
    let headers = paths.len() > 1;
    let mut result = output(Vec::new(), 0, cwd);
    let mut printed = false;
    let limit = usize::try_from(output_budget).unwrap_or(usize::MAX);
    for operand in paths {
        check_cancellation(cancel_reason)?;
        let remaining = limit.saturating_sub(result.stdout.len());
        let selected = match operand {
            "-" | "/dev/stdin" => {
                let bytes = selected_bytes(
                    &mut std::io::Cursor::new(input),
                    head,
                    plan,
                    remaining,
                    cancel_reason,
                )?;
                input = if head
                    && matches!(plan.count, SliceCount::Take(_))
                    && (stdin_is_file || plan.bytes_mode)
                {
                    &input[bytes.len()..]
                } else {
                    &[]
                };
                Ok(bytes)
            }
            "/dev/null" => Ok(Vec::new()),
            _ => fs
                .open_operand(cwd, Path::new(operand))
                .and_then(|file| match file {
                    Some(mut file) => {
                        selected_bytes(&mut file, head, plan, remaining, cancel_reason)
                    }
                    None => Ok(Vec::new()),
                }),
        };
        let read = match selected {
            Ok(bytes) => Ok(bytes),
            Err(e) => match e.io_failure {
                Some(IoFailure::NotFound) => Err(OperandFailure::Missing),
                Some(IoFailure::PermissionDenied) => Err(OperandFailure::PermissionDenied),
                Some(IoFailure::NotADirectory) => Err(OperandFailure::NotADirectory),
                Some(IoFailure::IsDirectory) if head && plan.count == SliceCount::Take(0) => {
                    Ok(Vec::new())
                }
                Some(IoFailure::IsDirectory) => Err(OperandFailure::IsDirectory),
                Some(_) => Err(OperandFailure::Unreadable(e.message)),
                None => return Err(e),
            },
        };
        if headers
            && matches!(
                &read,
                Ok(_) | Err(OperandFailure::IsDirectory | OperandFailure::Unreadable(_))
            )
        {
            if printed {
                result.stdout.push(b'\n');
            }
            let label = if operand == "-" {
                "standard input"
            } else {
                operand
            };
            result
                .stdout
                .extend_from_slice(format!("==> {label} <==\n").as_bytes());
            printed = true;
        }
        match read {
            Ok(bytes) => result.stdout.extend(bytes),
            Err(failure) => {
                result.code = 1;
                result
                    .stderr
                    .extend(operand_failure(name, operand, failure, cwd).stderr);
            }
        }
        if result.stdout.len().saturating_add(result.stderr.len()) > limit {
            return Err(FlintError::new(
                ErrorCode::OutputLimitExceeded,
                "combined output limit exceeded",
            ));
        }
    }
    Ok(result)
}

/// Count bounded spans without splitting a valid Unicode whitespace character.
fn count_wc(
    bytes: &[u8],
    flags: [bool; 3],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<[u64; 3], FlintError> {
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
        if flags[0] {
            lines += span.iter().filter(|&&b| b == b'\n').count() as u64;
        }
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
    output_budget: u64,
) -> Result<BuiltinOutput, FlintError> {
    let paths: Vec<&str> = if plan.paths.is_empty() {
        vec!["-"]
    } else {
        plan.paths.iter().map(String::as_str).collect()
    };
    let mut buffers = Vec::new();
    let mut stderr = Vec::new();
    let mut code = 0;
    let mut stdin_used = false;
    let order = plan.order;
    for operand in paths {
        check_cancellation(cancel_reason)?;
        let is_stdin = matches!(operand, "-" | "/dev/stdin");
        let operand_input = if is_stdin && std::mem::replace(&mut stdin_used, true) {
            &[][..]
        } else if is_stdin {
            input
        } else {
            &[][..]
        };
        let bytes =
            match read_input_interruptible(fs, cwd, Some(operand), operand_input, cancel_reason)? {
                Ok(bytes) => bytes,
                Err(failure) => {
                    let failed = operand_failure("sort", operand, failure, cwd);
                    code = 2;
                    stderr.extend(failed.stderr);
                    continue;
                }
            };
        buffers.push(bytes);
    }
    if code != 0 {
        let mut result = output(Vec::new(), code, cwd);
        result.stderr = stderr;
        return Ok(result);
    }
    let mut rows = Vec::new();
    for bytes in &buffers {
        for line in byte_records(bytes) {
            check_cancellation(cancel_reason)?;
            rows.push(order.record(line));
        }
    }
    sort_with_stop(&mut rows, |a, b| order.cmp(a, b), cancel_reason)?;
    let mut out = Vec::new();
    let mut previous = None;
    for row in rows {
        check_cancellation(cancel_reason)?;
        if order.unique
            && previous
                .as_ref()
                .is_some_and(|p| order.value_cmp(p, &row).is_eq())
        {
            continue;
        }
        previous = Some(row);
        let additional = row.line.len().saturating_add(1) as u64;
        if additional > output_budget.saturating_sub(out.len() as u64) {
            return Err(FlintError::new(
                ErrorCode::OutputLimitExceeded,
                "combined output limit exceeded",
            ));
        }
        out.extend_from_slice(row.line);
        out.push(b'\n');
    }
    let mut result = output(out, code, cwd);
    result.stderr = stderr;
    Ok(result)
}

pub(super) fn uniq(
    plan: &UniqPlan,
    fs: &FileSystem,
    cwd: &Path,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
    output_budget: u64,
) -> Result<BuiltinOutput, FlintError> {
    if plan.paths.len() > 2 {
        let extra = &plan.paths[2];
        return Ok(output_with_stderr(
            format!("uniq: extra operand '{extra}'\nTry 'uniq --help' for more information.\n")
                .into_bytes(),
            1,
            cwd,
        ));
    }
    let input_operand = plan.paths.first().map(String::as_str).unwrap_or("-");
    let output_operand = plan.paths.get(1).map(String::as_str);
    let stdin = matches!(input_operand, "-" | "/dev/stdin");
    let bytes = match read_input_interruptible(
        fs,
        cwd,
        Some(input_operand),
        if stdin { input } else { &[] },
        cancel_reason,
    )? {
        Ok(bytes) => bytes,
        Err(OperandFailure::IsDirectory) => {
            // GNU opens an explicit output after opening the input directory,
            // before the first read fails. Publish only the already-authorized
            // output, preserving the broker's atomic replacement semantics.
            let mut result = match output_operand {
                Some(path) if path != "-" => publish_uniq_output(fs, cwd, path, &[])?,
                _ => output(Vec::new(), 0, cwd),
            };
            if result.code == 0 {
                result.code = 1;
                result.stderr = format!("uniq: error reading '{input_operand}'\n").into_bytes();
            }
            return Ok(result);
        }
        Err(failure) => return Ok(operand_failure("uniq", input_operand, failure, cwd)),
    };
    if let Some(output_operand) = output_operand {
        if text_coreutils_same_path(fs, cwd, input_operand, output_operand)? {
            let mut result = output(Vec::new(), 0, cwd);
            let paths = if input_operand == output_operand {
                vec![output_operand]
            } else {
                vec![input_operand, output_operand]
            };
            for path in paths {
                let written = fs.write(cwd, Path::new(path), &[], false)?;
                if written != Path::new("NUL") {
                    result.mutations.push(written);
                }
            }
            return Ok(result);
        }
    }
    let mut out = Vec::new();
    let mut lines = byte_records(&bytes).peekable();
    let writes_stdout = output_operand.is_none() || output_operand == Some("-");
    while let Some(line) = lines.next() {
        check_cancellation(cancel_reason)?;
        let mut count = 1;
        while lines.next_if(|next| *next == line).is_some() {
            check_cancellation(cancel_reason)?;
            count += 1;
        }
        let prefix_len = if plan.count {
            format!("{count:>7} ").len()
        } else {
            0
        };
        let additional = prefix_len.saturating_add(line.len()).saturating_add(1) as u64;
        if writes_stdout && additional > output_budget.saturating_sub(out.len() as u64) {
            return Err(FlintError::new(
                ErrorCode::OutputLimitExceeded,
                "combined output limit exceeded",
            ));
        }
        if plan.count {
            out.extend_from_slice(format!("{count:>7} ").as_bytes());
        }
        out.extend_from_slice(line);
        out.push(b'\n');
    }
    if output_operand == Some("-") {
        Ok(output(out, 0, cwd))
    } else if let Some(output_operand) = output_operand {
        publish_uniq_output(fs, cwd, output_operand, &out)
    } else {
        Ok(output(out, 0, cwd))
    }
}

fn publish_uniq_output(
    fs: &FileSystem,
    cwd: &Path,
    output_operand: &str,
    bytes: &[u8],
) -> Result<BuiltinOutput, FlintError> {
    match fs.write(cwd, Path::new(output_operand), bytes, false) {
        Ok(written) => {
            let mut result = output(Vec::new(), 0, cwd);
            if written != Path::new("NUL") {
                result.mutations.push(written);
            }
            Ok(result)
        }
        Err(error) if !error.partial_mutations.is_empty() => Err(error),
        Err(error) => match operand_io_diagnostic(&error) {
            Some(message) => Ok(output_with_stderr(
                format!("uniq: {output_operand}: {message}\n").into_bytes(),
                1,
                cwd,
            )),
            None => Err(error),
        },
    }
}

fn text_coreutils_same_path(
    fs: &FileSystem,
    cwd: &Path,
    input: &str,
    output: &str,
) -> Result<bool, FlintError> {
    if !real_path(input) || !real_path(output) {
        return Ok(false);
    }
    fs.same_read_write_file(cwd, Path::new(input), Path::new(output))
}

// ---------------------------------------------------------------------------
// C40 â€” diff
// ---------------------------------------------------------------------------

/// A refusal whose `construct` field stays `None`.
///
/// CD's observed contract splits its rejections two ways:
/// `tee`/`wc` flag rejections carry a construct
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

pub(crate) fn diff_files(
    plan: &DiffPlan,
    filesystem: &FileSystem,
    cwd: &Path,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
    output_budget: u64,
) -> Result<BuiltinOutput, FlintError> {
    if plan.flags.version {
        return Ok(output(
            format!("diff (Flint) {}\n", env!("CARGO_PKG_VERSION")).into_bytes(),
            0,
            cwd,
        ));
    }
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
    if left.contains(&0) || right.contains(&0) {
        let changed = left != right;
        let stdout = if !changed {
            Vec::new()
        } else if plan.mode == DiffMode::Brief {
            format!("Files {left_label} and {right_label} differ\n").into_bytes()
        } else {
            format!("Binary files {left_label} and {right_label} differ\n").into_bytes()
        };
        return Ok(output(stdout, i32::from(changed), cwd));
    }
    let check = || check_cancellation(cancel_reason);
    let (changed, stdout) = crate::diff_options::render(
        &plan.flags,
        left,
        right,
        left_label,
        right_label,
        usize::try_from(output_budget).unwrap_or(usize::MAX),
        || {
            FlintError::new(
                ErrorCode::OutputLimitExceeded,
                "combined output limit exceeded",
            )
        },
        check,
        |a, b| {
            let mut edits = Vec::new();
            crate::diff_align::align_diff(a, b, &mut edits, &check)?;
            Ok(edits)
        },
    )?;
    Ok(output(stdout, i32::from(changed), cwd))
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

fn append_cut_bytes(
    result: &mut BuiltinOutput,
    bytes: &[u8],
    stderr: bool,
    output_budget: u64,
) -> Result<(), FlintError> {
    if bytes.len() as u64 > output_budget.saturating_sub(result.output_bytes()) {
        return Err(FlintError::new(
            ErrorCode::OutputLimitExceeded,
            "combined output limit exceeded",
        ));
    }
    if stderr {
        result.stderr.extend_from_slice(bytes);
    } else {
        result.stdout.extend_from_slice(bytes);
    }
    Ok(())
}

pub(super) fn cut(
    plan: &CutPlan,
    fs: &FileSystem,
    cwd: &Path,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
    output_budget: u64,
) -> Result<BuiltinOutput, FlintError> {
    let paths: Vec<&str> = if plan.paths.is_empty() {
        vec!["-"]
    } else {
        plan.paths.iter().map(String::as_str).collect()
    };
    let delimiter = plan.delimiter.as_deref().unwrap_or("\t").as_bytes();
    let mut result = output(Vec::new(), 0, cwd);
    let mut remaining_stdin = input;
    for operand in paths {
        check_cancellation(cancel_reason)?;
        let stdin = if matches!(operand, "-" | "/dev/stdin") {
            std::mem::take(&mut remaining_stdin)
        } else {
            &[]
        };
        let bytes = match read_input_interruptible(fs, cwd, Some(operand), stdin, cancel_reason)? {
            Ok(bytes) => bytes,
            Err(failure) => {
                result.code = 1;
                append_cut_bytes(
                    &mut result,
                    format!("cut: {operand}: {}\n", failure.reason()).as_bytes(),
                    true,
                    output_budget,
                )?;
                continue;
            }
        };
        for line in byte_records(&bytes) {
            check_cancellation(cancel_reason)?;
            if let Some(ranges) = &plan.chars {
                for (index, byte) in line.iter().enumerate() {
                    if index % 4096 == 0 {
                        check_cancellation(cancel_reason)?;
                    }
                    if in_ranges(ranges, index + 1) {
                        append_cut_bytes(
                            &mut result,
                            std::slice::from_ref(byte),
                            false,
                            output_budget,
                        )?;
                    }
                }
            } else if let Some(ranges) = &plan.fields {
                if delimiter.is_empty() {
                    return Ok(output_with_stderr(
                        b"cut: delimiter must not be empty\n".to_vec(),
                        1,
                        cwd,
                    ));
                }
                // Scan fields one at a time rather than allocating a table for
                // a potentially huge record. Only delimiter-separated lines
                // participate in field selection; undelimited lines retain CD/GNU behavior.
                let (mut cursor, mut field_start, mut field_index) = (0usize, 0usize, 1usize);
                let mut printed = false;
                let mut next_check = 0usize;
                while cursor < line.len() {
                    if cursor >= next_check {
                        check_cancellation(cancel_reason)?;
                        next_check = cursor.saturating_add(4096);
                    }
                    if line[cursor..].starts_with(delimiter) {
                        if in_ranges(ranges, field_index) {
                            if printed {
                                append_cut_bytes(&mut result, delimiter, false, output_budget)?;
                            }
                            append_cut_bytes(
                                &mut result,
                                &line[field_start..cursor],
                                false,
                                output_budget,
                            )?;
                            printed = true;
                        }
                        cursor += delimiter.len();
                        field_start = cursor;
                        field_index += 1;
                    } else {
                        cursor += 1;
                    }
                }
                if field_index == 1 {
                    if plan.suppress {
                        continue;
                    }
                    append_cut_bytes(&mut result, line, false, output_budget)?;
                } else if in_ranges(ranges, field_index) {
                    if printed {
                        append_cut_bytes(&mut result, delimiter, false, output_budget)?;
                    }
                    append_cut_bytes(&mut result, &line[field_start..], false, output_budget)?;
                }
            } else {
                return Ok(output_with_stderr(
                    b"cut: you must specify a list of fields (-f) or characters (-c)\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            append_cut_bytes(&mut result, b"\n", false, output_budget)?;
        }
    }
    Ok(result)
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
            out.extend(
                chunk
                    .iter()
                    .copied()
                    .filter(|&byte| !present[byte as usize]),
            );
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
            assert_eq!(
                count_wc(&bytes, [true; 3], Some(&AtomicU8::new(0))).unwrap(),
                [2, words, bytes.len() as u64]
            );
            assert_eq!(
                count_wc(&bytes, [false, false, true], None).unwrap(),
                [0, 0, bytes.len() as u64]
            );
        }
    }

    #[test]
    fn chunked_sort_is_stable_and_stops_during_comparison_work() {
        let source: Vec<_> = (0..5_000).map(|i| ((i * 13) % 61, i)).collect();
        let mut expected = source.clone();
        expected.sort_by_key(|p| p.0);
        let mut actual = source.clone();
        let reason = AtomicU8::new(0);
        sort_with_stop(&mut actual, |a, b| a.0.cmp(&b.0), Some(&reason)).unwrap();
        assert_eq!(actual, expected);
        let mut interrupted = source;
        let comparisons = Cell::new(0);
        let result = sort_with_stop(
            &mut interrupted,
            |a, b| {
                comparisons.set(comparisons.get() + 1);
                if comparisons.get() == 300 {
                    reason.store(1, Ordering::Release);
                }
                a.0.cmp(&b.0)
            },
            Some(&reason),
        );
        assert_eq!(result.unwrap_err().code, ErrorCode::Cancelled);
    }
}
