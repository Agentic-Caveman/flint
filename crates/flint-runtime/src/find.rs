//! `find` expression semantics, transferred from the pinned embedded
//! implementation (Code Dweller @ 03a5761, certificates find-expression 40/40
//! and find-time-window 52/52 minus the timezone-dependent `-newermt`, which
//! is deferred until this workspace adopts a local-time dependency).
//!
//! One parsed tree — `FindExpr` — is the only interpretation: operator
//! precedence is GNU's (`!` binds tightest, then AND by juxtaposition or
//! explicit `-a`, then `-o`), evaluation short-circuits exactly like the
//! reference, `-prune` suppresses descent when it is EVALUATED for an entry,
//! and the implicit `-print` wraps the WHOLE expression when no action other
//! than `-prune` appears anywhere in it.
//!
//! Output formatting is part of the contract: each match prints the display
//! path built from the start point as written (`.` yields `./sub/file`),
//! traversal visits entries in sorted order per directory for determinism.

use crate::filesystem::FileSystem;
use flint_core::{ErrorCode, FlintError};
use std::path::Path;
use std::time::SystemTime;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindExpr {
    True,
    And(Box<FindExpr>, Box<FindExpr>),
    Or(Box<FindExpr>, Box<FindExpr>),
    Not(Box<FindExpr>),
    Predicate(FindPredicate),
    Prune,
    Print,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindPredicate {
    Name { pattern: String, insensitive: bool },
    Path { pattern: String, insensitive: bool },
    Type(char),
    Mtime(std::cmp::Ordering, u64),
    Mmin(std::cmp::Ordering, u64),
    Size(std::cmp::Ordering, u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedFind {
    pub starts: Vec<String>,
    pub expr: FindExpr,
    pub max_depth: Option<usize>,
    pub default_print: bool,
}

fn parse_numeric_comparison(raw: &str) -> Option<(std::cmp::Ordering, &str)> {
    if let Some(rest) = raw.strip_prefix('+') {
        Some((std::cmp::Ordering::Greater, rest))
    } else if let Some(rest) = raw.strip_prefix('-') {
        Some((std::cmp::Ordering::Less, rest))
    } else {
        Some((std::cmp::Ordering::Equal, raw))
    }
}

fn begins_expression(word: &str) -> bool {
    word.starts_with('-') || word == "(" || word == ")" || word == "!"
}

/// `-o`/`-or` and `)` END an implicit AND-chain; they start with expression
/// characters but bind looser than juxtaposition.
fn continues_conjunction(word: &str) -> bool {
    begins_expression(word) && !matches!(word, "-o" | "-or" | ")")
}

struct FindParser<'a> {
    args: &'a [String],
    pos: usize,
}

impl<'a> FindParser<'a> {
    fn peek(&self) -> Option<&'a str> {
        self.args.get(self.pos).map(String::as_str)
    }

    fn bump(&mut self) -> Option<&'a str> {
        let word = self.peek();
        if word.is_some() {
            self.pos += 1;
        }
        word
    }

    fn take_value(&mut self, flag: &str) -> Result<String, FlintError> {
        self.pos += 1;
        let value = self.args.get(self.pos).cloned().ok_or_else(|| {
            FlintError::new(
                ErrorCode::ParseError,
                format!("find: missing argument to '{flag}'"),
            )
        })?;
        self.pos += 1;
        Ok(value)
    }

    fn parse(mut self) -> Result<ValidatedFind, FlintError> {
        let mut starts = Vec::new();
        while let Some(word) = self.peek() {
            if begins_expression(word) {
                break;
            }
            starts.push(self.bump().unwrap().to_string());
        }
        if starts.is_empty() {
            starts.push(".".to_string());
        }

        let mut max_depth = None;
        let mut saw_action = false;
        let expr = parse_or(
            &mut self,
            &mut max_depth,
            &mut saw_action,
            false,
        )?;
        if let Some(trailing) = self.peek() {
            let message = if trailing.starts_with('-') || trailing == ")" {
                format!("find: unexpected argument '{trailing}' after the expression")
            } else {
                format!("find: paths must precede expression: '{trailing}'")
            };
            return Err(FlintError::new(ErrorCode::UnsupportedConstruct, message));
        }
        Ok(ValidatedFind {
            starts,
            expr,
            max_depth,
            default_print: !saw_action,
        })
    }
}

fn parse_or(
    parser: &mut FindParser<'_>,
    max_depth: &mut Option<usize>,
    saw_action: &mut bool,
    nested: bool,
) -> Result<FindExpr, FlintError> {
    let mut left = parse_and(parser, max_depth, saw_action, nested)?;
    loop {
        match parser.peek() {
            Some(")") if nested => break,
            Some("-o") | Some("-or") => {
                parser.bump();
                let right = parse_and(parser, max_depth, saw_action, nested)?;
                left = FindExpr::Or(Box::new(left), Box::new(right));
            }
            _ => break,
        }
    }
    Ok(left)
}

fn parse_and(
    parser: &mut FindParser<'_>,
    max_depth: &mut Option<usize>,
    saw_action: &mut bool,
    nested: bool,
) -> Result<FindExpr, FlintError> {
    let mut left = parse_not(parser, max_depth, saw_action)?;
    loop {
        match parser.peek() {
            Some(")") if nested => break,
            Some("-a") | Some("-and") => {
                parser.bump();
                let right = parse_not(parser, max_depth, saw_action)?;
                left = FindExpr::And(Box::new(left), Box::new(right));
            }
            Some(word) if continues_conjunction(word) => {
                let right = parse_not(parser, max_depth, saw_action)?;
                left = FindExpr::And(Box::new(left), Box::new(right));
            }
            _ => break,
        }
    }
    Ok(left)
}

fn parse_not(
    parser: &mut FindParser<'_>,
    max_depth: &mut Option<usize>,
    saw_action: &mut bool,
) -> Result<FindExpr, FlintError> {
    match parser.peek() {
        Some("!") | Some("-not") => {
            parser.bump();
            let inner = parse_not(parser, max_depth, saw_action)?;
            Ok(FindExpr::Not(Box::new(inner)))
        }
        _ => parse_primary(parser, max_depth, saw_action),
    }
}

fn parse_primary(
    parser: &mut FindParser<'_>,
    max_depth: &mut Option<usize>,
    saw_action: &mut bool,
) -> Result<FindExpr, FlintError> {
    let Some(word) = parser.peek().map(str::to_string) else {
        return Err(FlintError::new(
            ErrorCode::UnsupportedConstruct,
            "find: expected an expression",
        ));
    };
    match word.as_str() {
        "(" => {
            parser.bump();
            let inner = parse_or(parser, max_depth, saw_action, true)?;
            match parser.bump() {
                Some(")") => Ok(inner),
                _ => Err(FlintError::new(
                    ErrorCode::UnsupportedConstruct,
                    "find: expected ')'",
                )),
            }
        }
        "-print" => {
            parser.bump();
            *saw_action = true;
            Ok(FindExpr::Print)
        }
        "-prune" => {
            parser.bump();
            Ok(FindExpr::Prune)
        }
        "-name" | "-iname" | "-path" | "-ipath" => {
            let insensitive = word.starts_with("-i");
            let pattern = parser.take_value(&word)?;
            let predicate = if word.starts_with("-name") {
                FindPredicate::Name { pattern, insensitive }
            } else {
                FindPredicate::Path { pattern, insensitive }
            };
            Ok(FindExpr::Predicate(predicate))
        }
        "-type" => {
            let value = parser.take_value(&word)?;
            match value.chars().next().filter(|kind| matches!(kind, 'f' | 'd')) {
                Some(kind) => Ok(FindExpr::Predicate(FindPredicate::Type(kind))),
                None => Err(FlintError::new(
                    ErrorCode::UnsupportedOption,
                    format!("find -type supports f and d only, got {value}"),
                )),
            }
        }
        // A global option wherever it appears: bounds the whole traversal and
        // the last occurrence wins. No positional warning on this host's
        // reference build.
        "-maxdepth" => {
            let value = parser.take_value(&word)?;
            *max_depth = value.parse().ok();
            Ok(FindExpr::True)
        }
        "-mtime" => {
            let value = parser.take_value(&word)?;
            let (ordering, digits) = parse_numeric_comparison(&value).unwrap();
            let days: u64 = digits.parse().map_err(|_| {
                FlintError::new(ErrorCode::ParseError, format!("find: invalid -mtime value {value}"))
            })?;
            Ok(FindExpr::Predicate(FindPredicate::Mtime(ordering, days)))
        }
        "-mmin" => {
            let value = parser.take_value(&word)?;
            let (ordering, digits) = parse_numeric_comparison(&value).unwrap();
            let minutes: u64 = digits.parse().map_err(|_| {
                FlintError::new(ErrorCode::ParseError, format!("find: invalid -mmin value {value}"))
            })?;
            Ok(FindExpr::Predicate(FindPredicate::Mmin(ordering, minutes)))
        }
        "-size" => {
            let value = parser.take_value(&word)?;
            let (ordering, body) = parse_numeric_comparison(&value).unwrap();
            let (digits, unit) = body
                .split_at(body.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(body.len()));
            let count: u64 = digits.parse().map_err(|_| {
                FlintError::new(ErrorCode::ParseError, format!("find: invalid -size value {value}"))
            })?;
            let bytes = match unit {
                "" | "b" => count * 512,
                "c" => count,
                "k" => count * 1024,
                "M" => count * 1024 * 1024,
                "G" => count * 1024 * 1024 * 1024,
                other => {
                    return Err(FlintError::new(
                        ErrorCode::UnsupportedOption,
                        format!("find -size unit {other} is not supported"),
                    ))
                }
            };
            Ok(FindExpr::Predicate(FindPredicate::Size(ordering, bytes)))
        }
        "-exec" | "-execdir" | "-delete" | "-ok" => Err(FlintError::new(
            ErrorCode::PolicyDenied,
            format!("find {word} is denied: find only enumerates; pipe into xargs instead"),
        )
        .construct("policy")),
        "-printf" => Err(FlintError::new(
            ErrorCode::UnsupportedConstruct,
            "find -printf is deferred: its format language needs byte-exact cross-platform timestamp rendering; -print (the default) still names every selected path",
        )),
        other if !other.starts_with('-') => Err(FlintError::new(
            ErrorCode::UnsupportedConstruct,
            format!("find: paths must precede expression: '{other}'"),
        )),
        other => Err(FlintError::new(
            ErrorCode::UnsupportedOption,
            format!(
                "find does not support {other}; supported: [paths] -name -iname -path -ipath -type f|d -maxdepth -mtime -mmin -size \\( expr \\) ! -not -a -o -print -prune"
            ),
        )),
    }
}

pub fn parse_find(args: &[String]) -> Result<ValidatedFind, FlintError> {
    FindParser { args, pos: 0 }.parse()
}

struct FindEntry<'a> {
    display: &'a str,
    file_name: &'a str,
    is_dir: bool,
    len: u64,
    modified: Option<SystemTime>,
}

struct FindEval<'a> {
    entry: FindEntry<'a>,
    now: SystemTime,
    pruned: bool,
    out: &'a mut Vec<u8>,
}

impl FindEval<'_> {
    fn eval(&mut self, expr: &FindExpr) -> bool {
        match expr {
            FindExpr::True => true,
            FindExpr::And(l, r) => self.eval(l) && self.eval(r),
            FindExpr::Or(l, r) => self.eval(l) || self.eval(r),
            FindExpr::Not(i) => !self.eval(i),
            FindExpr::Prune => {
                // Returns true always; when the entry is a directory the
                // walker sees `pruned` and stops descending. The side effect
                // fires whenever this node is evaluated, even under a
                // negation whose boolean result this true feeds.
                self.pruned = true;
                true
            }
            FindExpr::Print => {
                self.out.extend_from_slice(self.entry.display.as_bytes());
                self.out.push(b'\n');
                true
            }
            FindExpr::Predicate(p) => self.predicate(p),
        }
    }

    fn predicate(&mut self, predicate: &FindPredicate) -> bool {
        match predicate {
            FindPredicate::Name { pattern, insensitive } => {
                if *insensitive {
                    glob_match(&pattern.to_lowercase(), &self.entry.file_name.to_lowercase())
                } else {
                    glob_match(pattern, self.entry.file_name)
                }
            }
            FindPredicate::Path { pattern, insensitive } => {
                let display = self.entry.display.replace('\\', "/");
                if *insensitive {
                    glob_match(&pattern.to_lowercase(), &display.to_lowercase())
                } else {
                    glob_match(pattern, &display)
                }
            }
            FindPredicate::Type(kind) => match kind {
                'f' => !self.entry.is_dir,
                _ => self.entry.is_dir,
            },
            // Days truncate before comparing (the classic contract); a file
            // modified 2.7 days ago counts as 2 days old.
            FindPredicate::Mtime(ordering, days) => {
                age_in(self.entry.modified, self.now, 86_400)
                    .unwrap_or(0)
                    .cmp(days)
                    == *ordering
            }
            // Minutes compare elapsed time at full precision on this host's
            // reference (pinned against Git Bash findutils 4.10): `+n`/`-n`
            // test raw elapsed time against n*60, bare `n` selects the
            // whole-minute window ending at n.
            FindPredicate::Mmin(ordering, minutes) => {
                let Some(age) = self
                    .entry
                    .modified
                    .and_then(|modified| self.now.duration_since(modified).ok())
                else {
                    return false;
                };
                let upper = std::time::Duration::from_secs(minutes.saturating_mul(60));
                let lower = upper.saturating_sub(std::time::Duration::from_secs(60));
                match ordering {
                    std::cmp::Ordering::Greater => age > upper,
                    std::cmp::Ordering::Less => age < upper,
                    std::cmp::Ordering::Equal => age >= lower && age < upper,
                }
            }
            FindPredicate::Size(ordering, bytes) => {
                if self.entry.is_dir {
                    return false;
                }
                self.entry.len.cmp(bytes) == *ordering
            }
        }
    }
}

fn age_in(modified: Option<SystemTime>, now: SystemTime, unit_secs: u64) -> Option<u64> {
    now.duration_since(modified?)
        .ok()
        .map(|age| age.as_secs() / unit_secs)
}

/// `find`-style glob over a single string: `*`, `?`, `[set]`, `[a-c]`,
/// `[!set]` — carried verbatim from the certified embedded implementation so
/// `-name` cannot disagree with the proofs that were earned against it.
fn glob_match(pattern: &str, value: &str) -> bool {
    let pattern = pattern.chars().collect::<Vec<_>>();
    let value = value.chars().collect::<Vec<_>>();
    let mut table = vec![vec![false; value.len() + 1]; pattern.len() + 1];
    table[0][0] = true;
    let mut row = 1usize;
    let mut pattern_index = 0usize;
    while pattern_index < pattern.len() {
        let (token_width, matcher): (usize, Box<dyn Fn(char) -> bool>) =
            match pattern[pattern_index] {
                '*' => (1, Box::new(|_| true)),
                '?' => (1, Box::new(|_| true)),
                '[' => {
                    let close = pattern[pattern_index + 1..]
                        .iter()
                        .position(|ch| *ch == ']')
                        .map(|offset| offset + pattern_index + 1);
                    match close {
                        Some(close) => {
                            let set: Vec<char> =
                                pattern[pattern_index + 1..close].to_vec();
                            (
                                close - pattern_index + 1,
                                Box::new(move |ch| char_set_matches(&set, ch)),
                            )
                        }
                        None => (1, Box::new(|ch| ch == '[')),
                    }
                }
                literal => (1, Box::new(move |ch| ch == literal)),
            };
        let star = pattern[pattern_index] == '*';
        for column in 0..=value.len() {
            table[row][column] = if star {
                table[row - 1][column] || (column > 0 && table[row][column - 1])
            } else {
                column > 0
                    && table[row - 1][column - 1]
                    && matcher(value[column - 1])
            };
        }
        pattern_index += token_width;
        row += 1;
    }
    table[row - 1][value.len()]
}

/// `[abc]`, `[a-c]`, `[!abc]`, `[^abc]`.
fn char_set_matches(set: &[char], ch: char) -> bool {
    let (negated, set) = if set.first() == Some(&'!') || set.first() == Some(&'^') {
        (true, &set[1..])
    } else {
        (false, set)
    };
    let mut matched = false;
    let mut index = 0usize;
    while index < set.len() {
        if index + 2 < set.len() && set[index + 1] == '-' {
            if (set[index]..=set[index + 2]).contains(&ch) {
                matched = true;
            }
            index += 3;
        } else {
            if set[index] == ch {
                matched = true;
            }
            index += 1;
        }
    }
    matched != negated
}

/// Walk every start point under the workspace containment of `fs`.
pub fn run_find(
    fs: &FileSystem,
    cwd: &Path,
    validated: &ValidatedFind,
) -> Result<Vec<u8>, FlintError> {
    let now = SystemTime::now();
    let mut out = Vec::new();
    for start in &validated.starts {
        let trimmed = start.trim_end_matches(['/', '\\']);
        walk(fs, cwd, trimmed, 0, validated, now, &mut out)?;
    }
    Ok(out)
}

fn walk(
    fs: &FileSystem,
    cwd: &Path,
    display: &str,
    depth: usize,
    validated: &ValidatedFind,
    now: SystemTime,
    out: &mut Vec<u8>,
) -> Result<(), FlintError> {
    let metadata = fs.metadata(cwd, Path::new(display)).map_err(|error| {
        FlintError::new(error.code.clone(), format!("walk metadata '{display}': {}", error))
    })?;
    let is_dir = metadata.is_dir();
    let owned_name = Path::new(display)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| display.to_string());
    let mut eval = FindEval {
        entry: FindEntry {
            display,
            file_name: &owned_name,
            is_dir,
            len: metadata.len(),
            modified: metadata.modified().ok(),
        },
        now,
        pruned: false,
        out,
    };
    if eval.eval(&validated.expr) && validated.default_print {
        eval.out.extend_from_slice(display.as_bytes());
        eval.out.push(b'\n');
    }
    if !is_dir || eval.pruned {
        return Ok(());
    }
    if validated.max_depth.is_some_and(|max| depth >= max) {
        return Ok(());
    }
    let mut entries = fs.read_dir(cwd, Path::new(display)).map_err(|error| {
        FlintError::new(error.code.clone(), format!("walk read_dir '{display}': {}", error))
    })?;
    entries.sort();
    for child in entries {
        let name = child
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let child_display = format!("{display}/{name}");
        walk(fs, cwd, &child_display, depth + 1, validated, now, out)?;
    }
    Ok(())
}
