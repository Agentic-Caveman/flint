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
            let target = args.first().map(String::as_str).unwrap_or(".");
            let next = if Path::new(target).is_absolute() {
                PathBuf::from(target)
            } else {
                cwd.join(target)
            };
            let next = filesystem.resolve_existing(cwd, &next)?;
            if !filesystem.metadata(cwd, &next)?.is_dir() {
                return Err(FlintError::new(
                    ErrorCode::IoDenied,
                    format!("not a directory: {}", next.display()),
                ));
            }
            Ok(output(Vec::new(), 0, &next))
        }
        "cat" => {
            let mut out = Vec::new();
            if args.is_empty() {
                out.extend(input);
            } else {
                for path in args {
                    if path.starts_with('-') {
                        return Err(unsupported_option(path));
                    }
                    out.extend(read_path(filesystem, path, cwd)?);
                }
            }
            Ok(output(out, 0, cwd))
        }
        "head" | "tail" => {
            let mut count = 10usize;
            let mut bytes_mode = false;
            let mut paths = Vec::new();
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
                    x => paths.push(x.to_string()),
                }
                i += 1;
            }
            let data = if paths.is_empty() {
                input.to_vec()
            } else {
                read_path(filesystem, &paths[0], cwd)?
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
            let mut paths = Vec::new();
            for arg in args {
                match arg.as_str() {
                    "-l" => line = true,
                    "-w" => word = true,
                    "-c" => byte = true,
                    x if x.starts_with('-') => return Err(unsupported_option(x)),
                    x => paths.push(x),
                }
            }
            let data = if let Some(path) = paths.first() {
                read_path(filesystem, path, cwd)?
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
            vals.push(paths.first().cloned().unwrap_or_default().to_string());
            Ok(output(format!("{}\n", vals.join(" ")).into_bytes(), 0, cwd))
        }
        "diff" => {
            if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) {
                return Err(unsupported_option(option));
            }
            if args.len() != 2 {
                return Err(FlintError::new(ErrorCode::ParseError, "diff requires two files"));
            }
            let left = match read_path(filesystem, &args[0], cwd) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return Ok(output_with_stderr(
                        format!("diff: {}: unable to read\n", args[0]).into_bytes(),
                        2,
                        cwd,
                    ))
                }
            };
            let right = match read_path(filesystem, &args[1], cwd) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return Ok(output_with_stderr(
                        format!("diff: {}: unable to read\n", args[1]).into_bytes(),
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
            let path = &args[1];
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
            let mut paths = Vec::new();
            for arg in args {
                match arg.as_str() {
                    "-r" => reverse = true,
                    "-n" => numeric = true,
                    "-u" => unique = true,
                    x if x.starts_with('-') => return Err(unsupported_option(x)),
                    x => paths.push(x),
                }
            }
            let data = if let Some(path) = paths.first() {
                read_path(filesystem, path, cwd)?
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
            let mut paths = Vec::new();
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
                    x => paths.push(x.to_string()),
                }
            }
            let pattern = pattern
                .ok_or_else(|| FlintError::new(ErrorCode::ParseError, "grep requires a pattern"))?;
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
            let mut source = input.to_vec();
            if let Some(path) = paths.first() {
                let p = filesystem.resolve_existing(cwd, Path::new(path))?;
                if filesystem.metadata(cwd, &p)?.is_dir() && recursive {
                    source = Vec::new();
                    for entry in crate::search::find(
                        filesystem,
                        cwd,
                        &p,
                        None,
                        Some(crate::search::EntryType::File),
                        None,
                    )? {
                        source.extend(filesystem.read(cwd, &entry)?);
                    }
                } else {
                    source = filesystem.read(cwd, &p)?;
                }
            }
            let mut out = Vec::new();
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
                    if number {
                        out.extend(format!("{}:", idx + 1).as_bytes());
                    }
                    out.extend(line);
                }
            }
            Ok(output(out.clone(), if out.is_empty() { 1 } else { 0 }, cwd))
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
            let (data, label) = if let Some(path) = args.first() {
                (read_path(filesystem, path, cwd)?, path.as_str())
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
        "ls" => {
            let mut all = false;
            let mut one = false;
            let mut paths = Vec::new();
            for arg in args {
                match arg.as_str() {
                    "-a" => all = true,
                    "-1" => one = true,
                    "-a1" | "-1a" => { all = true; one = true; }
                    x if x.starts_with('-') => return Err(unsupported_option(x)),
                    x => paths.push(x),
                }
            }
            let p = paths
                .first()
                .map(|x| cwd.join(x))
                .unwrap_or_else(|| cwd.to_path_buf());
            let mut entries: Vec<String> = filesystem.read_dir(cwd, &p)?
                .into_iter()
                .filter(|entry| all || !entry.file_name().unwrap_or_default().to_string_lossy().starts_with('.'))
                .map(|entry| entry.file_name().unwrap_or_default().to_string_lossy().into_owned())
                .collect();
            entries.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            let sep = if one { "\n" } else { "\t" };
            Ok(output(
                format!("{}\n", entries.join(sep)).into_bytes(),
                0,
                cwd,
            ))
        }
        "mkdir" => {
            let mut parents = false;
            let mut paths = Vec::new();
            for arg in args {
                if arg == "-p" {
                    parents = true
                } else if arg.starts_with('-') {
                    return Err(unsupported_option(arg));
                } else {
                    paths.push(arg);
                }
            }
            let mut mutations = Vec::new();
            for path in paths {
                mutations.push(filesystem.create_dir(cwd, Path::new(path), parents)?);
            }
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "touch" => {
            let mut mutations = Vec::new();
            for path in args {
                if path.starts_with('-') {
                    return Err(unsupported_option(path));
                }
                mutations.push(filesystem.touch(cwd, Path::new(path))?);
            }
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "rm" => {
            let mut force = false; let mut recursive = false; let mut paths = Vec::new();
            for arg in args { match arg.as_str() { "-f" => force = true, "-r" => recursive = true, "-rf" | "-fr" => { force = true; recursive = true; }, value if value.starts_with('-') => return Err(unsupported_option(value)), value => paths.push(value) } }
            let mut mutations = Vec::new();
            for path in paths { mutations.push(filesystem.remove(cwd, Path::new(path), recursive, force)?); }
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "cp" => {
            let mut recursive = false; let mut paths = Vec::new();
            for arg in args { if arg == "-r" { recursive = true; } else if arg.starts_with('-') { return Err(unsupported_option(arg)); } else { paths.push(arg); } }
            if paths.len() != 2 { return Err(FlintError::new(ErrorCode::ParseError, "cp requires source and destination")); }
            let mutations = filesystem.copy(cwd, Path::new(paths[0]), Path::new(paths[1]), recursive)?;
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "mv" => {
            if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) { return Err(unsupported_option(option)); }
            if args.len() != 2 { return Err(FlintError::new(ErrorCode::ParseError, "mv requires source and destination")); }
            let mutations = filesystem.rename(cwd, Path::new(&args[0]), Path::new(&args[1]))?;
            let mut result = output(Vec::new(), 0, cwd); result.mutations = mutations; Ok(result)
        }
        "find" => {
            let mut roots = Vec::new(); let mut name = None; let mut entry_type = None; let mut max_depth = None; let mut index = 0;
            while index < args.len() { match args[index].as_str() {
                "-name" => { index += 1; name = Some(args.get(index).ok_or_else(|| FlintError::new(ErrorCode::ParseError, "find -name requires a pattern"))?.as_str()); }
                "-type" => { index += 1; entry_type = Some(crate::search::parse_type(args.get(index).ok_or_else(|| FlintError::new(ErrorCode::ParseError, "find -type requires f or d"))?)?); }
                "-maxdepth" => { index += 1; max_depth = Some(args.get(index).ok_or_else(|| FlintError::new(ErrorCode::ParseError, "find -maxdepth requires a number"))?.parse().map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid find maxdepth"))?); }
                "-a" => {}
                value if value.starts_with('-') => return Err(unsupported_option(value)),
                value => roots.push(value),
            } index += 1; }
            if roots.is_empty() { roots.push("."); }
            let mut found = Vec::new();
            for root in roots { found.extend(crate::search::find(filesystem, cwd, Path::new(root), name, entry_type, max_depth)?); }
            found.sort(); found.dedup();
            let display_root = filesystem.resolve_existing(cwd, Path::new("."))?;
            let mut bytes = found
                .into_iter()
                .map(|path| {
                    let relative = path.strip_prefix(&display_root).unwrap_or(&path);
                    if relative.as_os_str().is_empty() {
                        ".".to_string()
                    } else {
                        relative.to_string_lossy().into_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
                .into_bytes();
            if !bytes.is_empty() { bytes.push(b'\n'); }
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
                [operator, path] if matches!(operator.as_str(), "-e" | "-f" | "-d" | "-s") => match filesystem.metadata(cwd, Path::new(path)) { Ok(metadata) => match operator.as_str() { "-e" => true, "-f" => metadata.is_file(), "-d" => metadata.is_dir(), "-s" => metadata.len() > 0, _ => false }, Err(_) => false },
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
                let result = run_builtin(&plan.command, &invocation, &[], cwd, filesystem)?;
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
