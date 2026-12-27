//! C57/C58: the owned `sed` and `awk` language subsets, pinned against Code
//! Dweller's executed reference (62 rows, 57 exact matches and 5 documented
//! deltas).
//!
//! These are languages, not option sets: the accepted grammar is exactly the
//! executed boundary, and everything outside it refuses with the reference
//! wording. Plans are produced once, before authorization; execution consumes
//! them and touches only the declared effects.

use flint_core::{ErrorCode, FlintError};

fn unsupported(message: String) -> FlintError {
    FlintError::new(ErrorCode::UnsupportedConstruct, message)
}

// ---------------------------------------------------------------------------
// sed
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SedAtom {
    Line(usize),
    Last,
    Regex(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SedAddress {
    Atom(SedAtom),
    Range(SedAtom, SedAtom),
    RelativeRange(SedAtom, u64),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SedCommand {
    /// `s/PAT/REP/[flags]` with the delimiter already unescaped.
    Substitute {
        pattern: String,
        replacement: String,
        global: bool,
        ignore_case: bool,
    },
    Print,
    Delete,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SedClause {
    pub address: Option<SedAddress>,
    pub command: SedCommand,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SedPlan {
    pub quiet: bool,
    pub in_place: bool,
    /// `-i.bak`-style backup suffix (empty when none).
    pub backup_suffix: String,
    pub clauses: Vec<SedClause>,
}

fn sed_error(detail: &str) -> FlintError {
    unsupported(format!(
        "Flint does not support sed {detail}; rewrite using the supported batch-shell subset"
    ))
}

fn skip_sed_horizontal_space(bytes: &[u8], pos: &mut usize) {
    while *pos < bytes.len() && matches!(bytes[*pos], b' ' | b'\t') {
        *pos += 1;
    }
}

fn parse_sed_atom(text: &str, pos: &mut usize) -> Result<SedAtom, FlintError> {
    let bytes = text.as_bytes();
    match bytes[*pos] {
        b'$' => {
            *pos += 1;
            Ok(SedAtom::Last)
        }
        b'0'..=b'9' => {
            let start = *pos;
            while *pos < bytes.len() && bytes[*pos].is_ascii_digit() {
                *pos += 1;
            }
            let value: usize = text[start..*pos]
                .parse()
                .map_err(|_| sed_error("line address"))?;
            if value == 0 {
                return Err(sed_error("line address 0"));
            }
            Ok(SedAtom::Line(value))
        }
        b'/' => {
            *pos += 1;
            let start = *pos;
            while *pos < bytes.len() && bytes[*pos] != b'/' {
                *pos += 1;
            }
            if *pos >= bytes.len() {
                return Err(sed_error("unterminated /regex/ address"));
            }
            let pattern = text[start..*pos].to_string();
            *pos += 1;
            Ok(SedAtom::Regex(pattern))
        }
        _ => Err(sed_error("address")),
    }
}

fn parse_sed_address(text: &str, pos: &mut usize) -> Result<Option<SedAddress>, FlintError> {
    let bytes = text.as_bytes();
    skip_sed_horizontal_space(bytes, pos);
    if *pos >= bytes.len() || !matches!(bytes[*pos], b'0'..=b'9' | b'$' | b'/') {
        return Ok(None);
    }
    let first = parse_sed_atom(text, pos)?;
    skip_sed_horizontal_space(bytes, pos);
    if *pos < bytes.len() && bytes[*pos] == b',' {
        *pos += 1;
        skip_sed_horizontal_space(bytes, pos);
        if *pos >= bytes.len() {
            return Err(sed_error("range address"));
        }
        if bytes[*pos] == b'+' {
            *pos += 1;
            skip_sed_horizontal_space(bytes, pos);
            // GNU sed reads an unsigned decimal count modulo 2^64. A bare
            // '+' as the second address is its zero-count spelling.
            let mut count = 0u64;
            while let Some(digit @ b'0'..=b'9') = bytes.get(*pos).copied() {
                count = count.wrapping_mul(10).wrapping_add(u64::from(digit - b'0'));
                *pos += 1;
            }
            skip_sed_horizontal_space(bytes, pos);
            return Ok(Some(SedAddress::RelativeRange(first, count)));
        }
        let second = parse_sed_atom(text, pos)?;
        skip_sed_horizontal_space(bytes, pos);
        return Ok(Some(SedAddress::Range(first, second)));
    }
    Ok(Some(SedAddress::Atom(first)))
}

/// Parse an `s` command whose delimiter follows; unescape the delimiter
/// inside pattern and replacement.
fn parse_sed_substitute(text: &str, pos: &mut usize) -> Result<SedCommand, FlintError> {
    let bytes = text.as_bytes();
    let delim = *bytes
        .get(*pos)
        .filter(|byte| byte.is_ascii())
        .ok_or_else(|| sed_error("missing or non-ASCII s/// delimiter"))?;
    *pos += 1;
    // Two delimiter-terminated parts (pattern, replacement); the flags then
    // run to `;` or end-of-program — the executed `s/one/1/;s/two/2/` row
    // separates two s commands with `;` after the closing delimiter.
    let mut parts: Vec<String> = Vec::new();
    let mut current = String::new();
    while *pos < bytes.len() && parts.len() < 2 {
        let byte = bytes[*pos];
        if byte == b'\\' && *pos + 1 < bytes.len() {
            let next = text[*pos + 1..]
                .chars()
                .next()
                .expect("non-empty remainder");
            if next != char::from(delim) {
                current.push('\\');
            }
            current.push(next);
            *pos += 1 + next.len_utf8();
            continue;
        }
        if byte == delim {
            parts.push(std::mem::take(&mut current));
            *pos += 1;
            continue;
        }
        // Copy one full UTF-8 char.
        let ch = text[*pos..].chars().next().expect("non-empty remainder");
        current.push(ch);
        *pos += ch.len_utf8();
    }
    if parts.len() < 2 {
        return Err(sed_error("unterminated s/// command"));
    }
    let mut current = String::new();
    while *pos < bytes.len() && bytes[*pos] != b';' {
        let ch = text[*pos..].chars().next().expect("non-empty remainder");
        current.push(ch);
        *pos += ch.len_utf8();
    }
    let mut global = false;
    let mut ignore_case = false;
    for flag in current.chars() {
        match flag {
            'g' => global = true,
            'i' | 'I' => ignore_case = true,
            other => {
                return Err(unsupported(format!(
                    "Flint does not support sed s/// flag '{other}'; rewrite using the supported batch-shell subset"
                )))
            }
        }
    }
    Ok(SedCommand::Substitute {
        pattern: parts[0].clone(),
        replacement: parts[1].clone(),
        global,
        ignore_case,
    })
}

fn parse_sed_command(text: &str, pos: &mut usize) -> Result<SedCommand, FlintError> {
    match text.as_bytes().get(*pos) {
        Some(b's') => {
            *pos += 1;
            parse_sed_substitute(text, pos)
        }
        Some(b'p') => {
            *pos += 1;
            Ok(SedCommand::Print)
        }
        Some(b'd') => {
            *pos += 1;
            Ok(SedCommand::Delete)
        }
        _ => Err(unsupported(
            "Flint does not support this sed expression; rewrite using the supported batch-shell subset".to_string(),
        )),
    }
}

pub(crate) fn parse_sed_clauses(program: &str) -> Result<Vec<SedClause>, FlintError> {
    let mut clauses = Vec::new();
    let mut pos = 0usize;
    let mut missing_separator = false;
    let bytes = program.as_bytes();
    while pos < bytes.len() {
        if matches!(bytes[pos], b';' | b' ' | b'\t') {
            pos += 1;
            continue;
        }
        let address = parse_sed_address(program, &mut pos)?;
        skip_sed_horizontal_space(bytes, &mut pos);
        let command = parse_sed_command(program, &mut pos)?;
        clauses.push(SedClause { address, command });
        skip_sed_horizontal_space(bytes, &mut pos);
        missing_separator |= pos < bytes.len() && bytes[pos] != b';';
    }
    // Preserve the legacy grammar for older plans, but don't accept adjoining
    // commands such as '2,+1p3p' as new GNU relative-address syntax.
    if missing_separator
        && clauses
            .iter()
            .any(|c| matches!(c.address, Some(SedAddress::RelativeRange(_, _))))
    {
        return Err(sed_error("missing command separator"));
    }
    Ok(clauses)
}

/// The executed reference refuses a `p` clause without `-n` (auto-print
/// would emit matched lines twice) and refuses a command list that mixes
/// selection with substitution even under `-n`.
pub(crate) fn validate_sed_clauses(clauses: &[SedClause], quiet: bool) -> Result<(), FlintError> {
    let has_addressed_form = clauses.iter().any(|clause| match &clause.address {
        Some(SedAddress::Atom(atom)) => !matches!(atom, SedAtom::Line(_)),
        Some(SedAddress::Range(start, end)) => {
            !matches!(start, SedAtom::Line(_)) || !matches!(end, SedAtom::Line(_))
        }
        // A relative range does not relax the existing absolute numeric-delete guard.
        Some(SedAddress::RelativeRange(_, _)) | None => false,
    });
    if !has_addressed_form
        && clauses.iter().any(|clause| {
            clause.command == SedCommand::Delete
                && matches!(
                    &clause.address,
                    Some(SedAddress::Range(SedAtom::Line(_), SedAtom::Line(_)))
                )
        })
    {
        return Err(sed_error("numeric range deletion"));
    }
    let has_print = clauses.iter().any(|c| c.command == SedCommand::Print);
    let has_substitute = clauses
        .iter()
        .any(|c| matches!(c.command, SedCommand::Substitute { .. }));
    if has_print && has_substitute {
        return Err(unsupported(
            "Flint does not support this sed expression; rewrite using the supported batch-shell subset".to_string(),
        ));
    }
    if has_print && !quiet {
        if clauses.len() > 1 {
            return Err(unsupported(
                "Flint does not support sed multi-clause selection without -n (the reference also auto-prints); rewrite using the supported batch-shell subset".to_string(),
            ));
        }
        return Err(unsupported(
            "Flint does not support sed N,Mp without -n (the reference prints matched lines twice); rewrite using the supported batch-shell subset".to_string(),
        ));
    }
    Ok(())
}

type SedRegexes<'a> = std::collections::BTreeMap<(&'a str, bool), regex::bytes::Regex>;

fn compile_sed_regex<'a>(
    regexes: &mut SedRegexes<'a>,
    pattern: &'a str,
    ignore_case: bool,
) -> Result<(), FlintError> {
    if let std::collections::btree_map::Entry::Vacant(entry) = regexes.entry((pattern, ignore_case))
    {
        let translated = super::gnu_regex_to_rust("sed", pattern, false)?;
        let compiled = regex::bytes::RegexBuilder::new(&translated)
            .case_insensitive(ignore_case)
            .build()
            .map_err(|error| {
                FlintError::new(
                    ErrorCode::ExecutionFailed,
                    format!("sed: invalid expression: {error}"),
                )
            })?;
        entry.insert(compiled);
    }
    Ok(())
}

fn sed_replacement(raw: &str, capture_count: usize) -> Result<String, FlintError> {
    let mut text = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '&' => text.push_str("\x24{0}"),
            '$' => text.push_str("$$"),
            '\\' => match chars.next() {
                Some(digit @ '1'..='9') => {
                    if digit.to_digit(10).unwrap() as usize >= capture_count {
                        return Err(sed_error(&format!(
                            "backreference (no backreference support): \\{digit}"
                        )));
                    }
                    text.push('$');
                    text.push('{');
                    text.push(digit);
                    text.push('}');
                }
                Some('$') => text.push_str("$$"),
                Some('n') => text.push('\n'),
                Some(escaped) => text.push(escaped),
                None => text.push('\\'),
            },
            _ => text.push(ch),
        }
    }
    Ok(text)
}

fn atom_matches(
    regexes: &SedRegexes<'_>,
    atom: &SedAtom,
    line_number: usize,
    total_lines: usize,
    line: &[u8],
) -> bool {
    match atom {
        SedAtom::Line(value) => *value == line_number,
        SedAtom::Last => line_number == total_lines,
        SedAtom::Regex(pattern) => regexes[&(pattern.as_str(), false)].is_match(line),
    }
}

#[derive(Clone, Copy, Default)]
enum SedRangeState {
    #[default]
    Ready,
    AbsoluteActive,
    Through(u64),
    Finished,
}

impl SedRangeState {
    fn selects_relative(
        &mut self,
        start: &SedAtom,
        count: u64,
        number: usize,
        start_matches: impl FnOnce() -> bool,
    ) -> bool {
        if let Self::Through(end) = *self {
            if number as u64 >= end {
                *self = Self::Finished;
            }
            return true;
        }
        let starts = match start {
            // If an earlier 'd' skipped the start, GNU begins at the next
            // record that reaches this clause. A numeric range starts once.
            SedAtom::Line(n) => matches!(self, Self::Ready) && number >= *n,
            _ => start_matches(),
        };
        if starts {
            *self = if count == 0 {
                Self::Finished
            } else {
                Self::Through((number as u64).wrapping_add(count))
            };
        }
        starts
    }
}

fn range_matches(
    regexes: &SedRegexes<'_>,
    start: &SedAtom,
    end: &SedAtom,
    state: &mut SedRangeState,
    relative_program: bool,
    line_number: usize,
    total_lines: usize,
    line: &[u8],
) -> bool {
    if let (SedAtom::Line(start), SedAtom::Line(end)) = (start, end) {
        return (*start..=(*end).max(*start)).contains(&line_number);
    }
    if matches!(state, SedRangeState::AbsoluteActive) {
        // When a prior deletion skipped an absolute numeric end, GNU closes
        // the range WITHOUT emitting the later record (unlike a relative end).
        if let (true, SedAtom::Line(last)) = (relative_program, end) {
            if line_number >= *last {
                *state = SedRangeState::Finished;
            }
            return line_number <= *last;
        }
        if atom_matches(regexes, end, line_number, total_lines, line) {
            *state = SedRangeState::Finished;
        }
        return true;
    }
    let starts = match (relative_program, start) {
        (true, SedAtom::Line(n)) => matches!(state, SedRangeState::Ready) && line_number >= *n,
        _ => atom_matches(regexes, start, line_number, total_lines, line),
    };
    if starts {
        let active = match end {
            SedAtom::Line(end_line) => line_number < *end_line,
            SedAtom::Regex(_) => true,
            _ => !atom_matches(regexes, end, line_number, total_lines, line),
        };
        *state = if active {
            SedRangeState::AbsoluteActive
        } else {
            SedRangeState::Finished
        };
    }
    starts
}

pub(crate) fn run_sed<'a>(
    plan: &'a SedPlan,
    input: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<Vec<u8>, FlintError> {
    run_sed_files(plan, &[input], cancel_reason)
}

/// Execute one continuous sed stream made from separate file operands. Keep
/// each file's final unterminated record separate while line addresses and
/// range state continue across file boundaries.
pub(crate) fn run_sed_files<'a>(
    plan: &'a SedPlan,
    inputs: &[&[u8]],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<Vec<u8>, FlintError> {
    let mut regexes = SedRegexes::new();
    let mut replacements = Vec::with_capacity(plan.clauses.len());
    for clause in &plan.clauses {
        let mut compile_atom = |atom: &'a SedAtom| -> Result<(), FlintError> {
            if let SedAtom::Regex(pattern) = atom {
                compile_sed_regex(&mut regexes, pattern, false)?;
            }
            Ok(())
        };
        match &clause.address {
            None => {}
            Some(SedAddress::Atom(atom) | SedAddress::RelativeRange(atom, _)) => {
                compile_atom(atom)?
            }
            Some(SedAddress::Range(start, end)) => {
                compile_atom(start)?;
                compile_atom(end)?;
            }
        }
        let replacement = if let SedCommand::Substitute {
            pattern,
            replacement,
            ignore_case,
            ..
        } = &clause.command
        {
            compile_sed_regex(&mut regexes, pattern, *ignore_case)?;
            let captures = regexes[&(pattern.as_str(), *ignore_case)].captures_len();
            sed_replacement(replacement, captures)?
        } else {
            String::new()
        };
        replacements.push(replacement);
    }

    let records = inputs
        .iter()
        .flat_map(|input| input.split_inclusive(|byte| *byte == b'\n'));
    let mut total = 0;
    for _ in records.clone() {
        crate::api::check_cancellation(cancel_reason)?;
        total += 1;
    }
    let mut out = Vec::new();
    // Only newly accepted +N programs adopt GNU's skipped-address behavior
    // in adjacent absolute clauses. Preserve the previously qualified subset.
    let relative_program = plan
        .clauses
        .iter()
        .any(|c| matches!(c.address, Some(SedAddress::RelativeRange(_, _))));
    let mut range_states = vec![SedRangeState::default(); plan.clauses.len()];
    let mut previous_unterminated = false;
    for (index, record) in records.enumerate() {
        crate::api::check_cancellation(cancel_reason)?;
        let terminated = record.ends_with(b"\n");
        let mut text = record.strip_suffix(b"\n").unwrap_or(record).to_vec();
        let mut emit = |text: &[u8]| {
            if previous_unterminated {
                out.push(b'\n');
            }
            out.extend_from_slice(text);
            if terminated {
                out.push(b'\n');
            }
            previous_unterminated = !terminated;
        };
        let mut deleted = false;
        for (ci, (clause, replacement)) in plan.clauses.iter().zip(&replacements).enumerate() {
            let selected = match &clause.address {
                None => true,
                Some(SedAddress::Atom(atom)) => {
                    atom_matches(&regexes, atom, index + 1, total, &text)
                }
                Some(SedAddress::Range(start, end)) => range_matches(
                    &regexes,
                    start,
                    end,
                    &mut range_states[ci],
                    relative_program,
                    index + 1,
                    total,
                    &text,
                ),
                Some(SedAddress::RelativeRange(start, count)) => {
                    range_states[ci].selects_relative(start, *count, index + 1, || {
                        atom_matches(&regexes, start, index + 1, total, &text)
                    })
                }
            };
            if !selected {
                continue;
            }
            match &clause.command {
                SedCommand::Delete => {
                    deleted = true;
                    break;
                }
                SedCommand::Print => emit(&text),
                SedCommand::Substitute {
                    pattern,
                    global,
                    ignore_case,
                    ..
                } => {
                    let regex = &regexes[&(pattern.as_str(), *ignore_case)];
                    text = if *global {
                        regex
                            .replace_all(&text, replacement.as_bytes())
                            .into_owned()
                    } else {
                        regex.replace(&text, replacement.as_bytes()).into_owned()
                    };
                }
            }
        }
        if !plan.quiet && !deleted {
            emit(&text);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// awk
// ---------------------------------------------------------------------------

/// A runtime value: numbers format without a decimal point when integral.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AwkValue {
    Num(f64),
    Str(String),
    NumericText(String, f64),
}

impl AwkValue {
    fn numeric(&self) -> f64 {
        match self {
            AwkValue::Num(value) | AwkValue::NumericText(_, value) => *value,
            AwkValue::Str(text) => text.trim().parse::<f64>().unwrap_or(0.0),
        }
    }

    fn text(&self) -> String {
        match self {
            AwkValue::Num(value) => format_number(*value),
            AwkValue::Str(text) | AwkValue::NumericText(text, _) => text.clone(),
        }
    }

    fn truthy(&self) -> bool {
        match self {
            AwkValue::Num(value) | AwkValue::NumericText(_, value) => *value != 0.0,
            AwkValue::Str(text) => !text.is_empty(),
        }
    }
}

fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    if !value.is_finite() {
        return value.to_string();
    }
    // The default awk format is %.6g. Determine the exponent after rounding,
    // since rounding across a power of ten can switch the notation.
    let scientific = format!("{value:.5e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("scientific notation");
    let exponent: i32 = exponent.parse().expect("numeric exponent");
    if !(-4..6).contains(&exponent) {
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        format!("{mantissa}e{exponent:+03}")
    } else {
        let rendered = format!("{value:.precision$}", precision = (5 - exponent) as usize);
        if rendered.contains('.') {
            rendered
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        } else {
            rendered
        }
    }
}

/// One awk rule: BEGIN/END blocks or a per-record pattern with an optional
/// action (None means the default action: print the record).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AwkRule {
    Begin(Vec<AwkStmt>),
    End(Vec<AwkStmt>),
    PerRecord {
        pattern: Option<AwkExpr>,
        action: Option<Vec<AwkStmt>>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AwkStmt {
    Print(Vec<AwkExpr>),
    Assign {
        name: String,
        op: Option<AwkArithmetic>,
        value: AwkExpr,
    },
    Increment(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AwkArithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
}

impl AwkArithmetic {
    fn apply(self, left: f64, right: f64) -> f64 {
        match self {
            Self::Add => left + right,
            Self::Subtract => left - right,
            Self::Multiply => left * right,
            Self::Divide if right != 0.0 => left / right,
            Self::Remainder if right != 0.0 => left % right,
            Self::Divide | Self::Remainder => 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AwkRegex(regex::Regex);

impl PartialEq for AwkRegex {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_str() == other.0.as_str()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AwkExpr {
    Field(usize),
    LastField,
    Length,
    Nr,
    Fnr,
    Nf,
    Filename,
    Num(f64),
    Str(String),
    Var(String),
    Arithmetic(AwkArithmetic, Box<AwkExpr>, Box<AwkExpr>),
    Negative(Box<AwkExpr>),
    Concat(Box<AwkExpr>, Box<AwkExpr>),
    Equal(Box<AwkExpr>, Box<AwkExpr>),
    NotEqual(Box<AwkExpr>, Box<AwkExpr>),
    Less(Box<AwkExpr>, Box<AwkExpr>),
    Greater(Box<AwkExpr>, Box<AwkExpr>),
    LessEqual(Box<AwkExpr>, Box<AwkExpr>),
    GreaterEqual(Box<AwkExpr>, Box<AwkExpr>),
    And(Box<AwkExpr>, Box<AwkExpr>),
    Or(Box<AwkExpr>, Box<AwkExpr>),
    Match(AwkRegex),
    Negate(Box<AwkExpr>),
}

/// The record context an expression evaluates against.
pub(crate) struct AwkRecord<'a> {
    pub line: &'a str,
    pub fields: Vec<String>,
    pub nr: usize,
    pub fnr: usize,
    pub filename: &'a str,
}

fn awk_unsupported(program: &str) -> FlintError {
    unsupported(format!(
        "Flint does not support awk program '{program}'; supported: numeric line ranges; per-record patterns and print actions; or stateful rule lists with BEGIN/END, scalar assignment, arithmetic, comparisons, concatenation, and printing; rewrite using the supported batch-shell subset"
    ))
}

fn awk_identifier(token: &str) -> bool {
    let mut bytes = token.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn awk_literal_end(program: &str, start: usize, delimiter: u8) -> Result<usize, FlintError> {
    let bytes = program.as_bytes();
    let mut end = start + 1;
    while end < bytes.len() {
        match bytes[end] {
            b'\\' if end + 1 < bytes.len() => end += 2,
            value if value == delimiter => return Ok(end + 1),
            _ => end += 1,
        }
    }
    Err(awk_unsupported(program))
}

/// A slash starts an ERE where a value is expected, and divides otherwise.
fn awk_tokens(program: &str) -> Result<Vec<String>, FlintError> {
    let mut tokens: Vec<String> = Vec::new();
    let bytes = program.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let start = pos;
        let byte = bytes[pos];
        match byte {
            b' ' | b'\t' | b'\n' | b'\r' => {
                pos += 1;
                continue;
            }
            b'"' => pos = awk_literal_end(program, pos, b'"')?,
            b'/' if tokens.last().is_none_or(|previous| {
                matches!(
                    previous.as_str(),
                    "(" | "{"
                        | "}"
                        | ";"
                        | ","
                        | "!"
                        | "&&"
                        | "||"
                        | "="
                        | "=="
                        | "!="
                        | "<"
                        | ">"
                        | "<="
                        | ">="
                )
            }) =>
            {
                pos = awk_literal_end(program, pos, b'/')?
            }
            b'{' | b'}' | b'(' | b')' | b',' | b';' | b'$' => pos += 1,
            b'+' | b'-' | b'*' | b'/' | b'%' | b'=' | b'>' | b'<' | b'!' => {
                pos += 1;
                if bytes.get(pos) == Some(&b'=') || (byte == b'+' && bytes.get(pos) == Some(&b'+'))
                {
                    pos += 1;
                }
            }
            b'&' | b'|' if bytes.get(pos + 1) == Some(&byte) => pos += 2,
            b'0'..=b'9' | b'.'
                if byte.is_ascii_digit() || bytes.get(pos + 1).is_some_and(u8::is_ascii_digit) =>
            {
                pos += 1;
                while bytes
                    .get(pos)
                    .is_some_and(|byte| byte.is_ascii_digit() || *byte == b'.')
                {
                    pos += 1;
                }
                // An exponent belongs to a number only when it has digits.
                if matches!(bytes.get(pos), Some(b'e' | b'E')) {
                    let mut end = pos + 1;
                    if matches!(bytes.get(end), Some(b'+' | b'-')) {
                        end += 1;
                    }
                    let digits = end;
                    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
                        end += 1;
                    }
                    if end > digits {
                        pos = end;
                    }
                }
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                pos += 1;
                while bytes
                    .get(pos)
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                {
                    pos += 1;
                }
                let token = &program[start..pos];
                if matches!(
                    token,
                    "printf"
                        | "substr"
                        | "getline"
                        | "split"
                        | "index"
                        | "sprintf"
                        | "system"
                        | "exit"
                        | "next"
                        | "nextfile"
                        | "delete"
                        | "while"
                        | "for"
                        | "if"
                        | "else"
                        | "do"
                        | "match"
                        | "sub"
                        | "gsub"
                        | "tolower"
                        | "toupper"
                        | "function"
                        | "break"
                        | "continue"
                ) || (bytes.get(pos) == Some(&b'(') && token != "print")
                {
                    return Err(awk_unsupported(program));
                }
            }
            _ => return Err(awk_unsupported(program)),
        }
        tokens.push(program[start..pos].to_owned());
    }
    Ok(tokens)
}

fn awk_string(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => output.push('\n'),
            Some('r') => output.push('\r'),
            Some('t') => output.push('\t'),
            Some('b') => output.push('\x08'),
            Some('f') => output.push('\x0c'),
            Some('v') => output.push('\x0b'),
            Some(ch) => output.push(ch),
            None => output.push('\\'),
        }
    }
    output
}

struct AwkParser {
    tokens: Vec<String>,
    pos: usize,
    program: String,
}

impl AwkParser {
    fn peek(&self) -> Option<&String> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<String> {
        let token = self.tokens.get(self.pos).cloned();
        if token.is_some() {
            self.pos += 1;
        }
        token
    }

    fn expect(&mut self, token: &str) -> Result<(), FlintError> {
        if self.next().as_deref() == Some(token) {
            Ok(())
        } else {
            Err(awk_unsupported(&self.program))
        }
    }

    fn parse_program(&mut self) -> Result<Vec<AwkRule>, FlintError> {
        let mut rules = Vec::new();
        while self.pos < self.tokens.len() {
            // Rule separator tokens between rules.
            match self.peek().map(String::as_str) {
                Some(";") => {
                    self.pos += 1;
                    continue;
                }
                Some("BEGIN") => {
                    self.pos += 1;
                    let stmts = self.parse_block()?;
                    rules.push(AwkRule::Begin(stmts));
                }
                Some("END") => {
                    self.pos += 1;
                    let stmts = self.parse_block()?;
                    rules.push(AwkRule::End(stmts));
                }
                Some("{") => {
                    let stmts = self.parse_block()?;
                    rules.push(AwkRule::PerRecord {
                        pattern: None,
                        action: Some(stmts),
                    });
                }
                _ => {
                    let pattern = self.parse_pattern()?;
                    // A comma at pattern level is a range pattern: refused.
                    if self.peek().map(String::as_str) == Some(",") {
                        return Err(awk_unsupported(&self.program));
                    }
                    let action = if self.peek().map(String::as_str) == Some("{") {
                        Some(self.parse_block()?)
                    } else {
                        None
                    };
                    rules.push(AwkRule::PerRecord {
                        pattern: Some(pattern),
                        action,
                    });
                }
            }
        }
        Ok(rules)
    }

    fn parse_block(&mut self) -> Result<Vec<AwkStmt>, FlintError> {
        self.expect("{")?;
        let mut stmts = Vec::new();
        loop {
            match self.peek().map(String::as_str) {
                Some("}") => {
                    self.pos += 1;
                    return Ok(stmts);
                }
                Some(";") => {
                    self.pos += 1;
                }
                _ => {
                    stmts.push(self.parse_stmt()?);
                }
            }
        }
    }

    fn parse_stmt(&mut self) -> Result<AwkStmt, FlintError> {
        match self.peek().map(String::as_str) {
            Some("print") => {
                self.pos += 1;
                let mut args = Vec::new();
                if self.peek().is_some()
                    && !matches!(self.peek().map(String::as_str), Some(";") | Some("}"))
                {
                    args.push(self.parse_concat()?);
                    while self.peek().map(String::as_str) == Some(",") {
                        self.pos += 1;
                        // A `>` after a comma (or anywhere in print args) is
                        // output redirection: refused.
                        if self.peek().map(String::as_str) == Some(">") {
                            return Err(awk_unsupported(&self.program));
                        }
                        args.push(self.parse_concat()?);
                    }
                }
                // Redirection after the argument list.
                if self.peek().map(String::as_str) == Some(">") {
                    return Err(awk_unsupported(&self.program));
                }
                Ok(AwkStmt::Print(args))
            }
            _ => {
                let name = self.next().ok_or_else(|| awk_unsupported(&self.program))?;
                if !awk_identifier(&name)
                    || matches!(
                        name.as_str(),
                        "NR" | "FNR"
                            | "NF"
                            | "FILENAME"
                            | "length"
                            | "FS"
                            | "OFS"
                            | "RS"
                            | "ORS"
                            | "OFMT"
                            | "CONVFMT"
                    )
                {
                    return Err(awk_unsupported(&self.program));
                }
                let op = match self.next().as_deref() {
                    Some("=") => None,
                    Some("+=") => Some(AwkArithmetic::Add),
                    Some("-=") => Some(AwkArithmetic::Subtract),
                    Some("*=") => Some(AwkArithmetic::Multiply),
                    Some("/=") => Some(AwkArithmetic::Divide),
                    Some("%=") => Some(AwkArithmetic::Remainder),
                    Some("++") => return Ok(AwkStmt::Increment(name)),
                    _ => return Err(awk_unsupported(&self.program)),
                };
                let value = self.parse_concat()?;
                Ok(AwkStmt::Assign { name, op, value })
            }
        }
    }

    fn parse_pattern(&mut self) -> Result<AwkExpr, FlintError> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<AwkExpr, FlintError> {
        let mut left = self.parse_and()?;
        while self.peek().map(String::as_str) == Some("||") {
            self.pos += 1;
            let right = self.parse_and()?;
            left = AwkExpr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<AwkExpr, FlintError> {
        let mut left = self.parse_comparison()?;
        while self.peek().map(String::as_str) == Some("&&") {
            self.pos += 1;
            let right = self.parse_comparison()?;
            left = AwkExpr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<AwkExpr, FlintError> {
        let left = self.parse_concat()?;
        let op = self.peek().map(String::as_str).unwrap_or("");
        let construct = match op {
            "==" => AwkExpr::Equal,
            "!=" => AwkExpr::NotEqual,
            "<" => AwkExpr::Less,
            ">" => AwkExpr::Greater,
            "<=" => AwkExpr::LessEqual,
            ">=" => AwkExpr::GreaterEqual,
            _ => return Ok(left),
        };
        self.pos += 1;
        let right = self.parse_concat()?;
        Ok(construct(Box::new(left), Box::new(right)))
    }

    /// Concatenation: juxtaposed primaries join. Binds tighter than
    /// comparisons, looser than arithmetic.
    fn parse_concat(&mut self) -> Result<AwkExpr, FlintError> {
        let mut left = self.parse_additive()?;
        loop {
            match self.peek().map(String::as_str) {
                Some(";") | Some("{") | Some("}") | Some(",") | Some(")") | None => break,
                Some("==") | Some("!=") | Some("<") | Some(">") | Some("<=") | Some(">=")
                | Some("&&") | Some("||") => break,
                _ => {
                    let right = self.parse_additive()?;
                    left = AwkExpr::Concat(Box::new(left), Box::new(right));
                }
            }
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<AwkExpr, FlintError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            match self.peek().map(String::as_str) {
                Some("+") => {
                    self.pos += 1;
                    let right = self.parse_multiplicative()?;
                    left = AwkExpr::Arithmetic(AwkArithmetic::Add, Box::new(left), Box::new(right));
                }
                Some("-") => {
                    self.pos += 1;
                    let right = self.parse_multiplicative()?;
                    left = AwkExpr::Arithmetic(
                        AwkArithmetic::Subtract,
                        Box::new(left),
                        Box::new(right),
                    );
                }
                _ => return Ok(left),
            }
        }
    }

    fn parse_multiplicative(&mut self) -> Result<AwkExpr, FlintError> {
        let mut left = self.parse_unary()?;
        loop {
            match self.peek().map(String::as_str) {
                Some("*") => {
                    self.pos += 1;
                    let right = self.parse_unary()?;
                    left = AwkExpr::Arithmetic(
                        AwkArithmetic::Multiply,
                        Box::new(left),
                        Box::new(right),
                    );
                }
                Some("/") => {
                    self.pos += 1;
                    let right = self.parse_unary()?;
                    left =
                        AwkExpr::Arithmetic(AwkArithmetic::Divide, Box::new(left), Box::new(right));
                }
                Some("%") => {
                    self.pos += 1;
                    let right = self.parse_unary()?;
                    left = AwkExpr::Arithmetic(
                        AwkArithmetic::Remainder,
                        Box::new(left),
                        Box::new(right),
                    );
                }
                _ => return Ok(left),
            }
        }
    }

    fn parse_unary(&mut self) -> Result<AwkExpr, FlintError> {
        // Clone the peeked token so the match arms can mutate self.pos
        // without holding the borrow.
        let peeked = self.peek().cloned();
        match peeked.as_deref() {
            Some("-") => {
                self.pos += 1;
                Ok(AwkExpr::Negative(Box::new(self.parse_unary()?)))
            }
            Some("!") => {
                self.pos += 1;
                let inner = self.parse_unary()?;
                Ok(AwkExpr::Negate(Box::new(inner)))
            }
            Some(token) if token.starts_with('/') && token.ends_with('/') && token.len() >= 2 => {
                self.pos += 1;
                let pattern = token[1..token.len() - 1].replace(r"\/", "/");
                let regex = regex::Regex::new(&pattern).map_err(|error| {
                    FlintError::new(
                        ErrorCode::ExecutionFailed,
                        format!("awk: invalid regex: {error}"),
                    )
                })?;
                Ok(AwkExpr::Match(AwkRegex(regex)))
            }
            Some("$") => {
                self.pos += 1;
                let token = self.next().ok_or_else(|| awk_unsupported(&self.program))?;
                if token == "NF" {
                    return Ok(AwkExpr::LastField);
                }
                let field: usize = token.parse().map_err(|_| awk_unsupported(&self.program))?;
                Ok(AwkExpr::Field(field))
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<AwkExpr, FlintError> {
        let token = self.next().ok_or_else(|| awk_unsupported(&self.program))?;
        match token.as_str() {
            "NR" => Ok(AwkExpr::Nr),
            "FNR" => Ok(AwkExpr::Fnr),
            "length" => Ok(AwkExpr::Length),
            "BEGIN" | "END" | "print" => Err(awk_unsupported(&self.program)),
            "NF" => Ok(AwkExpr::Nf),
            "FILENAME" => Ok(AwkExpr::Filename),
            "(" => {
                let inner = self.parse_or()?;
                self.expect(")")?;
                Ok(inner)
            }
            _ => {
                if token.starts_with('"') && token.ends_with('"') && token.len() >= 2 {
                    return Ok(AwkExpr::Str(awk_string(&token[1..token.len() - 1])));
                }
                if let Ok(value) = token.parse::<f64>() {
                    return Ok(AwkExpr::Num(value));
                }
                if awk_identifier(&token) {
                    return Ok(AwkExpr::Var(token));
                }
                Err(awk_unsupported(&self.program))
            }
        }
    }
}

pub(crate) fn parse_awk_rules(program: &str) -> Result<Vec<AwkRule>, FlintError> {
    let tokens = awk_tokens(program)?;
    let mut parser = AwkParser {
        tokens,
        pos: 0,
        program: program.to_string(),
    };
    let rules = parser.parse_program()?;
    if parser.pos != parser.tokens.len() {
        return Err(awk_unsupported(program));
    }
    Ok(rules)
}

fn field_value(record: &AwkRecord, index: usize) -> AwkValue {
    let text = if index == 0 {
        record.line
    } else {
        record
            .fields
            .get(index - 1)
            .map(String::as_str)
            .unwrap_or_default()
    };
    match text.trim().parse::<f64>() {
        Ok(number) if number.is_finite() => AwkValue::NumericText(text.to_owned(), number),
        _ => AwkValue::Str(text.to_owned()),
    }
}

fn eval_expr(
    expr: &AwkExpr,
    record: Option<&AwkRecord>,
    vars: &mut std::collections::BTreeMap<String, AwkValue>,
) -> AwkValue {
    match expr {
        AwkExpr::Field(index) => {
            let Some(record) = record else {
                return AwkValue::Str(String::new());
            };
            field_value(record, *index)
        }
        AwkExpr::LastField => record
            .map(|record| field_value(record, record.fields.len()))
            .unwrap_or_else(|| AwkValue::Str(String::new())),
        AwkExpr::Length => {
            AwkValue::Num(record.map_or(0, |record| record.line.chars().count()) as f64)
        }
        AwkExpr::Nr => AwkValue::Num(record.map(|r| r.nr).unwrap_or(0) as f64),
        AwkExpr::Fnr => AwkValue::Num(record.map(|r| r.fnr).unwrap_or(0) as f64),
        AwkExpr::Nf => AwkValue::Num(record.map(|r| r.fields.len()).unwrap_or(0) as f64),
        AwkExpr::Filename => {
            AwkValue::Str(record.map(|r| r.filename.to_string()).unwrap_or_default())
        }
        AwkExpr::Num(value) => AwkValue::Num(*value),
        AwkExpr::Str(text) => AwkValue::Str(text.clone()),
        AwkExpr::Var(name) => vars
            .get(name)
            .cloned()
            .unwrap_or(AwkValue::Str(String::new())),
        AwkExpr::Arithmetic(op, left, right) => AwkValue::Num(op.apply(
            eval_expr(left, record, vars).numeric(),
            eval_expr(right, record, vars).numeric(),
        )),
        AwkExpr::Negative(inner) => AwkValue::Num(-eval_expr(inner, record, vars).numeric()),
        AwkExpr::Concat(left, right) => {
            let text = format!(
                "{}{}",
                eval_expr(left, record, vars).text(),
                eval_expr(right, record, vars).text()
            );
            AwkValue::Str(text)
        }
        AwkExpr::Equal(left, right) => compare_values(left, right, record, vars, |ordering| {
            ordering == std::cmp::Ordering::Equal
        }),
        AwkExpr::NotEqual(left, right) => compare_values(left, right, record, vars, |ordering| {
            ordering != std::cmp::Ordering::Equal
        }),
        AwkExpr::Less(left, right) => compare_values(left, right, record, vars, |ordering| {
            ordering == std::cmp::Ordering::Less
        }),
        AwkExpr::Greater(left, right) => compare_values(left, right, record, vars, |ordering| {
            ordering == std::cmp::Ordering::Greater
        }),
        AwkExpr::LessEqual(left, right) => compare_values(left, right, record, vars, |ordering| {
            ordering != std::cmp::Ordering::Greater
        }),
        AwkExpr::GreaterEqual(left, right) => {
            compare_values(left, right, record, vars, |ordering| {
                ordering != std::cmp::Ordering::Less
            })
        }
        AwkExpr::And(left, right) => AwkValue::Num(
            if eval_expr(left, record, vars).truthy() && eval_expr(right, record, vars).truthy() {
                1.0
            } else {
                0.0
            },
        ),
        AwkExpr::Or(left, right) => AwkValue::Num(
            if eval_expr(left, record, vars).truthy() || eval_expr(right, record, vars).truthy() {
                1.0
            } else {
                0.0
            },
        ),
        AwkExpr::Match(pattern) => {
            let Some(record) = record else {
                return AwkValue::Num(0.0);
            };
            AwkValue::Num(if pattern.0.is_match(record.line) {
                1.0
            } else {
                0.0
            })
        }
        AwkExpr::Negate(inner) => AwkValue::Num(if eval_expr(inner, record, vars).truthy() {
            0.0
        } else {
            1.0
        }),
    }
}

fn compare_values(
    left: &AwkExpr,
    right: &AwkExpr,
    record: Option<&AwkRecord>,
    vars: &mut std::collections::BTreeMap<String, AwkValue>,
    accept: impl Fn(std::cmp::Ordering) -> bool,
) -> AwkValue {
    let left_value = eval_expr(left, record, vars);
    let right_value = eval_expr(right, record, vars);
    // Literal strings keep their text type even when they resemble numbers.
    let ordering = if is_numeric_value(&left_value) && is_numeric_value(&right_value) {
        left_value
            .numeric()
            .partial_cmp(&right_value.numeric())
            .unwrap_or(std::cmp::Ordering::Equal)
    } else {
        left_value.text().cmp(&right_value.text())
    };
    AwkValue::Num(if accept(ordering) { 1.0 } else { 0.0 })
}

fn is_numeric_value(value: &AwkValue) -> bool {
    match value {
        AwkValue::Num(_) | AwkValue::NumericText(_, _) => true,
        AwkValue::Str(_) => false,
    }
}

/// Split a record into fields: default whitespace splitting, or a single
/// custom separator character when `-F` was given.
pub(crate) fn split_awk_fields(line: &str, separator: Option<char>) -> Vec<String> {
    match separator {
        Some(sep) => line.split(sep).map(|field| field.to_string()).collect(),
        None => line
            .split_whitespace()
            .map(|field| field.to_string())
            .collect(),
    }
}

/// Execute the parsed rules over ordered files. Program state and NR span the
/// complete invocation; FNR restarts for each input, and BEGIN/END each run
/// once. `-` is used as the filename for stdin.
pub(crate) fn run_awk(
    rules: &[AwkRule],
    inputs: &[(String, String)],
    separator: Option<char>,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
    execute_end: bool,
) -> Result<String, FlintError> {
    let mut output = String::new();
    let mut vars = std::collections::BTreeMap::new();
    // BEGIN blocks run before any record.
    for rule in rules {
        if let AwkRule::Begin(stmts) = rule {
            run_stmts(stmts, None, &mut vars, &mut output);
        }
    }
    let mut total = 0usize;
    let mut last_line = "";
    let mut last_filename = inputs.last().map_or("-", |(filename, _)| filename.as_str());
    let mut last_fnr = 0usize;
    for (filename, input) in inputs {
        last_filename = filename;
        last_fnr = 0;
        for (index, line) in input.split_terminator('\n').enumerate() {
            crate::api::check_cancellation(cancel_reason)?;
            total += 1;
            last_fnr = index + 1;
            last_line = line;
            let fields = split_awk_fields(line, separator);
            let record = AwkRecord {
                line,
                fields,
                nr: total,
                fnr: last_fnr,
                filename,
            };
            for rule in rules {
                if let AwkRule::PerRecord { pattern, action } = rule {
                    let matches = match pattern {
                        Some(expr) => eval_expr(expr, Some(&record), &mut vars).truthy(),
                        None => true,
                    };
                    if matches {
                        match action {
                            Some(stmts) => run_stmts(stmts, Some(&record), &mut vars, &mut output),
                            None => output.push_str(&format!("{}\n", record.line)),
                        }
                    }
                }
            }
        }
    }
    // END blocks run after all records; $0/NR/fields hold the LAST record.
    let last_fields = split_awk_fields(last_line, separator);
    let end_record = AwkRecord {
        line: last_line,
        fields: last_fields,
        nr: total,
        fnr: last_fnr,
        filename: last_filename,
    };
    if execute_end {
        for rule in rules {
            if let AwkRule::End(stmts) = rule {
                run_stmts(stmts, Some(&end_record), &mut vars, &mut output);
            }
        }
    }
    Ok(output)
}

fn run_stmts(
    stmts: &[AwkStmt],
    record: Option<&AwkRecord>,
    vars: &mut std::collections::BTreeMap<String, AwkValue>,
    output: &mut String,
) {
    for stmt in stmts {
        match stmt {
            AwkStmt::Print(args) => {
                if args.is_empty() {
                    // Bare `print` prints $0 (or "" outside records).
                    let text = record.map(|r| r.line.to_string()).unwrap_or_default();
                    output.push_str(&text);
                } else {
                    // Comma-separated arguments join with a space; a single
                    // argument's concatenations join with nothing.
                    let mut rendered = String::new();
                    for (index, arg) in args.iter().enumerate() {
                        if index > 0 {
                            rendered.push(' ');
                        }
                        rendered.push_str(&eval_expr(arg, record, vars).text());
                    }
                    output.push_str(&rendered);
                }
                output.push('\n');
            }
            AwkStmt::Assign { name, op, value } => {
                let value = eval_expr(value, record, vars);
                let updated = match op {
                    Some(op) => {
                        let current = vars.get(name).map_or(0.0, AwkValue::numeric);
                        AwkValue::Num(op.apply(current, value.numeric()))
                    }
                    None => value,
                };
                vars.insert(name.clone(), updated);
            }
            AwkStmt::Increment(name) => {
                let current = vars
                    .get(name)
                    .cloned()
                    .unwrap_or(AwkValue::Str(String::new()));
                let updated = AwkValue::Num(current.numeric() + 1.0);
                vars.insert(name.clone(), updated);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// argv layer
// ---------------------------------------------------------------------------

/// A parsed `sed` command line: plan plus operand presence.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SedInvocation {
    pub plan: SedPlan,
    pub has_program: bool,
    pub files: Vec<String>,
}

/// A parsed `awk` command line: rules plus operand presence.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AwkInvocation {
    pub rules: Vec<AwkRule>,
    pub has_program: bool,
    pub files: Vec<String>,
    pub separator: Option<char>,
}

impl AwkInvocation {
    /// A BEGIN-only program does not open any input files. Keep effect
    /// declaration and execution on the same interpretation.
    pub(crate) fn reads_input(&self) -> bool {
        self.rules
            .iter()
            .any(|rule| !matches!(rule, AwkRule::Begin(_)))
    }
}

/// The executed flag guard: -n/--quiet/--silent and -i/--in-place (with
/// attached-suffix spellings normalized to a captured backup suffix); -e and
/// every other dash token refuses with the reference wording.
pub(crate) fn parse_sed_args(args: &[String]) -> Result<SedInvocation, FlintError> {
    let mut quiet = false;
    let mut in_place = false;
    let mut backup_suffix = String::new();
    let mut program: Option<String> = None;
    let mut files = Vec::new();
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
        } else if !options || arg == "-" {
            if program.is_none() {
                program = Some(arg.clone());
            } else {
                files.push(arg.clone());
            }
        } else if arg == "-n" || arg == "--quiet" || arg == "--silent" {
            quiet = true;
        } else if arg == "-i" || arg == "--in-place" {
            in_place = true;
        } else if let Some(suffix) = arg.strip_prefix("--in-place=") {
            in_place = true;
            backup_suffix = suffix.to_string();
        } else if arg == "-e" || arg.starts_with("-e") {
            return Err(unsupported(
                "Flint does not support sed flag -e (supported: -n --quiet --silent -i --in-place); rewrite using the supported batch-shell subset".to_string(),
            ));
        } else if let Some(suffix) = arg.strip_prefix("-i") {
            in_place = true;
            backup_suffix = suffix.to_string();
        } else if arg.starts_with('-') {
            return Err(unsupported(format!(
                "Flint does not support sed flag {arg} (supported: -n --quiet --silent -i --in-place); rewrite using the supported batch-shell subset"
            )));
        } else if program.is_none() {
            program = Some(arg.clone());
        } else {
            files.push(arg.clone());
        }
    }
    let mut plan = SedPlan {
        quiet,
        in_place,
        backup_suffix,
        clauses: Vec::new(),
    };
    let has_program = program.is_some();
    if let Some(text) = program {
        plan.clauses = parse_sed_clauses(&text)?;
        validate_sed_clauses(&plan.clauses, plan.quiet)?;
    }
    Ok(SedInvocation {
        plan,
        has_program,
        files,
    })
}

/// awk has NO flag guard: `-F` (attached or paired) sets the field
/// separator, every other leading-dash token is silently skipped, and the
/// remaining operands are PROGRAM followed by input files.
pub(crate) fn parse_awk_args(args: &[String]) -> Result<AwkInvocation, FlintError> {
    let mut separator: Option<char> = None;
    let mut program: Option<String> = None;
    let mut files = Vec::new();
    let mut options = true;
    let mut index = 0usize;
    while index < args.len() {
        let arg = &args[index];
        if options && arg == "--" {
            options = false;
        } else if !options {
            if program.is_none() {
                program = Some(arg.clone());
            } else {
                files.push(arg.clone());
            }
        } else if arg == "-F" {
            // Paired spelling: the next token is the separator value.
            index += 1;
            if index < args.len() {
                separator = args[index].chars().next();
            }
        } else if let Some(rest) = arg.strip_prefix("-F") {
            separator = rest.chars().next();
        } else if arg.starts_with('-') && arg.len() > 1 {
            // Silently skipped (the executed --quack and -v rows).
        } else if program.is_none() {
            program = Some(arg.clone());
        } else {
            files.push(arg.clone());
        }
        index += 1;
    }
    let mut rules = Vec::new();
    let has_program = program.is_some();
    if let Some(text) = program {
        rules = parse_awk_rules(&text)?;
    }
    Ok(AwkInvocation {
        rules,
        has_program,
        files,
        separator,
    })
}
