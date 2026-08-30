use crate::filesystem::FileSystem;
use flint_core::{ErrorCode, FlintError};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const FOUNDATION_BUILTINS: &[&str] = &[
    "printf",
    "echo",
    "pwd",
    "cd",
    "cat",
    "ls",
    "mkdir",
    "rm",
    "cp",
    "mv",
    "touch",
    "head",
    "tail",
    "wc",
    "diff",
    "du",
    "sort",
    "uniq",
    "grep",
    "find",
    "xargs",
    "test",
    "sha256sum",
    "fetch",
    "tar",
    "zip",
    "unzip",
    "true",
    "false",
];

#[derive(Debug, Clone)]
pub struct BuiltinOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub code: i32,
    pub cwd: PathBuf,
    pub mutations: Vec<PathBuf>,
}

pub struct XargsPlan {
    pub command: String,
    pub invocations: Vec<Vec<String>>,
}

pub fn plan_xargs(args: &[String], input: &[u8]) -> Result<XargsPlan, FlintError> {
    let mut nul = false;
    let mut max_args = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-0" => nul = true,
            "-n" => {
                index += 1;
                max_args = Some(
                    args.get(index)
                        .ok_or_else(|| FlintError::new(ErrorCode::ParseError, "xargs -n requires a count"))?
                        .parse::<usize>()
                        .map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid xargs count"))?,
                );
            }
            value if value.starts_with('-') => return Err(unsupported_option(value)),
            _ => break,
        }
        index += 1;
    }
    if max_args == Some(0) {
        return Err(FlintError::new(ErrorCode::ParseError, "xargs -n requires a positive count"));
    }
    let command = args
        .get(index)
        .ok_or_else(|| FlintError::new(ErrorCode::ParseError, "xargs requires a command"))?
        .clone();
    let fixed = &args[index + 1..];
    let values = if nul {
        input
            .split(|byte| *byte == 0)
            .filter(|value| !value.is_empty())
            .map(|value| String::from_utf8_lossy(value).into_owned())
            .collect::<Vec<_>>()
    } else {
        String::from_utf8_lossy(input)
            .split_ascii_whitespace()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let chunk_size = max_args.unwrap_or(values.len().max(1));
    let invocations = values
        .chunks(chunk_size)
        .map(|chunk| {
            let mut invocation = fixed.to_vec();
            invocation.extend_from_slice(chunk);
            invocation
        })
        .collect();
    Ok(XargsPlan { command, invocations })
}
fn unsupported_option(option: &str) -> FlintError {
    FlintError::new(
        ErrorCode::UnsupportedOption,
        format!("unsupported option: {option}"),
    )
    .construct("option")
}
fn read_path(filesystem: &FileSystem, path: &str, cwd: &Path) -> Result<Vec<u8>, FlintError> {
    filesystem.read(cwd, Path::new(path))
}
fn output(stdout: Vec<u8>, code: i32, cwd: &Path) -> BuiltinOutput {
    BuiltinOutput {
        stdout,
        stderr: Vec::new(),
        code,
        cwd: cwd.to_path_buf(),
        mutations: Vec::new(),
    }
}

fn output_with_stderr(stderr: Vec<u8>, code: i32, cwd: &Path) -> BuiltinOutput {
    BuiltinOutput {
        stdout: Vec::new(),
        stderr,
        code,
        cwd: cwd.to_path_buf(),
        mutations: Vec::new(),
    }
}

/// Permission-relevant targets derived from one side-effect-free argv
/// interpretation.
///
/// The runtime must not let the authorization layer and the builtin each
/// decide what an argv means. In particular, a generic "non-option operand"
/// heuristic is not equivalent to a builtin parser: `ls -- -name` and the
/// first operand of `head a b` are both targets that such a heuristic can miss.
/// This value is computed before the builtin runs, then the same value is fed
/// to authorization and execution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BuiltinEffects {
    pub(crate) reads: Vec<String>,
    pub(crate) writes: Vec<String>,
    pub(crate) deletes: Vec<String>,
    pub(crate) archive_expand: Option<(String, String)>,
}

/// Interpret the target-bearing part of a builtin argv without reading files,
/// running commands, or mutating state.
///
/// The returned targets are the targets the corresponding builtin actually
/// consumes. A builtin that accepts more operands syntactically but only uses
/// the first one (`head`, `tail`, `wc`, and `sort`) contributes only that first
/// target. Invalid option/shape errors are returned so the caller can fail
/// before authorization or execution.
pub(crate) fn interpret_builtin_effects(
    name: &str,
    args: &[String],
) -> Result<BuiltinEffects, FlintError> {
    let mut effects = BuiltinEffects::default();
    match name {
        "cd" => {
            if args.iter().any(|arg| arg.starts_with('-')) {
                return Err(unsupported_option(args.iter().find(|arg| arg.starts_with('-')).unwrap()));
            }
            if args.len() > 1 {
                return Err(FlintError::new(ErrorCode::ParseError, "cd accepts one path"));
            }
            effects
                .reads
                .push(args.first().cloned().unwrap_or_else(|| ".".into()));
        }
        "cat" => {
            if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) {
                return Err(unsupported_option(option));
            }
            effects.reads.extend(args.iter().cloned());
        }
        "head" | "tail" => {
            let paths = parse_head_tail_paths(args)?;
            if let Some(path) = paths.first() {
                effects.reads.push(path.clone());
            }
        }
        "wc" => {
            let paths = parse_wc_paths(args)?;
            if let Some(path) = paths.first() {
                effects.reads.push(path.clone());
            }
        }
        "diff" => {
            if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) {
                return Err(unsupported_option(option));
            }
            if args.len() == 2 {
                effects.reads.extend(args.iter().cloned());
            }
        }
        "du" => {
            if args.len() == 2 && args[0] == "-sh" {
                effects.reads.push(args[1].clone());
            } else if let Some(option) = args
                .iter()
                .find(|arg| arg.starts_with('-') && arg.as_str() != "-sh")
            {
                return Err(unsupported_option(option));
            }
        }
        "sort" => {
            let paths = parse_sort_paths(args)?;
            if let Some(path) = paths.first() {
                effects.reads.push(path.clone());
            }
        }
        "grep" => {
            effects.reads = parse_grep_paths(args)?;
        }
        "sha256sum" => {
            if let Some(option) = args.first().filter(|arg| arg.starts_with('-')) {
                return Err(unsupported_option(option));
            }
            if args.len() > 1 {
                return Err(FlintError::new(
                    ErrorCode::ParseError,
                    "sha256sum accepts one file or stdin",
                ));
            }
            if let Some(path) = args.first() {
                effects.reads.push(path.clone());
            }
        }
        "ls" => {
            let (_, paths) = parse_ls_args(args)?;
            effects.reads = if paths.is_empty() {
                vec![".".into()]
            } else {
                paths
            };
        }
        "mkdir" => {
            for arg in args {
                if arg != "-p" && arg.starts_with('-') {
                    return Err(unsupported_option(arg));
                }
                if arg != "-p" {
                    effects.writes.push(arg.clone());
                }
            }
        }
        "touch" => {
            if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) {
                return Err(unsupported_option(option));
            }
            effects.writes.extend(args.iter().cloned());
        }
        "rm" => {
            for arg in args {
                match arg.as_str() {
                    "-f" | "-r" | "-rf" | "-fr" => {}
                    value if value.starts_with('-') => return Err(unsupported_option(value)),
                    value => effects.deletes.push(value.to_string()),
                }
            }
        }
        "cp" => {
            let mut paths = Vec::new();
            for arg in args {
                if arg == "-r" {
                    continue;
                }
                if arg.starts_with('-') {
                    return Err(unsupported_option(arg));
                }
                paths.push(arg.clone());
            }
            if paths.len() == 2 {
                effects.reads.push(paths[0].clone());
                effects.writes.push(paths[1].clone());
            }
        }
        "mv" => {
            if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) {
                return Err(unsupported_option(option));
            }
            if args.len() == 2 {
                effects.reads.push(args[0].clone());
                effects.deletes.push(args[0].clone());
                effects.writes.push(args[1].clone());
            }
        }
        "find" => {
            effects.reads = crate::find::parse_find(args)?.starts;
        }
        "test" => {
            if args.first().is_some_and(|arg| {
                arg.starts_with('-') && !matches!(arg.as_str(), "-e" | "-f" | "-d" | "-s")
            }) {
                return Err(unsupported_option(args.first().unwrap()));
            }
            if args.len() == 2 && matches!(args[0].as_str(), "-e" | "-f" | "-d" | "-s") {
                effects.reads.push(args[1].clone());
            }
        }
        // These commands either consume stdin, have no filesystem target, or
        // are broker-dispatched by the runtime with their own plan.
        _ => {}
    }
    Ok(effects)
}

fn parse_head_tail_paths(args: &[String]) -> Result<Vec<String>, FlintError> {
    let mut paths = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-n" | "-c" => {
                index += 1;
                args.get(index)
                    .ok_or_else(|| FlintError::new(ErrorCode::ParseError, "missing count"))?
                    .parse::<usize>()
                    .map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid count"))?;
            }
            value if value.starts_with('-') => return Err(unsupported_option(value)),
            value => paths.push(value.to_string()),
        }
        index += 1;
    }
    Ok(paths)
}

fn parse_wc_paths(args: &[String]) -> Result<Vec<String>, FlintError> {
    let mut paths = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-l" | "-w" | "-c" => {}
            value if value.starts_with('-') => return Err(unsupported_option(value)),
            value => paths.push(value.to_string()),
        }
    }
    Ok(paths)
}

fn parse_sort_paths(args: &[String]) -> Result<Vec<String>, FlintError> {
    let mut paths = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-r" | "-n" | "-u" => {}
            value if value.starts_with('-') => return Err(unsupported_option(value)),
            value => paths.push(value.to_string()),
        }
    }
    Ok(paths)
}

fn parse_grep_paths(args: &[String]) -> Result<Vec<String>, FlintError> {
    let mut saw_pattern = false;
    let mut paths = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-n" | "-i" | "-v" | "-E" | "-F" | "-r" => {}
            value if value.starts_with('-') => return Err(unsupported_option(value)),
            _ if !saw_pattern => saw_pattern = true,
            value => paths.push(value.to_string()),
        }
    }
    Ok(paths)
}

/// Why an operand could not be read. Mirrors embedded Flint's classifier:
/// these are ORDINARY COMMAND FAILURES — a shell diagnostic plus a nonzero
/// status that the list machinery and `$?` observe — not Flint execution
/// failures. The script continues.
enum OperandFailure {
    Missing,
    IsDirectory,
    NotADirectory,
    Unreadable(String),
}

impl OperandFailure {
    fn reason(&self) -> &str {
        match self {
            Self::Missing => "No such file or directory",
            Self::IsDirectory => "Is a directory",
            Self::NotADirectory => "Not a directory",
            Self::Unreadable(reason) => reason,
        }
    }
}

/// The shared read-path classifier: does this operand name something a
/// builtin can read? Existence and kind come from metadata; the read itself
/// can still fail (`Unreadable`).
fn classify_operand(
    filesystem: &FileSystem,
    cwd: &Path,
    path: &str,
) -> Result<(), OperandFailure> {
    match filesystem.metadata(cwd, Path::new(path)) {
        Ok(metadata) if metadata.is_dir() => Err(OperandFailure::IsDirectory),
        Ok(_) => Ok(()),
        Err(_) => Err(OperandFailure::Missing),
    }
}

/// The failed-operand result: diagnostic on stderr, nonzero status, script
/// continues. Message shapes are embedded's (`operand_failure`).
fn operand_failure(command: &str, name: &str, failure: OperandFailure, cwd: &Path) -> BuiltinOutput {
    let (message, code) = match (command, &failure) {
        ("head" | "tail", OperandFailure::Missing) => (
            format!("{command}: cannot open '{name}' for reading: {}\n", failure.reason()),
            1,
        ),
        ("head" | "tail", _) => (
            format!("{command}: error reading '{name}': {}\n", failure.reason()),
            1,
        ),
        ("sort", OperandFailure::Missing) => (
            format!("sort: cannot read: {name}: {}\n", failure.reason()),
            2,
        ),
        ("sort", _) => (
            format!("sort: read failed: {name}: {}\n", failure.reason()),
            2,
        ),
        _ => (format!("{command}: {name}: {}\n", failure.reason()), 1),
    };
    output_with_stderr(message.into_bytes(), code, cwd)
}

fn diff_range(start: usize, len: usize) -> String {
    if len == 1 {
        start.to_string()
    } else {
        format!("{start},{}", start + len - 1)
    }
}

fn push_diff_line(out: &mut Vec<u8>, prefix: &[u8], line: &[u8]) {
    out.extend_from_slice(prefix);
    out.extend_from_slice(line);
    if !line.ends_with(b"\n") {
        out.push(b'\n');
        out.extend_from_slice(b"\\ No newline at end of file\n");
    }
}

#[derive(Clone, Copy)]
enum DiffOp {
    Equal,
    Delete,
    Insert,
}

fn diff_ops(left: &[&[u8]], right: &[&[u8]]) -> Vec<DiffOp> {
    let n = left.len() as isize;
    let m = right.len() as isize;
    let max = (n + m) as usize;
    if max == 0 {
        return Vec::new();
    }

    let offset = max as isize + 1;
    let index = |k: isize| (k + offset) as usize;
    let mut frontier = vec![0isize; max * 2 + 3];
    frontier[index(1)] = 0;
    let mut trace = Vec::new();

    for distance in 0..=max as isize {
        trace.push(frontier.clone());
        for k in (-distance..=distance).step_by(2) {
            let mut x = if k == -distance
                || (k != distance && frontier[index(k - 1)] < frontier[index(k + 1)])
            {
                frontier[index(k + 1)]
            } else {
                frontier[index(k - 1)] + 1
            };
            let mut y = x - k;
            while x < n && y < m && left[x as usize] == right[y as usize] {
                x += 1;
                y += 1;
            }
            frontier[index(k)] = x;
            if x == n && y == m {
                let mut x = n;
                let mut y = m;
                let mut reversed = Vec::with_capacity(max);
                for previous_distance in (1..=distance).rev() {
                    let previous = &trace[previous_distance as usize];
                    let k = x - y;
                    let previous_k = if k == -previous_distance
                        || (k != previous_distance
                            && previous[index(k - 1)] < previous[index(k + 1)])
                    {
                        k + 1
                    } else {
                        k - 1
                    };
                    let previous_x = previous[index(previous_k)];
                    let previous_y = previous_x - previous_k;
                    while x > previous_x && y > previous_y {
                        reversed.push(DiffOp::Equal);
                        x -= 1;
                        y -= 1;
                    }
                    if x == previous_x {
                        reversed.push(DiffOp::Insert);
                        y -= 1;
                    } else {
                        reversed.push(DiffOp::Delete);
                        x -= 1;
                    }
                }
                while x > 0 && y > 0 {
                    reversed.push(DiffOp::Equal);
                    x -= 1;
                    y -= 1;
                }
                while x > 0 {
                    reversed.push(DiffOp::Delete);
                    x -= 1;
                }
                while y > 0 {
                    reversed.push(DiffOp::Insert);
                    y -= 1;
                }
                reversed.reverse();
                return reversed;
            }
        }
    }
    unreachable!("Myers diff must reach the end of both inputs")
}

fn push_diff_hunk(
    out: &mut Vec<u8>,
    left_lines: &[&[u8]],
    right_lines: &[&[u8]],
    left_start: usize,
    left_end: usize,
    right_start: usize,
    right_end: usize,
) {
    let left_len = left_end - left_start;
    let right_len = right_end - right_start;
    match (left_len, right_len) {
        (0, 0) => {}
        (0, _) => {
            out.extend_from_slice(
                format!("{left_start}a{}\n", diff_range(right_start + 1, right_len)).as_bytes(),
            );
            for line in &right_lines[right_start..right_end] {
                push_diff_line(out, b"> ", line);
            }
        }
        (_, 0) => {
            out.extend_from_slice(
                format!("{}d{right_start}\n", diff_range(left_start + 1, left_len)).as_bytes(),
            );
            for line in &left_lines[left_start..left_end] {
                push_diff_line(out, b"< ", line);
            }
        }
        _ => {
            out.extend_from_slice(
                format!(
                    "{}c{}\n",
                    diff_range(left_start + 1, left_len),
                    diff_range(right_start + 1, right_len)
                )
                .as_bytes(),
            );
            for line in &left_lines[left_start..left_end] {
                push_diff_line(out, b"< ", line);
            }
            out.extend_from_slice(b"---\n");
            for line in &right_lines[right_start..right_end] {
                push_diff_line(out, b"> ", line);
            }
        }
    }
}

fn normal_diff(left: &[u8], right: &[u8]) -> Vec<u8> {
    let left_lines = left.split_inclusive(|byte| *byte == b'\n').collect::<Vec<_>>();
    let right_lines = right.split_inclusive(|byte| *byte == b'\n').collect::<Vec<_>>();
    let mut out = Vec::new();
    let mut left_position = 0usize;
    let mut right_position = 0usize;
    let mut hunk_start = None;

    for op in diff_ops(&left_lines, &right_lines) {
        match op {
            DiffOp::Equal => {
                if let Some((left_start, right_start)) = hunk_start.take() {
                    push_diff_hunk(
                        &mut out,
                        &left_lines,
                        &right_lines,
                        left_start,
                        left_position,
                        right_start,
                        right_position,
                    );
                }
                left_position += 1;
                right_position += 1;
            }
            DiffOp::Delete => {
                hunk_start.get_or_insert((left_position, right_position));
                left_position += 1;
            }
            DiffOp::Insert => {
                hunk_start.get_or_insert((left_position, right_position));
                right_position += 1;
            }
        }
    }
    if let Some((left_start, right_start)) = hunk_start {
        push_diff_hunk(
            &mut out,
            &left_lines,
            &right_lines,
            left_start,
            left_position,
            right_start,
            right_position,
        );
    }
    out
}

fn du_size(filesystem: &FileSystem, cwd: &Path, path: &Path) -> Result<u64, FlintError> {
    let metadata = filesystem.entry_metadata(cwd, path)?;
    if metadata.is_file() {
        return Ok(metadata.len());
    }
    if !metadata.is_dir() {
        return Ok(metadata.len());
    }
    let mut total = 0u64;
    for entry in filesystem.read_dir(cwd, path)? {
        total = total.saturating_add(du_size(filesystem, cwd, &entry)?);
    }
    Ok(total)
}

fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        return bytes.to_string();
    }
    const UNITS: &[&str] = &["K", "M", "G", "T", "P"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1}{}", UNITS[unit])
    } else {
        format!("{:.0}{}", value.ceil(), UNITS[unit])
    }
}

fn printf_bytes(format: &str, values: &[String]) -> Result<Vec<u8>, FlintError> {
    let mut out = Vec::new();
    let mut value_index = 0;
    loop {
        let pass_start = value_index;
        let mut chars = format.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                if c == '\\' {
                    match chars.next() {
                        Some('n') => out.push(b'\n'),
                        Some('t') => out.push(b'\t'),
                        Some('0') => out.push(0),
                        Some('\\') => out.push(b'\\'),
                        Some(other) => {
                            out.push(b'\\');
                            out.extend(other.to_string().as_bytes());
                        }
                        None => out.push(b'\\'),
                    }
                } else {
                    out.extend(c.to_string().as_bytes());
                }
                continue;
            }
            match chars.next() {
                Some('%') => out.push(b'%'),
                Some(kind @ ('s' | 'd' | 'c')) => {
                    let value = values
                        .get(value_index)
                        .map(String::as_str)
                        .unwrap_or_default();
                    match kind {
                        's' => out.extend(value.as_bytes()),
                        'd' => {
                            let number = value.parse::<i64>().map_err(|_| {
                                FlintError::new(ErrorCode::InvalidExpansion, "invalid %d value")
                            })?;
                            out.extend(number.to_string().as_bytes());
                        }
                        'c' => {
                            if let Some(character) = value.chars().next() {
                                out.extend(character.to_string().as_bytes());
                            }
                        }
                        _ => unreachable!(),
                    }
                    value_index += 1;
                }
                Some(other) => return Err(unsupported_option(&format!("%{other}"))),
                None => return Err(unsupported_option("trailing %")),
            }
        }
        if value_index >= values.len() || value_index == pass_start {
            break;
        }
    }
    Ok(out)
}

pub fn run_builtin(
    name: &str,
    args: &[String],
    input: &[u8],
    cwd: &Path,
    filesystem: &FileSystem,
) -> Result<BuiltinOutput, FlintError> {
    let effects = interpret_builtin_effects(name, args)?;
    run_builtin_with_effects(name, args, input, cwd, filesystem, &effects)
}

/// Execute a builtin using the already-derived target interpretation.
///
/// Runtime authorization calls [`interpret_builtin_effects`] once and passes
/// this exact value here. Keeping this lower-level entry point crate-private
/// prevents the execution path from silently selecting a different operand
/// set after authorization.
pub(crate) fn run_builtin_with_effects(
    name: &str,
    args: &[String],
    input: &[u8],
    cwd: &Path,
    filesystem: &FileSystem,
    effects: &BuiltinEffects,
) -> Result<BuiltinOutput, FlintError> {
    match name {
        ":" | "true" | "false" => {
            if let Some(option) = args.iter().find(|value| value.starts_with('-')) {
                return Err(unsupported_option(option));
            }
            if !args.is_empty() {
                return Err(FlintError::new(ErrorCode::ParseError, format!("{name} accepts no arguments")));
            }
            Ok(output(Vec::new(), if name == "false" { 1 } else { 0 }, cwd))
        }
        "echo" => {
            let mut args = args.to_vec();
            let mut newline = true;
            if args.first().map(String::as_str) == Some("-n") {
                newline = false;
                args.remove(0);
            }
            if args.iter().any(|a| a.starts_with('-')) {
                for a in &args {
                    if a.starts_with('-') {
                        return Err(unsupported_option(a));
                    }
                }
            }
            let mut bytes = args.join(" ").into_bytes();
            if newline {
                bytes.push(b'\n');
            }
            Ok(output(bytes, 0, cwd))
        }
        "printf" => {
            let format = args.first().map(String::as_str).unwrap_or_default();
            Ok(output(
                printf_bytes(format, &args[args.len().min(1)..])?,
                0,
                cwd,
            ))
        }
        "pwd" => {
            if let Some(option) = args.iter().find(|value| value.starts_with('-')) { return Err(unsupported_option(option)); }
            if !args.is_empty() { return Err(FlintError::new(ErrorCode::ParseError, "pwd accepts no arguments")); }
            Ok(output(format!("{}\n", cwd.display()).into_bytes(), 0, cwd))
        }
        "cd" => {
            if let Some(option) = args.iter().find(|value| value.starts_with('-')) { return Err(unsupported_option(option)); }
            if args.len() > 1 { return Err(FlintError::new(ErrorCode::ParseError, "cd accepts one path")); }
            let target = effects
                .reads
                .first()
                .map(String::as_str)
                .unwrap_or(".");
            let next = if Path::new(target).is_absolute() {
                PathBuf::from(target)
            } else {
                cwd.join(target)
            };
            // Embedded: a cd that cannot happen is an operand-failure RESULT
            // (`cd: nope: No such file or directory`, status 1) and the cwd
            // stays put — the script continues.
            let resolved = match filesystem.resolve_existing(cwd, &next) {
                Ok(resolved) => resolved,
                Err(_) => return Ok(operand_failure("cd", target, OperandFailure::Missing, cwd)),
            };
            if !filesystem.metadata(cwd, &resolved)?.is_dir() {
                return Ok(operand_failure(
                    "cd",
                    target,
                    OperandFailure::NotADirectory,
                    cwd,
                ));
            }
            Ok(output(Vec::new(), 0, &resolved))
        }
        "cat" => {
            // Embedded: each failed operand contributes its own diagnostic,
            // operands that DID read still produce their output, and any
            // failure fails the command — a shell result, not an abort.
            let mut out = Vec::new();
            let mut stderr = Vec::new();
            let mut code = 0;
            if effects.reads.is_empty() {
                out.extend(input);
            } else {
                for path in &effects.reads {
                    if let Err(failure) = classify_operand(filesystem, cwd, path) {
                        let reported = operand_failure("cat", path, failure, cwd);
                        stderr.extend_from_slice(&reported.stderr);
                        code = reported.code;
                        continue;
                    }
                    match read_path(filesystem, path, cwd) {
                        Ok(bytes) => out.extend(bytes),
                        Err(error) => {
                            let reported = operand_failure(
                                "cat",
                                path,
                                OperandFailure::Unreadable(error.message),
                                cwd,
                            );
                            stderr.extend_from_slice(&reported.stderr);
                            code = reported.code;
                        }
                    }
                }
            }
            let mut result = output(out, code, cwd);
            result.stderr = stderr;
            Ok(result)
        }
        "head" | "tail" => {
            let mut count = 10usize;
            let mut bytes_mode = false;
            let mut i = 0;
            while i < args.len() {
                match args[i].as_str() {
                    "-n" | "-c" => {
                        bytes_mode = args[i] == "-c";
                        i += 1;
                        count = args
                            .get(i)
                            .ok_or_else(|| FlintError::new(ErrorCode::ParseError, "missing count"))?
                            .parse()
                            .map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid count"))?;
                    }
                    x if x.starts_with('-') => return Err(unsupported_option(x)),
                    _ => {}
                }
                i += 1;
            }
            let data = if effects.reads.is_empty() {
                input.to_vec()
            } else {
                let path = &effects.reads[0];
                if let Err(failure) = classify_operand(filesystem, cwd, path) {
                    return Ok(operand_failure(name, path, failure, cwd));
                }
                match read_path(filesystem, path, cwd) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        return Ok(operand_failure(
                            name,
                            path,
                            OperandFailure::Unreadable(error.message),
                            cwd,
                        ))
                    }
                }
            };
            let selected = if bytes_mode {
                if name == "head" {
                    data[..data.len().min(count)].to_vec()
                } else {
                    data[data.len().saturating_sub(count)..].to_vec()
                }
            } else {
                let lines: Vec<&[u8]> = data.split_inclusive(|b| *b == b'\n').collect();
                if name == "head" {
                    lines.into_iter().take(count).flatten().copied().collect()
                } else {
                    lines
                        .into_iter()
                        .rev()
                        .take(count)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .flatten()
                        .copied()
                        .collect()
                }
            };
            Ok(output(selected, 0, cwd))
        }
        "wc" => {
            let mut line = false;
            let mut word = false;
            let mut byte = false;
            for arg in args {
                match arg.as_str() {
                    "-l" => line = true,
                    "-w" => word = true,
                    "-c" => byte = true,
                    x if x.starts_with('-') => return Err(unsupported_option(x)),
                    _ => {}
                }
            }
            let data = if let Some(path) = effects.reads.first() {
                if let Err(failure) = classify_operand(filesystem, cwd, path) {
                    return Ok(operand_failure("wc", path, failure, cwd));
                }
                match read_path(filesystem, path, cwd) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        return Ok(operand_failure(
                            "wc",
                            path,
                            OperandFailure::Unreadable(error.message),
                            cwd,
                        ))
                    }
                }
            } else {
                input.to_vec()
            };
            if !line && !word && !byte {
                line = true;
                word = true;
                byte = true;
            }
            let mut vals = Vec::new();
            if line {
                vals.push(data.iter().filter(|b| **b == b'\n').count().to_string());
            }
            if word {
                vals.push(
                    String::from_utf8_lossy(&data)
                        .split_ascii_whitespace()
                        .count()
                        .to_string(),
                );
            }
            if byte {
                vals.push(data.len().to_string());
            }
            vals.push(effects.reads.first().cloned().unwrap_or_default());
            Ok(output(format!("{}\n", vals.join(" ")).into_bytes(), 0, cwd))
        }
        "diff" => {
            if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) {
                return Err(unsupported_option(option));
            }
            if args.len() != 2 {
                // Embedded: `diff: expected exactly two files` is a shell
                // result (status 1), not a Flint refusal.
                return Ok(output_with_stderr(
                    b"diff: expected exactly two files\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            let left = match read_path(filesystem, &effects.reads[0], cwd) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return Ok(output_with_stderr(
                        format!("diff: {}: unable to read\n", effects.reads[0]).into_bytes(),
                        2,
                        cwd,
                    ))
                }
            };
            let right = match read_path(filesystem, &effects.reads[1], cwd) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return Ok(output_with_stderr(
                        format!("diff: {}: unable to read\n", effects.reads[1]).into_bytes(),
                        2,
                        cwd,
                    ))
                }
            };
            if left == right {
                Ok(output(Vec::new(), 0, cwd))
            } else {
                Ok(output(normal_diff(&left, &right), 1, cwd))
            }
        }
        "du" => {
            if args.len() != 2 || args[0] != "-sh" {
                if let Some(option) = args.iter().find(|arg| arg.starts_with('-') && *arg != "-sh") {
                    return Err(unsupported_option(option));
                }
                return Err(FlintError::new(ErrorCode::ParseError, "du supports only -sh <path>"));
            }
            let path = &effects.reads[0];
            match du_size(filesystem, cwd, Path::new(path)) {
                Ok(bytes) => Ok(output(format!("{}\t{path}\n", human_size(bytes)).into_bytes(), 0, cwd)),
                Err(_) => Ok(output_with_stderr(
                    format!("du: {path}: unable to read\n").into_bytes(),
                    1,
                    cwd,
                )),
            }
        }
        "sort" => {
            let mut reverse = false;
            let mut numeric = false;
            let mut unique = false;
            for arg in args {
                match arg.as_str() {
                    "-r" => reverse = true,
                    "-n" => numeric = true,
                    "-u" => unique = true,
                    x if x.starts_with('-') => return Err(unsupported_option(x)),
                    _ => {}
                }
            }
            let data = if let Some(path) = effects.reads.first() {
                if let Err(failure) = classify_operand(filesystem, cwd, path) {
                    return Ok(operand_failure("sort", path, failure, cwd));
                }
                match read_path(filesystem, path, cwd) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        return Ok(operand_failure(
                            "sort",
                            path,
                            OperandFailure::Unreadable(error.message),
                            cwd,
                        ))
                    }
                }
            } else {
                input.to_vec()
            };
            let mut lines: Vec<Vec<u8>> = data
                .split_inclusive(|b| *b == b'\n')
                .map(|x| x.to_vec())
                .collect();
            lines.sort_by(|a, b| {
                if numeric {
                    String::from_utf8_lossy(a)
                        .trim()
                        .parse::<i64>()
                        .unwrap_or(0)
                        .cmp(
                            &String::from_utf8_lossy(b)
                                .trim()
                                .parse::<i64>()
                                .unwrap_or(0),
                        )
                } else {
                    a.cmp(b)
                }
            });
            if reverse {
                lines.reverse();
            }
            if unique {
                lines.dedup();
            }
            Ok(output(lines.into_iter().flatten().collect(), 0, cwd))
        }
        "uniq" => {
            let count = args.iter().any(|a| a == "-c");
            if args.iter().any(|a| a != "-c") {
                return Err(unsupported_option(
                    args.iter().find(|a| a.as_str() != "-c").unwrap(),
                ));
            }
            let lines: Vec<Vec<u8>> = input
                .split_inclusive(|b| *b == b'\n')
                .map(|x| x.to_vec())
                .collect();
            let mut out = Vec::new();
            let mut i = 0;
            while i < lines.len() {
                let mut j = i + 1;
                while j < lines.len() && lines[j] == lines[i] {
                    j += 1;
                }
                if count {
                    out.extend(
                        format!("{:>7} {}", j - i, String::from_utf8_lossy(&lines[i])).into_bytes(),
                    );
                } else {
                    out.extend(&lines[i]);
                }
                i = j;
            }
            Ok(output(out, 0, cwd))
        }
        "grep" => {
            let mut number = false;
            let mut insensitive = false;
            let mut invert = false;
            let mut fixed = false;
            let mut recursive = false;
            let mut pattern = None;
            for arg in args {
                match arg.as_str() {
                    "-n" => number = true,
                    "-i" => insensitive = true,
                    "-v" => invert = true,
                    "-E" => {}
                    "-F" => fixed = true,
                    "-r" => recursive = true,
                    x if x.starts_with('-') => return Err(unsupported_option(x)),
                    x if pattern.is_none() => pattern = Some(x.to_string()),
                    _ => {}
                }
            }
            let pattern = match pattern {
                Some(pattern) => pattern,
                // Embedded: a missing pattern is a shell result, not a
                // refusal (`grep: missing pattern`, status 1).
                None => {
                    return Ok(output_with_stderr(b"grep: missing pattern\n".to_vec(), 1, cwd))
                }
            };
            let expanded = if insensitive {
                format!("(?i){pattern}")
            } else {
                pattern.clone()
            };
            let regex = if fixed {
                None
            } else {
                Some(
                    Regex::new(&expanded)
                        .map_err(|e| FlintError::new(ErrorCode::ParseError, e.to_string()))?,
                )
            };
            // Embedded (FLINT-GREP-002): grep's status is three-valued —
            // 0 selected, 1 nothing selected, 2 could not search. Keep every
            // successfully opened operand in order, while collecting ordinary
            // operand failures so later files still run.
            let mut sources: Vec<(Option<String>, Vec<u8>)> = Vec::new();
            let mut grep_stderr: Vec<u8> = Vec::new();
            let mut searchable_targets = 0usize;
            if effects.reads.is_empty() {
                sources.push((None, input.to_vec()));
            } else {
                for path in &effects.reads {
                    let report_failure = |failure: OperandFailure| {
                        operand_failure("grep", path, failure, cwd)
                    };
                    let p = match filesystem.resolve_existing(cwd, Path::new(path)) {
                        Ok(p) => p,
                        Err(_) => {
                            grep_stderr.extend_from_slice(
                                &report_failure(OperandFailure::Missing).stderr,
                            );
                            continue;
                        }
                    };
                    let metadata = match filesystem.metadata(cwd, &p) {
                        Ok(metadata) => metadata,
                        Err(_) => {
                            grep_stderr.extend_from_slice(
                                &report_failure(OperandFailure::Missing).stderr,
                            );
                            continue;
                        }
                    };
                    if metadata.is_dir() {
                        if !recursive {
                            grep_stderr.extend_from_slice(
                                &report_failure(OperandFailure::IsDirectory).stderr,
                            );
                            continue;
                        }
                        // Preserve the existing standalone recursive contract:
                        // a recursive operand is one flattened input stream and
                        // does not acquire multi-file prefixes in this slice.
                        let mut source = Vec::new();
                        for entry in crate::search::find(
                            filesystem,
                            cwd,
                            &p,
                            None,
                            Some(crate::search::EntryType::File),
                            None,
                        )? {
                            match filesystem.read(cwd, &entry) {
                                Ok(bytes) => source.extend(bytes),
                                Err(error) => {
                                    grep_stderr.extend_from_slice(
                                        format!("grep: {}: {}\n", entry.display(), error.message)
                                            .as_bytes(),
                                    );
                                }
                            }
                        }
                        sources.push((None, source));
                    } else {
                        // Embedded counts a metadata-valid target for prefix
                        // selection even if its later open/read fails. Keep
                        // that distinction from missing and directory
                        // operands, which never enter the target set.
                        searchable_targets += 1;
                        match filesystem.read(cwd, &p) {
                            Ok(bytes) => sources.push((Some(path.clone()), bytes)),
                            Err(error) => {
                                grep_stderr.extend_from_slice(
                                    &report_failure(OperandFailure::Unreadable(error.message)).stderr,
                                );
                            }
                        }
                    }
                }
            }
            // Match embedded Flint's successful-target rule: an error that
            // leaves only one searchable target does not force a filename
            // prefix onto that remaining target.
            let show_names = !recursive && searchable_targets > 1;
            let mut out = Vec::new();
            let mut matched_any = false;
            for (display, source) in sources {
                for (idx, line) in source.split_inclusive(|b| *b == b'\n').enumerate() {
                    let text = String::from_utf8_lossy(line);
                    let matched = if let Some(re) = &regex {
                        re.is_match(&text)
                    } else {
                        let needle = if insensitive {
                            pattern.to_ascii_lowercase()
                        } else {
                            pattern.clone()
                        };
                        let hay = if insensitive {
                            text.to_ascii_lowercase()
                        } else {
                            text.to_string()
                        };
                        hay.contains(&needle)
                    };
                    if matched != invert {
                        matched_any = true;
                        if show_names {
                            if let Some(display) = &display {
                                out.extend_from_slice(display.as_bytes());
                                out.push(b':');
                            }
                        }
                        if number {
                            out.extend(format!("{}:", idx + 1).as_bytes());
                        }
                        out.extend_from_slice(line);
                    }
                }
            }
            // Embedded's three-valued grep status: 2 when a diagnostic was
            // produced (could not search), else 0 selected / 1 none.
            let mut result = output(
                out.clone(),
                if !grep_stderr.is_empty() {
                    2
                } else if matched_any {
                    0
                } else {
                    1
                },
                cwd,
            );
            result.stderr = grep_stderr;
            Ok(result)
        }
        "sha256sum" => {
            if let Some(option) = args.first().filter(|value| value.starts_with('-')) {
                return Err(unsupported_option(option));
            }
            if args.len() > 1 {
                return Err(FlintError::new(
                    ErrorCode::ParseError,
                    "sha256sum accepts one file or stdin",
                ));
            }
            let (data, label) = if let Some(path) = effects.reads.first() {
                if let Err(failure) = classify_operand(filesystem, cwd, path) {
                    return Ok(operand_failure("sha256sum", path, failure, cwd));
                }
                match read_path(filesystem, path, cwd) {
                    Ok(bytes) => (bytes, path.as_str()),
                    Err(error) => {
                        return Ok(operand_failure(
                            "sha256sum",
                            path,
                            OperandFailure::Unreadable(error.message),
                            cwd,
                        ))
                    }
                }
            } else {
                (input.to_vec(), "-")
            };
            let mut h = Sha256::new();
            h.update(&data);
            Ok(output(
                format!("{:x}  {label}\n", h.finalize()).into_bytes(),
                0,
                cwd,
            ))
        }
        "ls" => run_ls(args, cwd, filesystem, &effects.reads),
        "mkdir" => {
            let mut parents = false;
            for arg in args {
                if arg == "-p" {
                    parents = true
                } else if arg.starts_with('-') {
                    return Err(unsupported_option(arg));
                }
            }
            let mut mutations = Vec::new();
            for path in &effects.writes {
                mutations.push(filesystem.create_dir(cwd, Path::new(path), parents)?);
            }
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "touch" => {
            let mut mutations = Vec::new();
            for path in &effects.writes {
                if path.starts_with('-') {
                    return Err(unsupported_option(path));
                }
                mutations.push(filesystem.touch(cwd, Path::new(path))?);
            }
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "rm" => {
            let mut force = false; let mut recursive = false;
            for arg in args { match arg.as_str() { "-f" => force = true, "-r" => recursive = true, "-rf" | "-fr" => { force = true; recursive = true; }, value if value.starts_with('-') => return Err(unsupported_option(value)), _ => {} } }
            let mut mutations = Vec::new();
            for path in &effects.deletes { mutations.push(filesystem.remove(cwd, Path::new(path), recursive, force)?); }
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "cp" => {
            let mut recursive = false;
            for arg in args { if arg == "-r" { recursive = true; } else if arg.starts_with('-') { return Err(unsupported_option(arg)); } }
            if effects.reads.len() != 1 || effects.writes.len() != 1 {
                // Embedded: `cp: expected source and destination` is a shell
                // result (status 1), not a Flint refusal.
                return Ok(output_with_stderr(
                    b"cp: expected source and destination\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            let mutations = filesystem.copy(cwd, Path::new(&effects.reads[0]), Path::new(&effects.writes[0]), recursive)?;
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "mv" => {
            if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) { return Err(unsupported_option(option)); }
            if args.len() != 2 {
                // Embedded: `mv: expected source and destination` is a shell
                // result (status 1), not a Flint refusal.
                return Ok(output_with_stderr(
                    b"mv: expected source and destination\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            let mutations = filesystem.rename(cwd, Path::new(&effects.reads[0]), Path::new(&effects.writes[0]))?;
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "find" => {
            let validated = crate::find::parse_find(args)?;
            let bytes = crate::find::run_find(filesystem, cwd, &validated)?;
            Ok(output(bytes, 0, cwd))
        }
        "test" => {
            if let Some(option) = args.first().filter(|value| {
                value.starts_with('-')
                    && !matches!(value.as_str(), "-e" | "-f" | "-d" | "-s")
            }) {
                return Err(unsupported_option(option));
            }
            let success = match args {
                [operator, _path] if matches!(operator.as_str(), "-e" | "-f" | "-d" | "-s") => match filesystem.metadata(cwd, Path::new(&effects.reads[0])) { Ok(metadata) => match operator.as_str() { "-e" => true, "-f" => metadata.is_file(), "-d" => metadata.is_dir(), "-s" => metadata.len() > 0, _ => false }, Err(_) => false },
                [left, operator, right] if operator == "=" => left == right,
                [left, operator, right] if operator == "!=" => left != right,
                [left, operator, right] if matches!(operator.as_str(), "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge") => { let left: i64 = left.parse().map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid integer"))?; let right: i64 = right.parse().map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid integer"))?; match operator.as_str() { "-eq" => left == right, "-ne" => left != right, "-lt" => left < right, "-le" => left <= right, "-gt" => left > right, "-ge" => left >= right, _ => false } }
                _ => return Err(FlintError::new(ErrorCode::ParseError, "unsupported test expression")),
            };
            Ok(output(Vec::new(), if success { 0 } else { 1 }, cwd))
        }
        "xargs" => {
            let plan = plan_xargs(args, input)?;
            let mut combined = output(Vec::new(), 0, cwd);
            for invocation in plan.invocations {
                let effects = interpret_builtin_effects(&plan.command, &invocation)?;
                let result = run_builtin_with_effects(
                    &plan.command,
                    &invocation,
                    &[],
                    cwd,
                    filesystem,
                    &effects,
                )?;
                combined.stdout.extend(result.stdout); combined.stderr.extend(result.stderr); combined.code = result.code; combined.mutations.extend(result.mutations);
                if result.code != 0 { break; }
            }
            Ok(combined)
        }
        "fetch" | "tar" | "zip" | "unzip" => Err(FlintError::new(
            ErrorCode::InternalError,
            format!("{name} requires broker dispatch through FlintRuntime"),
        )
        .construct(name)),
        _ => Err(FlintError::new(
            ErrorCode::CapabilityRequired,
            format!("{name} is not a builtin capability"),
        )
        .construct("command")
        .with_steer(flint_core::Steer::new("request_capability").detail("command", name))),
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct LsOptions {
    all: bool,
    almost_all: bool,
    directory: bool,
}

fn parse_ls_args(args: &[String]) -> Result<(LsOptions, Vec<String>), FlintError> {
    let mut options = LsOptions::default();
    let mut paths = Vec::new();
    let mut options_enabled = true;
    for arg in args {
        if options_enabled && arg == "--" {
            options_enabled = false;
            continue;
        }
        if options_enabled && arg == "-a" {
            options.all = true;
            continue;
        }
        if options_enabled && arg == "-A" {
            options.almost_all = true;
            continue;
        }
        if options_enabled && arg == "-d" {
            options.directory = true;
            continue;
        }
        if options_enabled && matches!(arg.as_str(), "--all" | "--almost-all" | "--directory") {
            match arg.as_str() {
                "--all" => options.all = true,
                "--almost-all" => options.almost_all = true,
                "--directory" => options.directory = true,
                _ => unreachable!(),
            }
            continue;
        }
        if options_enabled && arg.starts_with('-') && arg != "-" {
            for flag in arg[1..].chars() {
                match flag {
                    'a' => options.all = true,
                    'A' => options.almost_all = true,
                    'd' => options.directory = true,
                    '1' => {}
                    _ => return Err(unsupported_option(arg)),
                }
            }
            continue;
        }
        paths.push(arg.clone());
    }
    Ok((options, paths))
}

fn run_ls(
    args: &[String],
    cwd: &Path,
    filesystem: &FileSystem,
    interpreted_targets: &[String],
) -> Result<BuiltinOutput, FlintError> {
    let (options, _) = parse_ls_args(args)?;
    let targets = interpreted_targets.to_vec();

    let mut files = Vec::new();
    let mut directories = Vec::new();
    let mut stderr = Vec::new();
    for target in targets {
        match filesystem.metadata(cwd, Path::new(&target)) {
            Ok(metadata) if metadata.is_dir() && !options.directory => {
                directories.push(target);
            }
            Ok(_) => files.push(target),
            Err(_) => stderr.push(format!(
                "ls: cannot access '{target}': No such file or directory"
            )),
        }
    }

    files.sort();
    directories.sort();
    let section_count = usize::from(!files.is_empty()) + directories.len();
    let labelled = section_count > 1;
    let mut sections = Vec::new();
    if !files.is_empty() {
        sections.push((None, files));
    }
    for directory in directories {
        let mut entries = filesystem
            .read_dir(cwd, Path::new(&directory))?
            .into_iter()
            .filter_map(|entry| entry.file_name().map(|name| name.to_string_lossy().into_owned()))
            .filter(|name| {
                options.all || options.almost_all || !name.starts_with('.')
            })
            .collect::<Vec<_>>();
        if options.all {
            entries.extend([String::from("."), String::from("..")]);
        }
        entries.sort();
        sections.push((labelled.then_some(directory), entries));
    }

    let mut out = String::new();
    for (index, (label, entries)) in sections.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if let Some(label) = label {
            out.push_str(label);
            out.push_str(":\n");
        }
        for entry in entries {
            out.push_str(entry);
            out.push('\n');
        }
    }
    let status = if stderr.is_empty() { 0 } else { 2 };
    let mut result = output(out.into_bytes(), status, cwd);
    if !stderr.is_empty() {
        result.stderr = format!("{}\n", stderr.join("\n")).into_bytes();
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::{interpret_builtin_effects, BuiltinEffects};

    #[test]
    fn c10_effect_interpretation_is_side_effect_free_and_uses_builtin_targets() {
        assert_eq!(
            interpret_builtin_effects("ls", &["--".into(), "-secret".into()]).unwrap(),
            BuiltinEffects {
                reads: vec!["-secret".into()],
                writes: Vec::new(),
                deletes: Vec::new(),
                archive_expand: None,
            }
        );
        assert_eq!(
            interpret_builtin_effects("head", &["denied.txt".into(), "allowed.txt".into()])
                .unwrap()
                .reads,
            vec!["denied.txt"]
        );
        assert_eq!(
            interpret_builtin_effects("test", &["-s".into(), "empty-or-not.txt".into()])
                .unwrap()
                .reads,
            vec!["empty-or-not.txt"]
        );
    }
}
