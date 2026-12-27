use crate::api::check_cancellation;
use crate::filesystem::FileSystem;
use flint_core::{ErrorCode, FlintError, IoFailure};
use md5::Md5;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[path = "cat_format.rs"]
mod cat_format;
#[path = "printf_format.rs"]
mod printf_format;
#[path = "sort_keys.rs"]
mod sort_keys;
#[path = "text_coreutils.rs"]
mod text_coreutils;
pub(crate) use text_coreutils::diff_files;
#[path = "sed_awk.rs"]
mod sed_awk;

pub const FOUNDATION_BUILTINS: &[&str] = &[
    "printf",
    "echo",
    "pwd",
    "cd",
    "export",
    "unset",
    "cat",
    "ls",
    "mkdir",
    "rm",
    "cp",
    "mv",
    "touch",
    "head",
    "tail",
    "nl",
    "comm",
    "paste",
    "rev",
    // C56 DOS/Windows alias heads (as in Code Dweller's executed reference).
    // They dispatch through their POSIX
    // equivalents' machinery; slash tokens stay operands, never flags.
    "move",
    "ren",
    "rename",
    "copy",
    "del",
    "erase",
    "md",
    "dir",
    "findstr",
    "cut",
    "tr",
    "tee",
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
    "md5sum",
    "fetch",
    "curl",
    "wget",
    "tar",
    "zip",
    "unzip",
    ":",
    "true",
    "false",
    // C42 command discovery and environment.
    "which",
    "type",
    "env",
    // C43 time and sequence.
    "sleep",
    "date",
    "seq",
    // C43 sleep-cancellation interplay (full semantics are C47's batch).
    "timeout",
    // C30 shell builtins and path words.
    "basename",
    "dirname",
    "exit",
    "[",
    // C45 filesystem metadata and disk-space queries.
    "df",
    "realpath",
    "readlink",
    "stat",
    // C46 process inspection and scoped signaling.
    "ps",
    "kill",
    // C57/C58 owned language boundaries.
    "sed",
    "awk",
];

#[derive(Debug, Clone)]
pub struct BuiltinOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub code: i32,
    pub cwd: PathBuf,
    pub mutations: Vec<PathBuf>,
}

impl BuiltinOutput {
    pub(crate) fn output_bytes(&self) -> u64 {
        (self.stdout.len() as u64).saturating_add(self.stderr.len() as u64)
    }
}

/// GNU xargs keeps running the remaining batches after a child fails and reports a
/// single aggregate status: 123 if any invoked child exited nonzero. Propagating
/// the child's own code, or stopping at the first failure, both diverge from the
/// reference, so every xargs dispatch site shares this constant.
pub const XARGS_CHILD_FAILURE_STATUS: i32 = 123;

pub struct XargsPlan {
    pub command: String,
    pub invocations: Vec<Vec<String>>,
    pub parse_error: Option<String>,
}

fn parse_xargs_count(value: Option<&str>) -> Result<usize, FlintError> {
    value
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|value| *value > 0)
        .ok_or_else(|| {
            FlintError::new(
                ErrorCode::ParseError,
                "xargs -n requires a positive integer",
            )
        })
}

fn parse_xargs_token(value: Option<&str>) -> Result<String, FlintError> {
    value
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            FlintError::new(
                ErrorCode::ParseError,
                "xargs -I requires a nonempty replacement token",
            )
        })
}

pub fn plan_xargs(args: &[String], input: &[u8]) -> Result<XargsPlan, FlintError> {
    let mut nul = false;
    let mut max_args = None;
    let mut replace_token: Option<String> = None;
    let mut no_run_if_empty = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-0" | "--null" => nul = true,
            // GNU `xargs -r` / `--no-run-if-empty`: with no input items the child
            // is not run at all, including the implicit `echo` default.
            "-r" | "--no-run-if-empty" => no_run_if_empty = true,
            "-n" => {
                index += 1;
                max_args = Some(parse_xargs_count(args.get(index).map(String::as_str))?);
            }
            "-I" => {
                index += 1;
                replace_token = Some(parse_xargs_token(args.get(index).map(String::as_str))?);
            }
            value if value.starts_with("-n") && value.len() > 2 => {
                max_args = Some(parse_xargs_count(Some(&value[2..]))?);
            }
            value if value.starts_with("-I") && value.len() > 2 => {
                replace_token = Some(parse_xargs_token(Some(&value[2..]))?);
            }
            "--" => {
                index += 1;
                break;
            }
            value if value.starts_with('-') && value.len() > 1 => {
                return Err(unsupported_option(value))
            }
            _ => break,
        }
        index += 1;
    }
    if max_args == Some(0) {
        return Err(FlintError::new(
            ErrorCode::ParseError,
            "xargs -n requires a positive count",
        ));
    }
    // GNU xargs runs `echo` when no child command is given. Use `.get(..)` so an
    // omitted command (index == args.len()) yields an empty fixed-arg list rather
    // than panicking on the `index + 1` slice.
    let command = args
        .get(index)
        .cloned()
        .unwrap_or_else(|| "echo".to_string());
    let fixed: &[String] = args.get(index + 1..).unwrap_or(&[]);
    let text = String::from_utf8_lossy(input);
    let (values, parse_error) = if nul {
        (
            text.split_terminator('\0').map(str::to_owned).collect(),
            None,
        )
    } else {
        parse_xargs_items(&text, replace_token.is_some())
    };

    // Empty input is the case the reference pins hardest. `-r` and `-I` both
    // produce zero invocations; otherwise GNU still runs the child exactly once
    // with only its fixed arguments (the default `echo` prints one newline).
    let invocations = if values.is_empty() {
        if (no_run_if_empty && parse_error.is_none())
            || replace_token.is_some()
            || parse_error.is_some()
        {
            Vec::new()
        } else {
            vec![fixed.to_vec()]
        }
    } else if let Some(token) = &replace_token {
        values
            .iter()
            .map(|item| {
                fixed
                    .iter()
                    .map(|arg| arg.replace(token.as_str(), item))
                    .collect()
            })
            .collect()
    } else {
        let chunk_size = max_args.unwrap_or(values.len()).max(1);
        values
            .chunks(chunk_size)
            .map(|chunk| {
                let mut invocation = fixed.to_vec();
                invocation.extend_from_slice(chunk);
                invocation
            })
            .collect()
    };
    Ok(XargsPlan {
        command,
        invocations,
        parse_error,
    })
}

// xargs input uses quote and backslash grouping; it is not shell expansion.
fn parse_xargs_items(input: &str, by_line: bool) -> (Vec<String>, Option<String>) {
    let mut items = Vec::new();
    let mut token = String::new();
    let mut started = false;
    let mut quote = None;
    let mut escape = false;

    let mut characters = input.chars().peekable();
    let mut native_path = false;
    while let Some(ch) = characters.next() {
        if escape {
            token.push(ch);
            started = true;
            escape = false;
            continue;
        }
        if let Some(delimiter) = quote {
            if ch == delimiter {
                quote = None;
                continue;
            }
            if ch != '\n' {
                token.push(ch);
                continue;
            }
            return (items, Some(unmatched_xargs_quote(delimiter)));
        }
        match ch {
            '\\' => {
                let bytes = token.as_bytes();
                let drive_prefix =
                    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
                let unc_prefix = !started && characters.peek() == Some(&'\\');
                native_path |= cfg!(windows) && (drive_prefix || unc_prefix);
                if native_path
                    && characters
                        .peek()
                        .is_none_or(|next| !matches!(next, ' ' | '\t'))
                {
                    token.push(ch);
                } else {
                    escape = true;
                }
                started = true;
            }
            '\'' | '"' => {
                quote = Some(ch);
                started = true;
            }
            '\n' | ' ' | '\t' | '\r' | '\x0b' | '\x0c' if !by_line => {
                if started {
                    items.push(std::mem::take(&mut token));
                    started = false;
                    native_path = false;
                }
            }
            '\n' => {
                if started {
                    items.push(std::mem::take(&mut token));
                    started = false;
                    native_path = false;
                }
            }
            ' ' | '\t' if by_line && !started => {}
            _ => {
                token.push(ch);
                started = true;
            }
        }
    }

    if let Some(delimiter) = quote {
        return (items, Some(unmatched_xargs_quote(delimiter)));
    }
    if escape {
        token.push('\\');
    }
    if started {
        items.push(token);
    }
    (items, None)
}

fn unmatched_xargs_quote(delimiter: char) -> String {
    let kind = if delimiter == '\'' {
        "single"
    } else {
        "double"
    };
    format!(
        "xargs: unmatched {kind} quote; by default quotes are special to xargs unless you use the -0 option\n"
    )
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
/// C56: the DOS `del`/`erase` alias plan. Unlike `rm`, authorization declares
/// only the top operand paths as Delete -- never tree contents, even when
/// `-r` is given (CD's del|erase gate authorizes path-Delete only; the
/// recursive removal happens inside the filesystem layer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DelPlan {
    pub(crate) recursive: bool,
    pub(crate) force: bool,
    pub(crate) paths: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct BuiltinEffects {
    pub(crate) reads: Vec<String>,
    pub(crate) writes: Vec<String>,
    pub(crate) deletes: Vec<String>,
    pub(crate) archive_expand: Option<(String, String)>,
    pub(crate) find_plan: Option<crate::find::ValidatedFind>,
    /// D-15 / C28: the ordered `cat` operand list, pseudo-inputs included.
    ///
    /// `-`, `/dev/stdin`, and `/dev/null` are inputs, not filesystem paths, so
    /// they are modelled here instead of in `reads`. That keeps
    /// authorization honest (C11) while preserving operand order, which is what
    /// makes `cat a - b` interleave stdin at its written position.
    pub(crate) cat_plan: Option<CatPlan>,
    pub(crate) head_tail_plan: Option<HeadTailPlan>,
    pub(crate) wc_plan: Option<WcPlan>,
    pub(crate) stdin_is_file: bool,
    pub(crate) sort_plan: Option<SortPlan>,
    pub(crate) uniq_plan: Option<text_coreutils::UniqPlan>,
    pub(crate) cut_plan: Option<text_coreutils::CutPlan>,
    pub(crate) tr_plan: Option<text_coreutils::TrPlan>,
    pub(crate) tee_plan: Option<text_coreutils::TeePlan>,
    pub(crate) sed_plan: Option<sed_awk::SedInvocation>,
    pub(crate) awk_plan: Option<sed_awk::AwkInvocation>,
    pub(crate) grep_plan: Option<GrepPlan>,
    pub(crate) ls_plan: Option<LsPlan>,
    pub(crate) mkdir_plan: Option<MkdirPlan>,
    pub(crate) touch_plan: Option<TouchPlan>,
    pub(crate) rm_plan: Option<RmPlan>,
    pub(crate) cp_plan: Option<CpPlan>,
    pub(crate) transfer_plan: Option<TransferPlan>,
    pub(crate) mv_plan: Option<MvPlan>,
    pub(crate) del_plan: Option<DelPlan>,
    pub(crate) diff_plan: Option<DiffPlan>,
    pub(crate) du_plan: Option<DuPlan>,
    pub(crate) du_snapshot: Option<DuTraversalSnapshot>,
    pub(crate) sha256_plan: Option<HashPlan>,
    pub(crate) test_plan: Option<TestPlan>,
    pub(crate) test_negated: bool,
    /// C44 text utilities. These read operands but never write, so only their
    /// reads are declared for authorization.
    pub(crate) nl_plan: Option<NlPlan>,
    pub(crate) comm_plan: Option<CommPlan>,
    pub(crate) paste_plan: Option<PastePlan>,
    pub(crate) rev_plan: Option<RevPlan>,
    pub(crate) cd_target: Option<String>,
    pub(crate) cd_path: Option<CdPathPlan>,
    pub(crate) pwd_logical_cwd: Option<PathBuf>,
    cd_failure: Option<(i32, &'static str)>,
    cd_print_destination: bool,
    // C42/C43. `env` and `timeout` dispatch children through the runtime, so
    // their plans are read by `FlintRuntime::execute`; the rest execute
    // directly from their argv.
    pub(crate) env_plan: Option<EnvPlan>,
    pub(crate) date_plan: Option<DatePlan>,
    pub(crate) seq_plan: Option<SeqPlan>,
    pub(crate) timeout_plan: Option<TimeoutPlan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CdPathPlan {
    pub(crate) path: PathBuf,
    pub(crate) logical: PathBuf,
    pub(crate) discarded: Vec<PathBuf>,
}

/// Keep the shell-visible path separate from the resolved cwd, while retaining
/// every traversed component that `..` would otherwise erase on Windows.
pub(crate) fn plan_cd_path(cwd: &Path, logical_cwd: &Path, value: &str) -> CdPathPlan {
    use std::path::Component;

    let value = if value.is_empty() { "." } else { value };
    let operand = PathBuf::from(value.replace('/', std::path::MAIN_SEPARATOR_STR));
    let raw = crate::filesystem::absolute(cwd, &operand);
    let relative =
        !operand.has_root() && !matches!(operand.components().next(), Some(Component::Prefix(_)));
    let map_physical = |path: &Path| {
        if relative {
            if let Ok(suffix) = path.strip_prefix(logical_cwd) {
                return cwd.join(suffix);
            }
        }
        path.to_path_buf()
    };

    let mut logical = if relative {
        logical_cwd.to_path_buf()
    } else {
        PathBuf::new()
    };
    if !relative && operand.has_root() && !operand.is_absolute() {
        if let Some(Component::Prefix(prefix)) = logical_cwd.components().next() {
            logical.push(prefix.as_os_str());
        }
    }

    let mut parent = false;
    let mut discarded = Vec::new();
    for component in operand.components() {
        match component {
            Component::ParentDir => {
                parent = true;
                if matches!(logical.components().next_back(), Some(Component::Normal(_))) {
                    // The current logical cwd is already verified shell state;
                    // newly traversed components still need a read check.
                    if !relative || !logical_cwd.starts_with(&logical) {
                        discarded.push(map_physical(&logical));
                    }
                    logical.pop();
                }
            }
            Component::CurDir => {}
            _ => logical.push(component.as_os_str()),
        }
    }

    let path = if parent { map_physical(&logical) } else { raw };
    CdPathPlan {
        path,
        logical,
        discarded,
    }
}

/// One `cat` input operand, in the order the user wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CatInput {
    /// `-` or `/dev/stdin`: the command's own stdin.
    Stdin,
    /// `/dev/null`: an input that is always empty. Not a filesystem read.
    Empty,
    /// An ordinary operand: a real filesystem read, and authorized as one.
    File(String),
}

/// The interpretation `cat` will execute.
///
/// An EMPTY operand list means "no operand given", which reads stdin — a
/// different thing from a list containing only `/dev/null`, which reads
/// nothing. Keeping the two distinct is why this is a plan and not a bool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatPlan {
    format: cat_format::Options,
    pub(crate) inputs: Vec<CatInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SliceCount {
    Take(usize),
    ExceptLast(usize),
    From(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeadTailPlan {
    pub(crate) count: SliceCount,
    pub(crate) bytes_mode: bool,
    pub(crate) paths: Vec<String>,
}

/// The filesystem reads a list of C44 text inputs implies.
///
/// `Stdin` contributes nothing: it is the command's own input, so authorizing a
/// path for it would authorize a read nothing performs.
fn declared_text_reads(inputs: &[TextInput]) -> Vec<String> {
    inputs
        .iter()
        .filter_map(|input| match input {
            TextInput::Stdin => None,
            TextInput::File(path) => Some(path.clone()),
        })
        .collect()
}

/// Expand a `paste -d` delimiter list into separator strings.
///
/// The four escapes verified against GNU coreutils 8.32 are supported. Any
/// other backslash form -- an unknown letter, a digit starting an octal escape,
/// or a trailing backslash -- is refused rather than silently reinterpreted. An
/// empty list is meaningful: it yields empty separators, which is not the same
/// as falling back to a tab.
fn expand_delimiters(raw: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = raw.chars();
    while let Some(value) = chars.next() {
        if value != '\\' {
            out.push(value.to_string());
            continue;
        }
        match chars.next() {
            Some('t') => out.push("\t".to_string()),
            Some('n') => out.push("\n".to_string()),
            Some('r') => out.push("\r".to_string()),
            Some('\\') => out.push("\\".to_string()),
            Some(other) if other.is_ascii_digit() => {
                return Err(format!(
                    "delimiter list contains an unsupported octal escape: \\{other}"
                ))
            }
            Some(other) => {
                return Err(format!(
                    "delimiter list contains an unsupported escape: \\{other}"
                ))
            }
            None => return Err("delimiter list ends with an unescaped backslash".to_string()),
        }
    }
    Ok(out)
}

/// The separator for a given gap between fields.
///
/// The list cycles, so `-d ab` alternates gaps, and an empty list yields empty
/// separators rather than silently reverting to a tab.
fn separator_at(delimiters: &[String], position: usize) -> &str {
    if delimiters.is_empty() {
        return "";
    }
    delimiters[position % delimiters.len()].as_str()
}

fn parse_nl_plan(args: &[String]) -> NlPlan {
    // Options are walked explicitly rather than stripped: stripping would
    // silently swallow an unknown option and would also read `-ba` as a flag
    // after `--`, where it is a filename.
    let mut number_all = false;
    let mut inputs = Vec::new();
    let mut refusal = None;
    let mut options = true;
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        if options && arg == "--" {
            options = false;
            index += 1;
            continue;
        }
        if options && arg == "-ba" {
            number_all = true;
            index += 1;
            continue;
        }
        if options && arg.len() > 1 && arg.starts_with('-') && arg != "-" {
            refusal = Some(format!("nl: unrecognized option '{arg}'\n"));
            break;
        }
        inputs.push(if arg == "-" {
            TextInput::Stdin
        } else {
            TextInput::File(arg.to_string())
        });
        index += 1;
    }
    if inputs.is_empty() && refusal.is_none() {
        inputs.push(TextInput::Stdin);
    }
    NlPlan {
        number_all,
        inputs,
        refusal,
    }
}

/// One `comm` input plus the two-deep line history GNU keeps for it.
///
/// The history is required because at end-of-file the last two lines are
/// re-checked: an unpairable line may have been discovered since the previous
/// refill, which is what activates the order check.
struct CommInput {
    lines: TextLines,
    current: Option<Vec<u8>>,
    previous: Option<Vec<u8>>,
    before_previous: Option<Vec<u8>>,
    warned: bool,
}

enum TextLines {
    Stdin,
    File(std::vec::IntoIter<Vec<u8>>),
}

impl TextLines {
    fn read(
        filesystem: &FileSystem,
        cwd: &Path,
        input: &TextInput,
        cancel_reason: Option<&std::sync::atomic::AtomicU8>,
    ) -> Result<Result<Self, OperandFailure>, FlintError> {
        match input {
            TextInput::Stdin => Ok(Ok(Self::Stdin)),
            TextInput::File(path) => {
                match text_coreutils::read_input(filesystem, cwd, Some(path), &[])? {
                    Err(failure) => Ok(Err(failure)),
                    Ok(bytes) => {
                        let mut records = Vec::new();
                        for line in text_coreutils::byte_records(&bytes) {
                            check_cancellation(cancel_reason)?;
                            records.push(line.to_vec());
                        }
                        Ok(Ok(Self::File(records.into_iter())))
                    }
                }
            }
        }
    }

    fn next<'a>(&mut self, stdin: &mut impl Iterator<Item = &'a [u8]>) -> Option<Vec<u8>> {
        match self {
            Self::Stdin => stdin.next().map(<[u8]>::to_vec),
            Self::File(lines) => lines.next(),
        }
    }
}

impl CommInput {
    fn new<'a>(mut lines: TextLines, stdin: &mut impl Iterator<Item = &'a [u8]>) -> Self {
        // GNU does not order-check the opening read.
        let current = lines.next(stdin);
        Self {
            lines,
            current,
            previous: None,
            before_previous: None,
            warned: false,
        }
    }

    fn advance<'a>(&mut self, stdin: &mut impl Iterator<Item = &'a [u8]>) {
        self.before_previous = self.previous.take();
        self.previous = self.current.take();
        self.current = self.lines.next(stdin);
    }

    fn check_pair(&self) -> (Option<&[u8]>, Option<&[u8]>) {
        if self.current.is_some() {
            (self.previous.as_deref(), self.current.as_deref())
        } else {
            (self.before_previous.as_deref(), self.previous.as_deref())
        }
    }
}

fn order_disordered(mode: OrderCheck, seen_unpairable: bool, input: &CommInput) -> bool {
    if mode == OrderCheck::Never || input.warned {
        return false;
    }
    if mode == OrderCheck::Default && !seen_unpairable {
        return false;
    }
    let (Some(previous), Some(current)) = input.check_pair() else {
        return false;
    };
    // Byte order, matching memcmp2 rather than locale collation.
    previous > current
}

/// Merge two inputs into comm's three columns, applying GNU's order diagnostics.
fn run_comm(
    plan: &CommPlan,
    filesystem: &FileSystem,
    cwd: &Path,
    stdin: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    let mut shared = text_coreutils::byte_records(stdin);
    let mut inputs = Vec::with_capacity(2);
    for spec in &plan.inputs {
        check_cancellation(cancel_reason)?;
        let lines = match TextLines::read(filesystem, cwd, spec, cancel_reason)? {
            Ok(lines) => lines,
            Err(failure) => return Ok(operand_failure("comm", spec.name(), failure, cwd)),
        };
        inputs.push(CommInput::new(lines, &mut shared));
    }
    let column2_prefix = if plan.suppress1 { "" } else { "\t" };
    let column3_prefix = match (plan.suppress1, plan.suppress2) {
        (false, false) => "\t\t",
        (true, true) => "",
        _ => "\t",
    };
    let mut out = Vec::new();
    let mut stderr = String::new();
    // The gate is global: one unpairable line anywhere enables checking for both.
    let mut seen_unpairable = false;

    while inputs[0].current.is_some() || inputs[1].current.is_some() {
        check_cancellation(cancel_reason)?;
        // An exhausted input is treated as holding an infinitely large line, so
        // the surviving input's remaining lines all become unpairable.
        let order = match (&inputs[0].current, &inputs[1].current) {
            (None, _) => 1,
            (_, None) => -1,
            (Some(left), Some(right)) => match left.cmp(right) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            },
        };

        let refill;
        if order == 0 {
            if !plan.suppress3 {
                let line = inputs[0].current.clone().unwrap_or_default();
                out.extend_from_slice(column3_prefix.as_bytes());
                out.extend_from_slice(&line);
                out.push(b'\n');
            }
            refill = [true, true];
        } else {
            seen_unpairable = true;
            if order < 0 {
                if !plan.suppress1 {
                    let line = inputs[0].current.clone().unwrap_or_default();
                    out.extend_from_slice(&line);
                    out.push(b'\n');
                }
                refill = [true, false];
            } else {
                if !plan.suppress2 {
                    let line = inputs[1].current.clone().unwrap_or_default();
                    out.extend_from_slice(column2_prefix.as_bytes());
                    out.extend_from_slice(&line);
                    out.push(b'\n');
                }
                refill = [false, true];
            }
        }

        for (index, fill) in refill.iter().enumerate() {
            if !fill {
                continue;
            }
            inputs[index].advance(&mut shared);
            if !order_disordered(plan.order_check, seen_unpairable, &inputs[index]) {
                continue;
            }
            inputs[index].warned = true;
            stderr.push_str(&format!(
                "comm: file {} is not in sorted order\n",
                index + 1
            ));
            // --check-order makes the first disorder fatal, which is why the
            // trailing "input is not in sorted order" never appears for it.
            if plan.order_check == OrderCheck::Always {
                return Ok(BuiltinOutput {
                    stdout: out,
                    stderr: stderr.into_bytes(),
                    code: 1,
                    cwd: cwd.to_path_buf(),
                    mutations: Vec::new(),
                });
            }
        }
    }

    // Deferred to the end: the default mode reports each file as a warning and
    // fails once, here. Diagnostics never change the columns produced.
    let code = if inputs.iter().any(|input| input.warned) {
        stderr.push_str("comm: input is not in sorted order\n");
        1
    } else {
        0
    };
    Ok(BuiltinOutput {
        stdout: out,
        stderr: stderr.into_bytes(),
        code,
        cwd: cwd.to_path_buf(),
        mutations: Vec::new(),
    })
}

/// Paste corresponding lines of each input, or serialize them under `-s`.
fn run_paste(
    plan: &PastePlan,
    filesystem: &FileSystem,
    cwd: &Path,
    stdin: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    let mut result = output(Vec::new(), 0, cwd);
    let mut shared = text_coreutils::byte_records(stdin);
    let mut columns = Vec::with_capacity(plan.inputs.len());
    for spec in &plan.inputs {
        check_cancellation(cancel_reason)?;
        match TextLines::read(filesystem, cwd, spec, cancel_reason)? {
            Ok(lines) => columns.push(lines),
            Err(failure @ OperandFailure::IsDirectory) => {
                let failure = operand_failure("paste", spec.name(), failure, cwd);
                result.code = failure.code;
                result.stderr.extend(failure.stderr);
                columns.push(TextLines::File(Vec::new().into_iter()));
            }
            Err(failure) => return Ok(operand_failure("paste", spec.name(), failure, cwd)),
        }
    }

    if plan.serial {
        for column in &mut columns {
            let mut position = 0;
            while let Some(line) = column.next(&mut shared) {
                check_cancellation(cancel_reason)?;
                if position > 0 {
                    result
                        .stdout
                        .extend_from_slice(separator_at(&plan.delimiters, position - 1).as_bytes());
                }
                result.stdout.extend(line);
                position += 1;
            }
            result.stdout.push(b'\n');
        }
    } else {
        let mut row = Vec::new();
        loop {
            check_cancellation(cancel_reason)?;
            let mut any = false;
            for (index, column) in columns.iter_mut().enumerate() {
                if index > 0 {
                    row.extend_from_slice(separator_at(&plan.delimiters, index - 1).as_bytes());
                }
                if let Some(line) = column.next(&mut shared) {
                    any = true;
                    row.extend(line);
                }
            }
            if !any {
                break;
            }
            result.stdout.append(&mut row);
            result.stdout.push(b'\n');
        }
    }
    Ok(result)
}

/// Reverse the characters within each line, preserving line order.
///
/// This is util-linux `rev` semantics (and Code Dweller's), which is *not* the
/// same as emitting a file's lines back to front.
fn run_rev(
    plan: &RevPlan,
    filesystem: &FileSystem,
    cwd: &Path,
    stdin: &[u8],
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    let mut out = String::new();
    for spec in &plan.inputs {
        check_cancellation(cancel_reason)?;
        let bytes = read_text_input(filesystem, cwd, spec, stdin)?;
        let text = String::from_utf8_lossy(&bytes);
        // An unterminated final line stays unterminated, so the terminator is
        // re-applied per line rather than by splitting on it.
        for record in text.split_inclusive('\n') {
            check_cancellation(cancel_reason)?;
            if let Some(line) = record.strip_suffix('\n') {
                out.extend(line.chars().rev());
                out.push('\n');
            } else {
                out.extend(record.chars().rev());
            }
        }
    }
    Ok(output(out.into_bytes(), 0, cwd))
}

/// Read one C44 text input, treating `-` as the command's own stdin.
fn read_text_input(
    filesystem: &FileSystem,
    cwd: &Path,
    input: &TextInput,
    stdin: &[u8],
) -> Result<Vec<u8>, FlintError> {
    match input {
        TextInput::Stdin => Ok(stdin.to_vec()),
        TextInput::File(path) => read_path(filesystem, path, cwd),
    }
}

/// A refusal the caller should render as a shell failure.
///
/// Argument errors are reported as an ordinary failure result -- status 1 plus
/// a stderr message -- rather than as a runtime error. Both shapes exist in this
/// crate, and picking the error shape here would make the two implementations
/// disagree on observable behavior for the same bad input.
pub(crate) fn refusal(message: String, cwd: &Path) -> BuiltinOutput {
    output_with_stderr(message.into_bytes(), 1, cwd)
}

/// One C44 text input operand, in the order the user wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TextInput {
    /// `-`: the command's own stdin. Not a filesystem read, so it is modelled
    /// here rather than in `reads`, keeping authorization honest.
    Stdin,
    /// An ordinary operand: a real filesystem read, authorized as one.
    File(String),
}

impl TextInput {
    fn name(&self) -> &str {
        match self {
            Self::Stdin => "-",
            Self::File(path) => path,
        }
    }
}

/// When `comm` reports disordered input.
///
/// `Default` reproduces GNU's gate: checking activates only once the merge has
/// produced an unpairable line, which is why two identical unsorted files --
/// whose every line pairs -- pass silently. The gate is global across both
/// inputs, and at end-of-file the last two lines are re-checked because an
/// unpairable line may have been discovered since the previous refill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum OrderCheck {
    #[default]
    Default,
    /// Always report, and treat the first report as fatal.
    Always,
    /// Never report.
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NlPlan {
    /// `-ba`: number blank lines too.
    pub(crate) number_all: bool,
    pub(crate) inputs: Vec<TextInput>,
    /// Set when argv was rejected. Execution reports it as a shell failure
    /// instead of a runtime error, matching the other implementation.
    pub(crate) refusal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommPlan {
    pub(crate) order_check: OrderCheck,
    pub(crate) suppress1: bool,
    pub(crate) suppress2: bool,
    pub(crate) suppress3: bool,
    pub(crate) inputs: Vec<TextInput>,
    pub(crate) refusal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PastePlan {
    pub(crate) serial: bool,
    /// The `-d` list. Delimiters cycle by separator position, so a two-character
    /// list alternates between the first and second columns' gaps.
    pub(crate) delimiters: Vec<String>,
    pub(crate) inputs: Vec<TextInput>,
    pub(crate) refusal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RevPlan {
    pub(crate) inputs: Vec<TextInput>,
    pub(crate) refusal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WcPlan {
    pub(crate) line: bool,
    pub(crate) word: bool,
    pub(crate) byte: bool,
    pub(crate) paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SortPlan {
    pub(crate) order: sort_keys::Options,
    pub(crate) paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// C54. `count` is `-c`, `text_mode` is `-a`, `after`/`before` carry the
/// `-A`/`-B` context lengths (`-C` sets both), and `include`/`exclude_dir`
/// carry the recursive-walk filters.
pub(crate) struct GrepPlan {
    pub(crate) number: bool,
    pub(crate) insensitive: bool,
    pub(crate) invert: bool,
    pub(crate) fixed: bool,
    pub(crate) recursive: bool,
    follow_links: bool,
    implicit_directory: bool,
    pub(crate) count: bool,
    pub(crate) text_mode: bool,
    pub(crate) after: usize,
    pub(crate) before: usize,
    pub(crate) context_requested: bool,
    pub(crate) include: Vec<String>,
    pub(crate) exclude_dir: Vec<String>,
    /// C55: `-o` emits each non-empty match span.
    pub(crate) only_matching: bool,
    /// C55: `-l` names matching sources and counts FILES for status.
    pub(crate) files_with_matches: bool,
    /// C55: `-h` suppresses the filename prefix.
    pub(crate) no_prefix: bool,
    /// C55: `-E` passes the pattern through as ERE (with the observed
    /// backreference refusal); the default and `-G` dialect is BRE.
    pub(crate) extended: bool,
    pub(crate) pattern: Option<String>,
    pub(crate) paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LsPlan {
    pub(crate) options: LsOptions,
    pub(crate) targets: Vec<String>,
}
impl LsPlan {
    pub(crate) fn needs_descendants(&self) -> bool {
        !self.options.directory
            && (self.options.recursive
                || self.options.long
                || self.options.time_sort
                || self.options.size_sort)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MkdirPlan {
    pub(crate) parents: bool,
    pub(crate) paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RmPlan {
    pub(crate) force: bool,
    pub(crate) recursive: bool,
    pub(crate) paths: Vec<String>,
    pub(crate) recursive_targets: Vec<Vec<PathBuf>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TouchPlan {
    pub(crate) timestamp: Option<String>,
    pub(crate) paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TransferPlan {
    operands: Vec<String>,
    recursive: bool,
    pub(crate) targets: Option<(bool, Vec<PathBuf>)>,
}

impl TransferPlan {
    pub(crate) fn resolve_targets(
        &self,
        cwd: &Path,
        filesystem: &FileSystem,
    ) -> Result<(bool, Vec<PathBuf>), FlintError> {
        let Some((destination, sources)) = self.operands.split_last() else {
            return Ok((false, Vec::new()));
        };
        if sources.is_empty() || destination.is_empty() {
            return Ok((false, Vec::new()));
        }
        let (target, directory) = filesystem.transfer_destination(cwd, Path::new(destination))?;
        if !directory {
            let targets = if sources.len() == 1 {
                vec![target]
            } else {
                Vec::new()
            };
            return Ok((false, targets));
        }
        let targets = sources
            .iter()
            .map(|name| {
                let source = Path::new(name);
                // An empty operand gets its own diagnostic during execution.
                target.join(source.file_name().unwrap_or_default())
            })
            .collect();
        Ok((true, targets))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CpPlan {
    pub(crate) paths: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MvPlan {
    pub(crate) paths: Option<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffMode {
    Normal,
    Unified,
    Brief,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiffPlan {
    pub(crate) flags: crate::diff_options::Flags,
    pub(crate) operands: Vec<String>,
    pub(crate) labels: Vec<String>,
    pub(crate) recursive: bool,
    pub(crate) options: Vec<String>,
    pub(crate) mode: DiffMode,
}

pub(crate) use crate::du_usage::DuPlan;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DuTraversalSnapshot {
    pub(crate) targets: Vec<DuTargetSnapshot>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DuTargetSnapshot {
    pub(crate) display: String,
    pub(crate) entries_postorder: Vec<DuEntrySnapshot>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DuEntrySnapshot {
    pub(crate) display: String,
    pub(crate) bytes: u64,
}

/// One checksum operand, in the order the user wrote it.
///
/// C33 / B-13: `md5sum` and `sha256sum` are the same tool over two algorithms,
/// so they share ONE plan and differ only in the digest. They are also
/// multi-operand, which is what makes per-operand continuation observable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HashAlgorithm {
    Md5,
    Sha256,
}

impl HashAlgorithm {
    /// Hex digest of `bytes`, lowercase and unpadded — the spelling both GNU
    /// tools print.
    fn digest(
        self,
        bytes: &[u8],
        cancel_reason: Option<&std::sync::atomic::AtomicU8>,
    ) -> Result<String, FlintError> {
        // Incremental updates preserve the exact digest; a chunk is a safe
        // interruption point, not a maximum input size.
        fn compute<D: Digest>(
            bytes: &[u8],
            reason: Option<&std::sync::atomic::AtomicU8>,
        ) -> Result<String, FlintError> {
            let mut hash = D::new();
            for chunk in bytes.chunks(64 * 1024) {
                check_cancellation(reason)?;
                hash.update(chunk);
            }
            Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
        }
        match self {
            Self::Md5 => compute::<Md5>(bytes, cancel_reason),
            Self::Sha256 => compute::<Sha256>(bytes, cancel_reason),
        }
    }
}

/// One input to a checksum run, in the order it was written.
///
/// `Stdin`/`Empty` carry the LABEL because a checksum line ends in the operand
/// exactly as the user spelled it: `sha256sum /dev/stdin` prints
/// `...  /dev/stdin`, not `...  -`. Collapsing both spellings to one variant
/// with a fixed label would silently mislabel one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HashInput {
    /// `-` or `/dev/stdin`: the command's own stdin, labelled as written.
    Stdin(String),
    /// `/dev/null`: an input that is always empty. Not a filesystem read.
    Empty(String),
    /// An ordinary operand: a real filesystem read, and authorized as one.
    File(String),
}

impl HashInput {
    /// The operand as written — the right-hand column of the checksum line.
    fn label(&self) -> &str {
        match self {
            Self::Stdin(label) | Self::Empty(label) | Self::File(label) => label,
        }
    }
}

/// The interpretation `md5sum`/`sha256sum` will execute.
///
/// An EMPTY operand list means "no operand given", which digests stdin — the
/// same distinction `CatPlan` keeps (C28), and the reason this is a list and
/// not a single optional path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HashPlan {
    pub(crate) algorithm: HashAlgorithm,
    pub(crate) inputs: Vec<HashInput>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TestPlan {
    File {
        operator: String,
        path: String,
    },
    String {
        left: String,
        operator: String,
        right: String,
    },
    Numeric {
        left: i64,
        operator: String,
        right: i64,
    },
    /// C30: `test`/`[` with no operand is false (status 1), not a refusal --
    /// the executed reference answers `[` alone with status 1.
    NoArgs,
    /// C30: one operand is a nonempty-string test: nonempty is true, empty is
    /// false. `]` operands are filtered before this grammar runs.
    Single(String),
}

/// C42. `env` with no child prints the merged environment; with assignments
/// only it prints the merge without mutating the shell; with a child word it
/// dispatches that command under the overlay. `--policy` (alone) prints the
/// environment-policy notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EnvPlan {
    pub(crate) policy: bool,
    pub(crate) assignments: Vec<(String, String)>,
    pub(crate) child: Option<(String, Vec<String>)>,
}

/// C43. `date` renders the current time; `-u` switches to UTC and `+FORMAT`
/// selects an explicit strftime-style format. Unknown specifiers are refused
/// at interpretation, before anything renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DatePlan {
    pub(crate) utc: bool,
    pub(crate) format: Option<String>,
}

/// C43. `seq` keeps its operands as written: operand-count problems are shell
/// results (status 1 plus stderr), while unparseable operands refuse as
/// `ExecutionFailed` at execution -- the observed reference splits the two,
/// and both outcomes stay reachable from one argv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SeqPlan {
    pub(crate) operands: Vec<String>,
    pub(crate) shell_refusal: Option<String>,
}

/// C43/C47. `timeout` runs its child under a deadline and reports 124 when
/// the deadline fires. The child is dispatched by the runtime, which owns
/// both the async capability path and the authorization of builtin children.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TimeoutPlan {
    pub(crate) seconds_raw: String,
    pub(crate) child_head: String,
    pub(crate) child_args: Vec<String>,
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
    interpret_builtin_effects_with_home(name, args, None)
}

/// The interpreter with the shell's HOME in hand: `cd` with no argument
/// targets HOME (D-14), and authorization must see the same target the builtin
/// will consume -- declaring `.` while executing HOME would authorize a path
/// the command never reads (B-28).
pub(crate) fn interpret_builtin_effects_with_home(
    name: &str,
    args: &[String],
    home: Option<&str>,
) -> Result<BuiltinEffects, FlintError> {
    interpret_builtin_effects_with_shell(name, args, home, None)
}

pub(crate) fn interpret_builtin_effects_with_shell(
    name: &str,
    args: &[String],
    home: Option<&str>,
    oldpwd: Option<&str>,
) -> Result<BuiltinEffects, FlintError> {
    let mut effects = BuiltinEffects::default();
    match name {
        "cd" => match args {
            [] if home.is_none() => effects.cd_failure = Some((1, "cd: HOME not set\n")),
            [arg] if arg == "-" && oldpwd.is_none() => {
                effects.cd_failure = Some((1, "cd: OLDPWD not set\n"));
            }
            [arg] if arg.is_empty() => effects.cd_failure = Some((1, "cd: null directory\n")),
            [_, _, ..] => effects.cd_failure = Some((2, "cd: too many arguments\n")),
            _ => {
                let (target, print) = match args {
                    [] => (home.expect("checked HOME"), false),
                    [arg] if arg == "-" => (oldpwd.expect("checked OLDPWD"), true),
                    [arg] => (arg.as_str(), false),
                    _ => unreachable!("checked operand count"),
                };
                let read_target = if target.is_empty() { "." } else { target };
                effects.reads.push(read_target.to_owned());
                effects.cd_target = Some(target.to_owned());
                effects.cd_print_destination = print;
            }
        },
        "cat" => {
            let plan = parse_cat_plan(args)?;
            // Only REAL filesystem operands are declared for authorization.
            // `-` and `/dev/null` are inputs the runtime already holds; giving
            // them a filesystem grant would authorize a path nothing reads.
            effects
                .reads
                .extend(plan.inputs.iter().filter_map(|input| match input {
                    CatInput::File(path) => Some(path.clone()),
                    CatInput::Stdin | CatInput::Empty => None,
                }));
            effects.cat_plan = Some(plan);
        }
        "head" | "tail" => {
            let plan = text_coreutils::parse_head_tail(name, args)?;
            effects.reads.extend(
                plan.paths
                    .iter()
                    .filter(|p| text_coreutils::real_path(p))
                    .cloned(),
            );
            effects.head_tail_plan = Some(plan);
        }
        "nl" => {
            let plan = parse_nl_plan(args);
            // A rejected argv declares no reads: execution refuses before any
            // operand is opened.
            if plan.refusal.is_none() {
                effects.reads.extend(declared_text_reads(&plan.inputs));
            }
            effects.nl_plan = Some(plan);
        }
        "comm" | "paste" | "rev" => {
            // These share one operand grammar: options are stripped, `-` means
            // stdin, and everything else is a declared filesystem read.
            let mut order_check = OrderCheck::Default;
            let mut serial = false;
            let mut delimiters: Vec<String> = vec!["\t".to_string()];
            let mut refusal: Option<String> = None;
            let mut suppress = (false, false, false);
            let mut inputs = Vec::new();
            let mut options = true;
            // `-d` consumes the following operand, so the walk is indexed rather than a
            // plain iterator. Every character of the list is kept: GNU cycles
            // through them by separator position rather than using only the first.
            let mut index = 0usize;
            while index < args.len() {
                let arg = args[index].as_str();
                if options && arg == "--" {
                    options = false;
                    index += 1;
                    continue;
                }
                if options && arg == "--check-order" && name == "comm" {
                    order_check = OrderCheck::Always;
                    index += 1;
                    continue;
                }
                if options && arg == "--nocheck-order" && name == "comm" {
                    order_check = OrderCheck::Never;
                    index += 1;
                    continue;
                }
                if options && arg == "-s" && name == "paste" {
                    serial = true;
                    index += 1;
                    continue;
                }
                if options && arg == "-d" && name == "paste" {
                    // `-d` consumes the following argument even when it is empty
                    // or looks like a filename, which is what makes `-d ''` and
                    // `-d file` behave as the reference does.
                    let Some(raw) = args.get(index + 1) else {
                        refusal = Some("paste: option requires an argument -- 'd'\n".to_string());
                        break;
                    };
                    match expand_delimiters(raw) {
                        Ok(expanded) => delimiters = expanded,
                        Err(reason) => {
                            refusal = Some(format!("paste: {reason}\n"));
                            break;
                        }
                    }
                    index += 2;
                    continue;
                }
                if options && arg.len() > 1 && arg.starts_with('-') {
                    // Column selectors may be bundled, as in `-12`.
                    if name == "comm"
                        && arg[1..]
                            .bytes()
                            .all(|byte| matches!(byte, b'1' | b'2' | b'3'))
                    {
                        for byte in arg[1..].bytes() {
                            match byte {
                                b'1' => suppress.0 = true,
                                b'2' => suppress.1 = true,
                                _ => suppress.2 = true,
                            }
                        }
                        index += 1;
                        continue;
                    }
                    refusal = Some(format!("{name}: unrecognized option '{arg}'\n"));
                    break;
                }
                inputs.push(if arg == "-" {
                    TextInput::Stdin
                } else {
                    TextInput::File(arg.to_string())
                });
                index += 1;
            }
            // A rejected argv declares no reads: execution refuses before any
            // operand is opened, so authorization and dispatch agree.
            let reads = if refusal.is_some() {
                Vec::new()
            } else {
                declared_text_reads(&inputs)
            };
            match name {
                "comm" => {
                    if refusal.is_none() && inputs.len() != 2 {
                        refusal = Some("comm: expected exactly two files\n".to_string());
                    }
                    effects.reads.extend(reads);
                    effects.comm_plan = Some(CommPlan {
                        order_check,
                        suppress1: suppress.0,
                        suppress2: suppress.1,
                        suppress3: suppress.2,
                        inputs,
                        refusal,
                    });
                }
                "paste" => {
                    if inputs.is_empty() {
                        inputs.push(TextInput::Stdin);
                    }
                    effects.reads.extend(reads);
                    effects.paste_plan = Some(PastePlan {
                        serial,
                        delimiters,
                        inputs,
                        refusal,
                    });
                }
                _ => {
                    effects.reads.extend(reads);
                    effects.rev_plan = Some(RevPlan { inputs, refusal });
                }
            }
        }
        "wc" => {
            let plan = text_coreutils::parse_wc(args)?;
            effects.reads.extend(
                plan.paths
                    .iter()
                    .filter(|p| text_coreutils::real_path(p))
                    .cloned(),
            );
            effects.wc_plan = Some(plan);
        }
        "diff" => {
            let plan = parse_diff_plan(args)?;
            // Only real filesystem operands are declared; `-` is stdin, which
            // the runtime already holds.
            effects.reads.extend(
                plan.operands
                    .iter()
                    .filter(|path| text_coreutils::real_path(path))
                    .cloned(),
            );
            effects.diff_plan = Some(plan);
        }
        "cut" => {
            let plan = text_coreutils::parse_cut(args)?;
            effects.reads.extend(
                plan.paths
                    .iter()
                    .filter(|path| text_coreutils::real_path(path))
                    .cloned(),
            );
            effects.cut_plan = Some(plan);
        }
        "tr" => {
            // `tr` operands are character sets, never paths, so it declares no
            // reads at all.
            effects.tr_plan = Some(text_coreutils::parse_tr(args)?);
        }
        "tee" => {
            let plan = text_coreutils::parse_tee(args)?;
            // tee is the one C41 head that writes, so its targets are declared
            // as writes before execution.
            effects.writes.extend(plan.paths.iter().cloned());
            effects.tee_plan = Some(plan);
        }
        "du" => {
            let plan = parse_du_plan(args)?;
            effects.reads.extend(plan.targets.iter().cloned());
            effects.du_plan = Some(plan);
        }
        "sort" => {
            let plan = text_coreutils::parse_sort(args)?;
            effects.reads.extend(
                plan.paths
                    .iter()
                    .filter(|p| text_coreutils::real_path(p))
                    .cloned(),
            );
            effects.sort_plan = Some(plan);
        }
        "uniq" => {
            let plan = text_coreutils::parse_uniq(args)?;
            if plan.paths.len() <= 2 {
                if let Some(input) = plan.paths.first().filter(|p| text_coreutils::real_path(p)) {
                    effects.reads.push(input.clone());
                }
                if let Some(output) = plan.paths.get(1).filter(|p| text_coreutils::real_path(p)) {
                    effects.writes.push(output.clone());
                }
            }
            effects.uniq_plan = Some(plan);
        }
        "grep" => {
            let plan = parse_grep_plan(args)?;
            effects.reads.extend(
                plan.paths
                    .iter()
                    .filter(|path| text_coreutils::real_path(path))
                    .cloned(),
            );
            effects.grep_plan = Some(plan);
        }
        "sha256sum" | "md5sum" => {
            let algorithm = if name == "md5sum" {
                HashAlgorithm::Md5
            } else {
                HashAlgorithm::Sha256
            };
            let plan = parse_hash_plan(algorithm, args)?;
            // Same rule as `cat` (C28): pseudo-inputs are inputs the runtime
            // already holds, not filesystem paths, so they produce NO grant.
            effects
                .reads
                .extend(plan.inputs.iter().filter_map(|input| match input {
                    HashInput::File(path) => Some(path.clone()),
                    HashInput::Stdin(_) | HashInput::Empty(_) => None,
                }));
            effects.sha256_plan = Some(plan);
        }
        "ls" | "dir" => {
            let (options, paths) = parse_ls_args(args)?;
            let targets = if paths.is_empty() {
                vec![".".into()]
            } else {
                paths
            };
            effects.reads = targets.clone();
            effects.ls_plan = Some(LsPlan { options, targets });
        }
        "mkdir" | "md" => {
            let plan = parse_mkdir_plan(args)?;
            effects.writes = plan.paths.clone();
            effects.mkdir_plan = Some(plan);
        }
        "touch" => {
            let plan = parse_touch_plan(args)?;
            effects.writes = plan.paths.clone();
            effects.touch_plan = Some(plan);
        }
        "rm" => {
            let plan = parse_rm_plan(args)?;
            effects.deletes = plan.paths.clone();
            effects.rm_plan = Some(plan);
        }
        "cp" | "mv" => {
            let plan = parse_transfer_plan(name, args)?;
            if let Some((destination, sources)) = plan.operands.split_last() {
                if !sources.is_empty() {
                    effects
                        .reads
                        .extend(sources.iter().filter(|source| !source.is_empty()).cloned());
                    if name == "mv" {
                        effects.deletes = effects.reads.clone();
                    }
                    if !destination.is_empty() {
                        effects.writes.push(destination.clone());
                    }
                }
            }
            effects.transfer_plan = Some(plan);
        }
        // C56: the DOS move/ren/rename aliases share mv's plan and declared
        // effects verbatim (CD's mv|move|ren|rename gate: Delete source +
        // Write destination when two operands are present).
        "move" | "ren" | "rename" => {
            let plan = parse_mv_plan(args)?;
            if let Some((source, destination)) = &plan.paths {
                effects.reads.push(source.clone());
                effects.deletes.push(source.clone());
                effects.writes.push(destination.clone());
            }
            effects.mv_plan = Some(plan);
        }
        // C56: `copy` aliases cp but is narrower -- every dash-flag is refused
        // (CD d4: "cp flag -r (supported: )"), slash tokens stay operands
        // (CD c1: three operands -> the cp arity failure), and the arity
        // failure is deferred to execution exactly like cp's.
        "copy" => {
            for arg in args {
                if arg == "--" {
                    break;
                }
                if !arg.starts_with('-') || arg == "-" {
                    continue;
                }
                let construct = format!("cp flag {arg} (supported: )");
                return Err(FlintError::new(
                    ErrorCode::UnsupportedConstruct,
                    format!(
                        "Flint does not support {construct}; rewrite using the supported batch-shell subset"
                    ),
                )
                .construct(construct));
            }
            let operands: Vec<String> = args
                .iter()
                .filter(|arg| !arg.starts_with('-') || arg.as_str() == "-")
                .cloned()
                .collect();
            let plan = CpPlan {
                paths: (operands.len() == 2).then(|| (operands[0].clone(), operands[1].clone())),
            };
            if let Some((source, destination)) = &plan.paths {
                effects.reads.push(source.clone());
                effects.writes.push(destination.clone());
            }
            effects.cp_plan = Some(plan);
        }
        // C56: `del`/`erase` keep their own flag scan (no unknown-flag
        // rejection -- CD ignores unrecognized dash clusters) and declare
        // Delete on the top operands only, never tree contents.
        "del" | "erase" => {
            let recursive = args.iter().any(|arg| {
                arg == "--recursive"
                    || (arg.starts_with('-') && arg != "-" && arg[1..].contains(['r', 'R']))
            });
            let force = args.iter().any(|arg| {
                arg == "--force" || (arg.starts_with('-') && arg != "-" && arg[1..].contains('f'))
            });
            let paths: Vec<String> = args
                .iter()
                .filter(|arg| !arg.starts_with('-') || arg.as_str() == "-")
                .cloned()
                .collect();
            effects.deletes = paths.clone();
            effects.del_plan = Some(DelPlan {
                recursive,
                force,
                paths,
            });
        }
        // C56: `findstr` is an owned grep shim; /I -> -i and /N -> -n are
        // translated before grep's parser runs (CD a10-b4).
        "findstr" => {
            let translated = findstr_to_grep_args(args);
            let plan = parse_grep_plan(&translated)?;
            effects.reads.extend(
                plan.paths
                    .iter()
                    .filter(|path| text_coreutils::real_path(path))
                    .cloned(),
            );
            effects.grep_plan = Some(plan);
        }
        "find" => {
            let plan = crate::find::parse_find(args)?;
            effects.reads = plan.starts.clone();
            effects.find_plan = Some(plan);
        }
        // A disk-space query names a volume. Realpath and stat declare
        // their operands; readlink -f retains its structured refusal.
        "df" => {}
        "realpath" => {
            effects.reads.extend(args.iter().cloned());
        }
        "readlink" => {
            if args.first().map(String::as_str) != Some("-f") {
                effects.reads.extend(args.iter().cloned());
            }
        }
        "stat" => {
            if args.first().is_some_and(|arg| arg == "-c") {
                // Preserve the refusal boundary for format operands.
                effects
                    .reads
                    .extend(args.last().filter(|arg| arg.as_str() != "-c").cloned());
            } else {
                let mut options = true;
                for arg in args {
                    if options && arg == "--" {
                        options = false;
                    } else if options && arg.starts_with('-') && arg != "-" {
                        return Err(unsupported_option(arg));
                    } else {
                        effects.reads.push(arg.clone());
                    }
                }
            }
        }
        // C46: ps observes and kill signals only Flint's own registry — no
        // filesystem effects for either.
        "ps" | "kill" => {}
        // C57. sed declares its file operand as a read; -i additionally
        // declares the in-place write and any -i.bak backup write before
        // execution.
        "sed" => {
            let invocation = sed_awk::parse_sed_args(args)?;
            effects.reads.extend(
                invocation
                    .files
                    .iter()
                    .filter(|file| text_coreutils::real_path(file))
                    .cloned(),
            );
            if invocation.plan.in_place {
                for file in &invocation.files {
                    effects.writes.push(file.clone());
                    if !invocation.plan.backup_suffix.is_empty() {
                        effects
                            .writes
                            .push(format!("{file}{}", invocation.plan.backup_suffix));
                    }
                }
            }
            effects.sed_plan = Some(invocation);
        }
        // C58. awk declares only its file operand as a read — the executed
        // receipt confirmed a redirection program refuses and writes nothing.
        "awk" => {
            let invocation = sed_awk::parse_awk_args(args)?;
            if invocation.reads_input() {
                effects.reads.extend(
                    invocation
                        .files
                        .iter()
                        .filter(|file| text_coreutils::real_path(file))
                        .cloned(),
                );
            }
            effects.awk_plan = Some(invocation);
        }
        "test" | "[" => {
            let mut operands = args;
            let end = usize::from(name == "[");
            while operands.len() > 1 + end && operands[0] == "!" {
                operands = &operands[1..];
                effects.test_negated = !effects.test_negated;
            }
            let plan = parse_test_plan(name, operands)?;
            if let TestPlan::File { path, .. } = &plan {
                effects.reads.push(path.clone());
            }
            effects.test_plan = Some(plan);
        }
        // C42/C43 discovery, environment, and time commands declare no
        // filesystem effects. `env` and `timeout` carry their plans to the
        // runtime dispatcher, which authorizes and runs their children.
        "which" | "type" | "sleep" => {}
        "date" => {
            effects.date_plan = Some(parse_date_plan(args)?);
        }
        "seq" => {
            effects.seq_plan = Some(parse_seq_plan(args)?);
        }
        "env" => {
            effects.env_plan = Some(parse_env_plan(args)?);
        }
        "timeout" => {
            effects.timeout_plan = Some(parse_timeout_plan(args)?);
        }
        // These commands either consume stdin, have no filesystem target, or
        // are broker-dispatched by the runtime with their own plan.
        _ => {}
    }
    Ok(effects)
}

/// C42. `env --policy` (alone) selects the notice; otherwise every `K=V`
/// word is an assignment until the first non-assignment word, which becomes
/// the child command and everything after it the child's argv. This is the
/// observed reference rule: `env -u FOO echo hi` treats `-u` as the child
/// command name, which the capability projection then refuses.
fn parse_env_plan(args: &[String]) -> Result<EnvPlan, FlintError> {
    if args.len() == 1 && args[0] == "--policy" {
        return Ok(EnvPlan {
            policy: true,
            assignments: Vec::new(),
            child: None,
        });
    }
    let mut assignments = Vec::new();
    let mut child: Option<(String, Vec<String>)> = None;
    for arg in args {
        match &mut child {
            None => {
                if let Some((key, value)) = arg.split_once('=') {
                    if !key.is_empty() {
                        assignments.push((key.to_string(), value.to_string()));
                        continue;
                    }
                }
                child = Some((arg.clone(), Vec::new()));
            }
            Some((_, rest)) => rest.push(arg.clone()),
        }
    }
    Ok(EnvPlan {
        policy: false,
        assignments,
        child,
    })
}

/// C43. `date` accepts `-u` and one `+FORMAT`; anything else refuses with the
/// observed supported-forms message.
fn parse_date_plan(args: &[String]) -> Result<DatePlan, FlintError> {
    let mut utc = false;
    let mut format: Option<String> = None;
    for arg in args {
        if matches!(arg.as_str(), "-u" | "--utc") && !utc {
            utc = true;
            continue;
        }
        if let Some(spec) = arg.strip_prefix('+') {
            if format.is_some() {
                return Err(FlintError::new(
                    ErrorCode::UnsupportedConstruct,
                    format!("date supports -u and +FORMAT; got {arg}"),
                ));
            }
            translate_strftime(spec, "date")?;
            format = Some(spec.to_string());
            continue;
        }
        return Err(FlintError::new(
            ErrorCode::UnsupportedConstruct,
            format!("date supports -u and +FORMAT; got {arg}"),
        ));
    }
    Ok(DatePlan { utc, format })
}

/// C43. Operand-count problems are recorded as the shell result they become;
/// operand VALUES are parsed at execution so an unparseable operand can still
/// refuse as `ExecutionFailed` exactly as observed.
fn parse_seq_plan(args: &[String]) -> Result<SeqPlan, FlintError> {
    let shell_refusal = if args.len() > 3 {
        Some("seq: expected 1-3 numeric operands\n".to_string())
    } else {
        None
    };
    Ok(SeqPlan {
        operands: args.to_vec(),
        shell_refusal,
    })
}

/// C43/C47. `timeout DURATION COMMAND...`: the duration stays raw (parsed at
/// dispatch so an invalid duration refuses where the reference refuses) and
/// the child is recorded for the runtime dispatcher.
/// C45. The executed reference's stat rendering: two-space indents, the
/// byte size and kind on one tab-separated line, the mtime as RFC 3339 in
/// UTC, and the read-only attribute as the Access line.
fn render_stat(name: &str, metadata: &std::fs::Metadata) -> String {
    let kind = if metadata.is_dir() {
        "directory"
    } else {
        "regular file"
    };
    let modified = metadata
        .modified()
        .ok()
        .map(|m| chrono::DateTime::<chrono::Utc>::from(m).to_rfc3339())
        .unwrap_or_else(|| "unknown".to_string());
    let access = if metadata.permissions().readonly() {
        "read-only"
    } else {
        "read-write"
    };
    format!(
        "  File: {name}\n  Size: {}\t{kind}\nModify: {modified}\nAccess: {access}\n",
        metadata.len()
    )
}

pub(crate) fn parse_timeout_plan(args: &[String]) -> Result<TimeoutPlan, FlintError> {
    let Some(seconds_raw) = args.first().cloned() else {
        return Ok(TimeoutPlan {
            seconds_raw: String::new(),
            child_head: String::new(),
            child_args: Vec::new(),
        });
    };
    let child_head = args.get(1).cloned().unwrap_or_default();
    let child_args = args[2.min(args.len())..].to_vec();
    Ok(TimeoutPlan {
        seconds_raw,
        child_head,
        child_args,
    })
}

/// Interpret `cat`'s operands into the ordered input list it will execute.
///
/// Three operand spellings are inputs rather than paths, and each has to be
/// recognized BEFORE it becomes a filesystem grant:
///
/// - no operand at all — the command reads its own stdin;
/// - `-` or `/dev/stdin` — stdin again, at this operand's position;
/// - `/dev/null` — an always-empty input.
///
/// Everything else is an ordinary file operand. A recognized formatting
/// option is not a path; an unknown option is refused, never
/// silently dropped. `--` ends option parsing, exactly as it does for `ls` and
/// `du` here, so `cat -- -weird` names a file called `-weird`.
fn parse_cat_plan(args: &[String]) -> Result<CatPlan, FlintError> {
    let mut format = cat_format::Options::default();
    let mut inputs = Vec::new();
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
            continue;
        }
        if options && arg.starts_with('-') && arg != "-" {
            if format.accept(arg) {
                continue;
            }
            return Err(unsupported_option(arg));
        }
        inputs.push(match arg.as_str() {
            "-" | "/dev/stdin" => CatInput::Stdin,
            "/dev/null" => CatInput::Empty,
            path => CatInput::File(path.to_string()),
        });
    }
    Ok(CatPlan { inputs, format })
}

/// The cd operand exactly as embedded reads it (D-14): the FIRST argument --
/// never an option scan, never more than one -- else the shell's HOME, else
/// `.`. Nothing here refuses: `cd -x sub2` tries to enter `-x`, `cd a b`
/// tries to enter `a`, `cd --` tries to enter `--`, and each reports the
/// operand as written when it fails. An empty first argument stays empty (the
/// reference rejects `cd ''` as a null directory before touching the
/// filesystem); HOME is consulted only when there is no argument at all.
/// The observed CD grep supported-flag list, verbatim from the executed
/// C55 receipt (g4/g5). `--exclude` is deliberately absent: it is dead code
/// in the reference (the flag guard refuses it before grep() runs), so ST
/// refuses it too instead of honoring the unreachable parser intent.
const GREP_SUPPORTED_FLAGS: &str = "-i --ignore-case -v --invert-match -n --line-number -c --count -l --files-with-matches -h --no-filename -r -R --recursive --exclude-dir --include -E --extended-regexp -F --fixed-strings -G --basic-regexp -A --after-context -B --before-context -C --context -o --only-matching -a --text";

fn grep_flag_refusal(arg: &str) -> FlintError {
    let construct = format!("grep flag {arg} (supported: {GREP_SUPPORTED_FLAGS})");
    FlintError::new(
        ErrorCode::UnsupportedConstruct,
        format!(
            "Flint does not support {construct}; rewrite using the supported batch-shell subset"
        ),
    )
    .construct(construct)
}

fn grep_count_refusal(flag: &str) -> FlintError {
    let construct = format!("grep {flag} with a non-numeric count");
    FlintError::new(
        ErrorCode::UnsupportedConstruct,
        format!(
            "Flint does not support {construct}; rewrite using the supported batch-shell subset"
        ),
    )
    .construct(construct)
}

fn parse_grep_count(text: &str, flag: &str) -> Result<usize, FlintError> {
    if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) {
        if let Ok(count) = text.parse::<usize>() {
            return Ok(count);
        }
    }
    Err(grep_count_refusal(flag))
}

fn gnu_regex_to_rust(command: &str, pattern: &str, extended: bool) -> Result<String, FlintError> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut i = 0;
    let mut depth = 0usize;
    let mut branch_start = true;
    // GNU BRE treats a leading repetition operator as a literal, including
    // immediately after a leading ^, a group opener or an alternation.
    // This is separate from whether ^ is syntactically an anchor.
    let mut can_repeat = false;
    let mut bre_interval = false;
    while i < chars.len() {
        let ch = chars[i];
        i += 1;
        if ch == '[' {
            out.push(ch);
            if chars.get(i) == Some(&'^') {
                out.push('^');
                i += 1;
            }
            if chars.get(i) == Some(&']') {
                out.push_str(r"\]");
                i += 1;
            }
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                if c == '[' && chars.get(i).is_some_and(|x| matches!(x, ':' | '.' | '=')) {
                    let delimiter = chars[i];
                    out.push(c);
                    out.push(delimiter);
                    i += 1;
                    while i < chars.len() {
                        let k = chars[i];
                        out.push(k);
                        i += 1;
                        if k == delimiter && chars.get(i) == Some(&']') {
                            out.push(']');
                            i += 1;
                            break;
                        }
                    }
                    continue;
                }
                // GNU grep does not treat backslash as a class escape:
                // [\d] denotes the two literal characters backslash and d.
                if c == '\\' && command != "sed" {
                    out.push_str(r"\\");
                } else {
                    out.push(c);
                }
                if c == ']' {
                    break;
                }
            }
            branch_start = false;
            can_repeat = true;
            continue;
        }
        if ch == '\\' {
            let Some(&next) = chars.get(i) else {
                // Keep previous behavior for a terminal backslash.
                out.push_str(r"\\");
                break;
            };
            i += 1;
            match next {
                digit @ '1'..='9' => {
                    if command == "sed" {
                        return Err(FlintError::new(
                            ErrorCode::UnsupportedConstruct,
                            format!("Flint does not support sed backreference (no backreference support): \\{digit}; rewrite using the supported batch-shell subset"),
                        ));
                    }
                    let name = if extended { "grep -E" } else { "grep" };
                    let construct =
                        format!("{name} backreference {digit} (no backreference support)");
                    return Err(FlintError::new(
                        ErrorCode::UnsupportedConstruct,
                        format!("Flint does not support {name} backreference \\{digit} (no backreference support); rewrite using the supported batch-shell subset"),
                    ).construct(construct));
                }
                // GNU buffer and word-edge assertions.
                '\x60' => {
                    out.push_str(r"\A");
                    branch_start = false;
                }
                '\'' => {
                    out.push_str(r"\z");
                    branch_start = false;
                }
                '<' => {
                    out.push_str(r"\b{start}");
                    branch_start = false;
                }
                '>' => {
                    out.push_str(r"\b{end}");
                    branch_start = false;
                }
                '(' | ')' | '|' if !extended => {
                    out.push(next);
                    if next == '(' {
                        depth += 1;
                    } else if next == ')' {
                        depth = depth.saturating_sub(1);
                    }
                    branch_start = matches!(next, '(' | '|');
                    can_repeat = next == ')';
                    continue;
                }
                '+' | '?' if !extended => {
                    if !can_repeat {
                        out.push('\\');
                    }
                    out.push(next);
                    branch_start = false;
                }
                '{' if !extended => {
                    // A BRE interval needs a preceding atom. A leading
                    // escaped brace is literal, just like a leading \+.
                    bre_interval = can_repeat;
                    if !bre_interval {
                        out.push('\\');
                    }
                    out.push('{');
                    branch_start = false;
                }
                '}' if !extended => {
                    if !bre_interval {
                        out.push('\\');
                    }
                    out.push('}');
                    bre_interval = false;
                    branch_start = false;
                }
                // GNU grep has only these letter escapes. Do not leak Rust
                // syntax (\d, \r, \p, \A, etc.) into its BRE/ERE dialect.
                x if x.is_alphanumeric()
                    && !matches!(x, 'w' | 'W' | 's' | 'S' | 'b' | 'B')
                    && !(command == "sed"
                        && matches!(x, 'a' | 'f' | 'n' | 'r' | 't' | 'v' | 'x')) =>
                {
                    out.push_str(&regex::escape(&x.to_string()));
                    branch_start = false;
                }
                // GNU accepts an escaped non-operator as a literal. In
                // particular Rust rejects backslash + non-ASCII punctuation.
                x if !x.is_ascii() => {
                    out.push_str(&regex::escape(&x.to_string()));
                    branch_start = false;
                }
                x => {
                    out.push('\\');
                    out.push(x);
                    branch_start = false;
                }
            }
            can_repeat = true;
            continue;
        }
        if !extended {
            let leading_anchor = ch == '^' && branch_start;
            match ch {
                '*' if !can_repeat => out.push_str(r"\*"),
                '^' if !branch_start => out.push_str(r"\^"),
                '$' if i < chars.len()
                    && !(chars.get(i) == Some(&'\\')
                        && matches!(chars.get(i + 1), Some(')' | '|'))) =>
                {
                    out.push_str(r"\$")
                }
                '(' | ')' | '{' | '}' | '+' | '?' | '|' => {
                    out.push('\\');
                    out.push(ch);
                }
                _ => out.push(ch),
            }
            branch_start = false;
            can_repeat = !leading_anchor;
        } else {
            match ch {
                '(' => {
                    depth += 1;
                    out.push(ch);
                    branch_start = true;
                }
                ')' if depth == 0 => {
                    out.push_str(r"\)");
                    branch_start = false;
                }
                ')' => {
                    depth -= 1;
                    out.push(ch);
                    branch_start = false;
                }
                '|' => {
                    out.push(ch);
                    branch_start = true;
                }
                _ => {
                    out.push(ch);
                    branch_start = false;
                }
            }
        }
    }
    Ok(out)
}

fn fixed_spans(needle: &str, hay_bytes: &[u8], insensitive: bool) -> Vec<(usize, usize)> {
    let needle_bytes = needle.as_bytes();
    let mut spans = Vec::new();
    if needle_bytes.is_empty() {
        return spans;
    }
    let mut start = 0usize;
    while start + needle_bytes.len() <= hay_bytes.len() {
        let candidate = &hay_bytes[start..start + needle_bytes.len()];
        let hit = if insensitive {
            candidate
                .iter()
                .zip(needle_bytes)
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
        } else {
            candidate == needle_bytes
        };
        if hit {
            spans.push((start, start + needle_bytes.len()));
            start += needle_bytes.len();
        } else {
            start += 1;
        }
    }
    spans
}

fn grep_regex_spans<'a>(regex: &Regex, raw: &'a [u8]) -> Vec<&'a [u8]> {
    let text = String::from_utf8_lossy(raw);
    let matches = regex.find_iter(&text).filter(|span| !span.is_empty());
    if let std::borrow::Cow::Borrowed(_) = text {
        return matches.map(|span| &raw[span.range()]).collect();
    }
    // Regex offsets refer to the lossy view; preserve the original bytes of
    // a matched invalid sequence when publishing a span.
    let mut boundaries = vec![0; text.len() + 1];
    let (mut view, mut original) = (0, 0);
    for chunk in raw.utf8_chunks() {
        for offset in 0..=chunk.valid().len() {
            boundaries[view + offset] = original + offset;
        }
        view += chunk.valid().len();
        original += chunk.valid().len();
        if !chunk.invalid().is_empty() {
            view += '\u{fffd}'.len_utf8();
            original += chunk.invalid().len();
            boundaries[view] = original;
        }
    }
    matches
        .map(|span| &raw[boundaries[span.start()]..boundaries[span.end()]])
        .collect()
}

fn parse_grep_plan(args: &[String]) -> Result<GrepPlan, FlintError> {
    // C54: combined short flags (`-rn`, `-rc`) are observed CD run forms;
    // `A`/`B`/`C` take a context length attached (`-A1`) or as the next
    // argument (`-A 1`). C55 pins the full observed surface: `-o`, `-l`,
    // `-h`, the -E/-F/-G dialects, and the verbatim refusal for anything
    // outside the advertised list — including `--exclude`, which is dead
    // code in the CD reference (g4/g5) and must refuse, not filter.
    let mut plan = GrepPlan {
        number: false,
        insensitive: false,
        invert: false,
        fixed: false,
        recursive: false,
        follow_links: false,
        implicit_directory: false,
        count: false,
        text_mode: false,
        after: 0,
        before: 0,
        context_requested: false,
        include: Vec::new(),
        exclude_dir: Vec::new(),
        only_matching: false,
        files_with_matches: false,
        no_prefix: false,
        extended: false,
        pattern: None,
        paths: Vec::new(),
    };
    let mut saw_pattern = false;
    let mut options = true;
    let mut before = None;
    let mut after = None;
    let mut symmetric = None;
    let mut index = 0usize;
    while index < args.len() {
        let raw = args[index].as_str();
        if options && raw == "--" {
            options = false;
            index += 1;
            continue;
        }
        let value = if options { raw } else { "" };
        let mut consumed_next = false;
        if let Some(rest) = value.strip_prefix("--include=") {
            plan.include.push(rest.to_string());
        } else if value == "--include" {
            match args.get(index + 1) {
                Some(next) => {
                    plan.include.push(next.clone());
                    consumed_next = true;
                }
                None => return Err(grep_flag_refusal(value)),
            }
        } else if let Some(rest) = value.strip_prefix("--exclude-dir=") {
            plan.exclude_dir.push(rest.to_string());
        } else if value == "--exclude-dir" {
            match args.get(index + 1) {
                Some(next) => {
                    plan.exclude_dir.push(next.clone());
                    consumed_next = true;
                }
                None => return Err(grep_flag_refusal(value)),
            }
        } else if value == "--ignore-case" {
            plan.insensitive = true;
        } else if value == "--invert-match" {
            plan.invert = true;
        } else if value == "--line-number" {
            plan.number = true;
        } else if value == "--count" {
            plan.count = true;
        } else if value == "--files-with-matches" {
            plan.files_with_matches = true;
        } else if value == "--no-filename" {
            plan.no_prefix = true;
        } else if value == "--recursive" {
            plan.recursive = true;
        } else if value == "--extended-regexp" {
            plan.extended = true;
            plan.fixed = false;
        } else if value == "--fixed-strings" {
            plan.fixed = true;
        } else if value == "--basic-regexp" {
            plan.fixed = false;
            plan.extended = false;
        } else if value == "--only-matching" {
            plan.only_matching = true;
        } else if value == "--text" {
            plan.text_mode = true;
        } else if let Some(rest) = value.strip_prefix("--after-context=") {
            after = Some(parse_grep_count(rest, "--after-context")?);
        } else if let Some(rest) = value.strip_prefix("--before-context=") {
            before = Some(parse_grep_count(rest, "--before-context")?);
        } else if let Some(rest) = value.strip_prefix("--context=") {
            symmetric = Some(parse_grep_count(rest, "--context")?);
        } else if matches!(value, "--before-context" | "--after-context" | "--context") {
            let raw_count = args
                .get(index + 1)
                .ok_or_else(|| grep_flag_refusal(value))?;
            let count = Some(parse_grep_count(raw_count, value)?);
            match value {
                "--before-context" => before = count,
                "--after-context" => after = count,
                _ => symmetric = count,
            }
            consumed_next = true;
        } else if value.starts_with("--") {
            // C55 g4/g5: refused with the verbatim observed construct.
            return Err(grep_flag_refusal(value));
        } else if value.starts_with('-') && value.len() > 1 {
            let chars: Vec<char> = value.chars().skip(1).collect();
            let mut cursor = 0usize;
            while cursor < chars.len() {
                match chars[cursor] {
                    'n' => plan.number = true,
                    'i' => plan.insensitive = true,
                    'v' => plan.invert = true,
                    'E' => {
                        plan.extended = true;
                        plan.fixed = false;
                    }
                    'F' => plan.fixed = true,
                    'G' => {
                        plan.extended = false;
                        plan.fixed = false;
                    }
                    'R' => {
                        plan.recursive = true;
                        plan.follow_links = true;
                    }
                    'r' => plan.recursive = true,
                    'c' => plan.count = true,
                    'a' => plan.text_mode = true,
                    'o' => plan.only_matching = true,
                    'l' => plan.files_with_matches = true,
                    'h' => plan.no_prefix = true,
                    'A' | 'B' | 'C' => {
                        let flag = chars[cursor];
                        let rest: String = chars[cursor + 1..].iter().collect();
                        let (count, ate_next) = if !rest.is_empty() {
                            if !rest.bytes().all(|byte| byte.is_ascii_digit()) {
                                return Err(grep_count_refusal(&format!("-{flag}")));
                            }
                            (
                                rest.parse::<usize>()
                                    .map_err(|_| grep_count_refusal(&format!("-{flag}")))?,
                                false,
                            )
                        } else {
                            match args.get(index + 1) {
                                Some(next) => match next.parse::<usize>() {
                                    Ok(count) => (count, true),
                                    Err(_) => return Err(grep_count_refusal(&format!("-{flag}"))),
                                },
                                None => return Err(grep_flag_refusal(value)),
                            }
                        };
                        match flag {
                            'A' => after = Some(count),
                            'B' => before = Some(count),
                            _ => symmetric = Some(count),
                        }
                        if ate_next {
                            consumed_next = true;
                        }
                        break;
                    }
                    _ => return Err(grep_flag_refusal(value)),
                }
                cursor += 1;
            }
        } else if !saw_pattern {
            saw_pattern = true;
            plan.pattern = Some(raw.to_owned());
        } else {
            plan.paths.push(raw.to_owned());
        }
        index += consumed_next as usize + 1;
    }
    plan.context_requested = before.is_some() || after.is_some() || symmetric.is_some();
    plan.before = before.or(symmetric).unwrap_or(0);
    plan.after = after.or(symmetric).unwrap_or(0);
    plan.implicit_directory = plan.recursive && plan.pattern.is_some() && plan.paths.is_empty();
    if plan.implicit_directory {
        plan.paths.push(".".into());
    }
    Ok(plan)
}

/// Everything else is an ordinary file operand.
///
/// Checksums read no flags (`--binary`/`--tag` are not offered), so a
/// `-`-prefixed word is either the stdin operand or a refusal: it is never
/// silently dropped, and never mistaken for a file literally named `-`.
/// `--` ends option parsing exactly as it does for `cat`, so
/// `sha256sum -- -weird` names a file called `-weird`.
///
/// The single-operand restriction that used to live here ("accepts one file or
/// stdin") was the divergence C33 closed: the reference digests every operand
/// it can read, in argument order.
fn parse_hash_plan(algorithm: HashAlgorithm, args: &[String]) -> Result<HashPlan, FlintError> {
    let mut inputs = Vec::new();
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
            continue;
        }
        if options && arg.starts_with('-') && arg != "-" {
            return Err(unsupported_option(arg));
        }
        inputs.push(match arg.as_str() {
            "-" | "/dev/stdin" => HashInput::Stdin(arg.clone()),
            "/dev/null" => HashInput::Empty(arg.clone()),
            path => HashInput::File(path.to_string()),
        });
    }
    Ok(HashPlan { algorithm, inputs })
}

fn parse_mkdir_plan(args: &[String]) -> Result<MkdirPlan, FlintError> {
    let mut parents = false;
    let mut paths = Vec::new();
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
        } else if options && matches!(arg.as_str(), "-p" | "--parents") {
            parents = true;
        } else if options && arg.starts_with('-') && arg != "-" {
            return Err(unsupported_option(arg));
        } else {
            paths.push(arg.clone());
        }
    }
    Ok(MkdirPlan { parents, paths })
}

fn parse_touch_plan(args: &[String]) -> Result<TouchPlan, FlintError> {
    let mut timestamp = None;
    let mut paths = Vec::new();
    let mut options = true;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if options && arg == "--" {
            options = false;
            index += 1;
        } else if options && arg == "-t" {
            let Some(value) = args.get(index + 1) else {
                return Err(FlintError::new(
                    ErrorCode::ExecutionFailed,
                    "touch: option requires an argument -- 't'",
                ));
            };
            timestamp.get_or_insert_with(|| value.clone());
            index += 2;
        } else if options && arg.starts_with('-') && arg != "-" {
            return Err(unsupported_option(arg));
        } else {
            paths.push(arg.clone());
            index += 1;
        }
    }
    Ok(TouchPlan { timestamp, paths })
}

fn parse_rm_plan(args: &[String]) -> Result<RmPlan, FlintError> {
    let mut force = false;
    let mut recursive = false;
    let mut paths = Vec::new();
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
        } else if options && matches!(arg.as_str(), "--force") {
            force = true;
        } else if options && matches!(arg.as_str(), "--recursive") {
            recursive = true;
        } else if options && arg.starts_with('-') && arg != "-" {
            let flags = arg.strip_prefix('-').unwrap();
            if flags.is_empty() || !flags.chars().all(|flag| matches!(flag, 'f' | 'r' | 'R')) {
                return Err(unsupported_option(arg));
            }
            force |= flags.contains('f');
            recursive |= flags.contains('r') || flags.contains('R');
        } else {
            paths.push(arg.clone());
        }
    }
    Ok(RmPlan {
        force,
        recursive,
        paths,
        recursive_targets: Vec::new(),
    })
}

fn parse_touch_stamp(raw: &str) -> Result<std::time::SystemTime, FlintError> {
    use chrono::{Local, TimeZone};
    let (digits, seconds) = match raw.split_once('.') {
        Some((head, tail)) => (head, Some(tail)),
        None => (raw, None),
    };
    if !digits.chars().all(|ch| ch.is_ascii_digit())
        || !matches!(digits.len(), 8 | 10 | 12)
        || seconds
            .is_some_and(|value| value.len() != 2 || !value.chars().all(|ch| ch.is_ascii_digit()))
    {
        return Err(FlintError::new(
            ErrorCode::ExecutionFailed,
            format!("touch: invalid date format '{raw}'"),
        ));
    }
    let number =
        |start: usize, length: usize| digits[start..start + length].parse::<u32>().unwrap();
    let (year, offset) = match digits.len() {
        8 => (chrono::Local::now().year(), 0),
        10 => {
            let year = number(0, 2) as i32;
            (if year < 70 { 2000 + year } else { 1900 + year }, 2)
        }
        _ => (number(0, 4) as i32, 4),
    };
    let month = number(offset, 2);
    let day = number(offset + 2, 2);
    let hour = number(offset + 4, 2);
    let minute = number(offset + 6, 2);
    let second = seconds
        .map(|value| value.parse::<u32>().unwrap())
        .unwrap_or(0);
    use chrono::Datelike;
    let naive = chrono::NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|date| date.and_hms_opt(hour, minute, second))
        .ok_or_else(|| {
            FlintError::new(
                ErrorCode::ExecutionFailed,
                format!("touch: invalid date format '{raw}'"),
            )
        })?;
    match Local.from_local_datetime(&naive) {
        chrono::LocalResult::Single(value) | chrono::LocalResult::Ambiguous(value, _) => Ok(
            std::time::SystemTime::from(value.with_timezone(&chrono::Utc)),
        ),
        chrono::LocalResult::None => Err(FlintError::new(
            ErrorCode::ExecutionFailed,
            format!("touch: invalid date format '{raw}'"),
        )),
    }
}

fn parse_transfer_plan(name: &str, args: &[String]) -> Result<TransferPlan, FlintError> {
    let mut operands = Vec::new();
    let mut recursive = false;
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
        } else if options && name == "cp" && arg == "-r" {
            recursive = true;
        } else if options && arg.starts_with('-') && arg != "-" {
            return Err(unsupported_option(arg));
        } else {
            operands.push(arg.clone());
        }
    }
    Ok(TransferPlan {
        operands,
        recursive,
        targets: None,
    })
}

fn parse_mv_plan(args: &[String]) -> Result<MvPlan, FlintError> {
    if let Some(option) = args.iter().find(|arg| arg.starts_with('-')) {
        return Err(unsupported_option(option));
    }
    Ok(MvPlan {
        paths: (args.len() == 2).then(|| (args[0].clone(), args[1].clone())),
    })
}

fn parse_diff_plan(args: &[String]) -> Result<DiffPlan, FlintError> {
    use crate::diff_options::{self, BadArg, Style};
    let mut flags = diff_options::parse(args).map_err(|err| match err {
        BadArg::Unknown(v) => text_coreutils::diff_unknown_flag(&v),
        BadArg::LabelMissing => text_coreutils::diff_label_missing(),
        BadArg::TooManyLabels => {
            text_coreutils::unsupported_plain("diff supports at most two labels".into())
        }
        BadArg::Invalid(msg) => text_coreutils::unsupported_plain(msg),
    })?;
    let mode = match flags.style {
        Style::Brief => DiffMode::Brief,
        Style::Unified | Style::Context => DiffMode::Unified,
        Style::Normal | Style::Groups => DiffMode::Normal,
    };
    Ok(DiffPlan {
        operands: std::mem::take(&mut flags.operands),
        labels: std::mem::take(&mut flags.labels),
        options: std::mem::take(&mut flags.options),
        recursive: flags.recursive,
        mode,
        flags,
    })
}

fn parse_du_plan(args: &[String]) -> Result<DuPlan, FlintError> {
    crate::du_usage::parse(args).map_err(|e| FlintError::new(ErrorCode::UnsupportedConstruct, e))
}

fn parse_test_plan(name: &str, args: &[String]) -> Result<TestPlan, FlintError> {
    let args = if name == "[" {
        if args.last().is_none_or(|word| word != "]") {
            return Err(FlintError::new(
                ErrorCode::UnsupportedConstruct,
                "Flint does not support [: missing closing ]; rewrite using the supported batch-shell subset",
            ));
        }
        &args[..args.len() - 1]
    } else {
        args
    };
    if let [operator, value] = args {
        if matches!(operator.as_str(), "-n" | "-z") {
            return Ok(TestPlan::String {
                left: value.clone(),
                operator: if operator == "-z" { "=" } else { "!=" }.into(),
                right: String::new(),
            });
        }
    }
    if args.first().is_some_and(|arg| {
        arg.starts_with('-') && !matches!(arg.as_str(), "-e" | "-f" | "-d" | "-s")
    }) {
        return Err(FlintError::new(
            ErrorCode::UnsupportedConstruct,
            format!(
                "Flint does not support test option {}; rewrite using the supported batch-shell subset",
                args[0]
            ),
        ));
    }
    match args {
        [] => Ok(TestPlan::NoArgs),
        [operator, path] if matches!(operator.as_str(), "-e" | "-f" | "-d" | "-s") => {
            Ok(TestPlan::File {
                operator: operator.clone(),
                path: path.clone(),
            })
        }
        [left, operator, right] if matches!(operator.as_str(), "=" | "==" | "!=") => {
            Ok(TestPlan::String {
                left: left.clone(),
                operator: operator.clone(),
                right: right.clone(),
            })
        }
        [left, operator, right]
            if matches!(
                operator.as_str(),
                "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge"
            ) =>
        {
            Ok(TestPlan::Numeric {
                left: left
                    .parse()
                    .map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid integer"))?,
                operator: operator.clone(),
                right: right
                    .parse()
                    .map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid integer"))?,
            })
        }
        [value] => Ok(TestPlan::Single(value.clone())),
        _ => {
            let rendered = args.join(" ");
            Err(FlintError::new(
                ErrorCode::UnsupportedConstruct,
                format!(
                    "Flint does not support test/[ expression: {rendered}; rewrite using the supported batch-shell subset"
                ),
            ))
        }
    }
}

fn dirname_operands(args: &[String]) -> Result<Vec<&str>, FlintError> {
    let mut operands = Vec::new();
    let mut options = true;
    for arg in args {
        if options && arg == "--" {
            options = false;
            continue;
        }
        if options && arg.starts_with('-') && arg.len() > 1 {
            return Err(FlintError::new(
                ErrorCode::UnsupportedConstruct,
                format!("dirname does not support option {arg}; use dirname -- NAME"),
            ));
        }
        operands.push(arg.as_str());
    }
    Ok(operands)
}

/// Pure string path operations must understand explicitly Windows-spelled
/// operands on Unix too. Do not use this for filesystem access or authority.
/// Ambiguous relative names retain native Path semantics.
fn windows_lexical_parts(name: &str) -> Option<(&str, &str)> {
    fn sep(b: u8) -> bool {
        matches!(b, b'/' | b'\\')
    }
    fn drive(s: &[u8]) -> bool {
        s.len() >= 2 && s[0].is_ascii_alphabetic() && s[1] == b':'
    }
    let bytes = name.as_bytes();
    let (prefix, unc) = if drive(bytes) {
        (2, false)
    } else if bytes.starts_with(b"\\\\?\\") && drive(&bytes[4..]) {
        (6, false)
    } else if bytes.starts_with(b"\\\\?\\")
        && bytes
            .get(4..8)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"UNC\\"))
    {
        (8, true)
    } else if bytes.starts_with(b"\\\\") {
        (2, true)
    } else {
        return None;
    };
    let mut root = prefix;
    if unc {
        // The server and share together are the volume prefix, never a basename.
        for _ in 0..2 {
            let start = root;
            while root < bytes.len() && !sep(bytes[root]) {
                root += 1;
            }
            if root == start {
                return None;
            }
            if root < bytes.len() {
                root += 1;
            }
        }
    } else if bytes.get(root).is_some_and(|b| sep(*b)) {
        root += 1;
    }
    let rooted = unc || root > prefix;
    let mut end = bytes.len();
    loop {
        while end > root && sep(bytes[end - 1]) {
            end -= 1;
        }
        let mut start = end;
        while start > root && !sep(bytes[start - 1]) {
            start -= 1;
        }
        let leaf = &name[start..end];
        if leaf == "." && start > root {
            end = start;
            continue;
        }
        if leaf.is_empty() {
            return Some(("", if rooted { &name[..root] } else { "." }));
        }
        let mut parent_end = start;
        while parent_end > root && sep(bytes[parent_end - 1]) {
            parent_end -= 1;
        }
        let parent = if parent_end == 0 {
            "."
        } else {
            &name[..parent_end]
        };
        return Some((if matches!(leaf, "." | "..") { "" } else { leaf }, parent));
    }
}

fn lexical_basename(name: &str) -> &str {
    if let Some((base, _)) = windows_lexical_parts(name) {
        base
    } else {
        Path::new(name)
            .file_name()
            .and_then(|part| part.to_str())
            .unwrap_or_default()
    }
}

fn lexical_dirname(name: &str) -> &str {
    if let Some((_, parent)) = windows_lexical_parts(name) {
        return parent;
    }
    let path = Path::new(name);
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| {
            if path.has_root() && path.parent().is_none() {
                path
            } else {
                Path::new(".")
            }
        })
        .to_str()
        .unwrap_or(".")
}

fn dirname(args: &[String], cwd: &Path) -> Result<BuiltinOutput, FlintError> {
    let operands = dirname_operands(args)?;
    if operands.is_empty() {
        return Ok(output_with_stderr(
            b"dirname: missing operand\n".to_vec(),
            1,
            cwd,
        ));
    }
    let mut out = String::new();
    for operand in operands {
        out.push_str(lexical_dirname(operand));
        out.push('\n');
    }
    Ok(output(out.into_bytes(), 0, cwd))
}

/// Why an operand could not be read. Mirrors embedded Flint's classifier:
/// these are ORDINARY COMMAND FAILURES — a shell diagnostic plus a nonzero
/// status that the list machinery and `$?` observe — not Flint execution
/// failures. The script continues.
enum OperandFailure {
    Missing,
    IsDirectory,
    NotADirectory,
    /// The OS refused a directory that exists (FLINT-CD-003): reporting it as
    /// missing would be a lie about the filesystem.
    PermissionDenied,
    /// `cd ''`. The reference rejects an empty operand outright rather than
    /// treating it as the current directory, and says so in its own words.
    NullDirectory,
    Unreadable(String),
}

impl OperandFailure {
    fn from_metadata_error(error: FlintError) -> Result<Self, FlintError> {
        Ok(match error.io_failure {
            Some(IoFailure::NotFound) => Self::Missing,
            Some(IoFailure::NotADirectory) => Self::NotADirectory,
            Some(IoFailure::PermissionDenied) => Self::PermissionDenied,
            Some(IoFailure::IsDirectory) => Self::IsDirectory,
            Some(_) => Self::Unreadable(error.message),
            None => return Err(error),
        })
    }

    fn reason(&self) -> &str {
        match self {
            Self::Missing => "No such file or directory",
            Self::IsDirectory => "Is a directory",
            Self::NotADirectory => "Not a directory",
            Self::PermissionDenied => "Permission denied",
            Self::NullDirectory => "null directory",
            Self::Unreadable(reason) => reason,
        }
    }
}

/// The shared read-path classifier: does this operand name something a
/// builtin can read? Existence and kind come from metadata; the read itself
/// can still fail (`Unreadable`).
fn classify_operand(filesystem: &FileSystem, cwd: &Path, path: &str) -> Result<(), OperandFailure> {
    match filesystem.metadata(cwd, Path::new(path)) {
        Ok(metadata) if metadata.is_dir() => Err(OperandFailure::IsDirectory),
        Ok(_) => Ok(()),
        Err(_) => Err(OperandFailure::Missing),
    }
}

/// One `digest<SP><SP>label\n` line, in GNU's layout.
///
/// The separator is TWO SPACES, not a tab: that is the coreutils checksum
/// format, and it is load-bearing because a `*`/` ` marker (GNU's binary-mode
/// flag) is what tells the format apart from a bare `digest<SP>label`. Flint
/// emits the text-mode spelling unconditionally — see the C33 contract test,
/// which pins the exact bytes against the reference for both algorithms.
///
/// Digests are computed over RAW BYTES, never over a decoded `String`, so a
/// file holding NUL or invalid UTF-8 still hashes to its true digest.
fn hash_line(
    algorithm: HashAlgorithm,
    bytes: &[u8],
    label: &str,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<String, FlintError> {
    Ok(format!(
        "{}  {label}\n",
        algorithm.digest(bytes, cancel_reason)?
    ))
}

/// The failed-operand result: diagnostic on stderr, nonzero status, script
/// continues. Message shapes are embedded's (`operand_failure`).
fn operand_failure(
    command: &str,
    name: &str,
    failure: OperandFailure,
    cwd: &Path,
) -> BuiltinOutput {
    let (message, code) = match (command, &failure) {
        (
            "head" | "tail",
            OperandFailure::Missing
            | OperandFailure::NotADirectory
            | OperandFailure::PermissionDenied,
        ) => (
            format!(
                "{command}: cannot open '{name}' for reading: {}\n",
                failure.reason()
            ),
            1,
        ),
        ("head" | "tail", _) => (
            format!("{command}: error reading '{name}': {}\n", failure.reason()),
            1,
        ),
        ("sort", OperandFailure::Missing | OperandFailure::NotADirectory) => (
            format!("sort: cannot read: {name}: {}\n", failure.reason()),
            2,
        ),
        ("sort", _) => (
            format!("sort: read failed: {name}: {}\n", failure.reason()),
            2,
        ),
        // `cd: null directory` names no operand -- there is not one to name.
        (_, OperandFailure::NullDirectory) => (format!("{command}: {}\n", failure.reason()), 1),
        _ => (format!("{command}: {name}: {}\n", failure.reason()), 1),
    };
    output_with_stderr(message.into_bytes(), code, cwd)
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

fn printf_integer(value: &str) -> (i64, Option<&'static str>) {
    let value = value.trim_start();
    let (negative, value) = if let Some(value) = value.strip_prefix('-') {
        (true, value)
    } else {
        (false, value.strip_prefix('+').unwrap_or(value))
    };
    let bytes = value.as_bytes();
    let (radix, start) = if bytes.starts_with(b"0x") || bytes.starts_with(b"0X") {
        (16u32, 2)
    } else if bytes.first() == Some(&b'0') {
        (8, 0)
    } else {
        (10, 0)
    };
    let limit = if negative {
        i64::MAX as u128 + 1
    } else {
        i64::MAX as u128
    };
    let mut number = 0u128;
    let mut overflow = false;
    let mut end = start;
    while let Some(byte) = bytes.get(end) {
        let digit = match byte {
            b'0'..=b'9' => u32::from(byte - b'0'),
            b'a'..=b'f' => u32::from(byte - b'a') + 10,
            b'A'..=b'F' => u32::from(byte - b'A') + 10,
            _ => break,
        };
        if digit >= radix {
            break;
        }
        number = match number
            .checked_mul(u128::from(radix))
            .and_then(|number| number.checked_add(u128::from(digit)))
        {
            Some(number) => number,
            None => {
                overflow = true;
                u128::MAX
            }
        };
        end += 1;
    }
    if end == start {
        return (0, Some("invalid number"));
    }

    let out_of_range = overflow || number > limit;
    let number = if out_of_range {
        if negative {
            i64::MIN
        } else {
            i64::MAX
        }
    } else if negative && number == limit {
        i64::MIN
    } else if negative {
        -(number as i64)
    } else {
        number as i64
    };
    let error = if out_of_range {
        Some("Numerical result out of range")
    } else if end < bytes.len() {
        Some(if radix == 8 && matches!(bytes[end], b'8' | b'9') {
            "invalid octal number"
        } else {
            "invalid number"
        })
    } else {
        None
    };
    (number, error)
}

fn printf_format_args(args: &[String]) -> &[String] {
    if args.first().is_some_and(|arg| arg == "--") {
        &args[1..]
    } else {
        args
    }
}

/// Execute a builtin directly without a runtime policy engine.
///
/// Recursive `du` is intentionally unavailable here: descendant reads must be
/// authorized and snapshotted by `FlintRuntime::execute` before execution.
/// C56: DOS `findstr` aliased to grep with its common slash-flags translated
/// (/I -> -i, /N -> -n; the uppercase mapping accepts lowercase /i too).
/// `/S` and `/R` have no honest map -- Flint's grep reads explicit operands,
/// so silently dropping them would return incomplete results. They pass
/// through untranslated and fail as grep pattern/operands, exactly as the
/// executed CD reference observed (b5/b6: literal pattern "/S", missing
/// operand "needle", status 2).
pub fn findstr_to_grep_args(args: &[String]) -> Vec<String> {
    args.iter()
        .map(|arg| match arg.to_ascii_uppercase().as_str() {
            "/I" => "-i".to_string(),
            "/N" => "-n".to_string(),
            _ => arg.clone(),
        })
        .collect()
}

pub fn run_builtin(
    name: &str,
    args: &[String],
    input: &[u8],
    cwd: &Path,
    filesystem: &FileSystem,
) -> Result<BuiltinOutput, FlintError> {
    if name == "du" {
        return Err(FlintError::new(
            ErrorCode::UnsupportedConstruct,
            "du requires recursive read authorization; invoke it through FlintRuntime::execute",
        ));
    }
    let effects = interpret_builtin_effects(name, args)?;
    run_builtin_with_effects(name, args, input, cwd, filesystem, &effects)
}

/// Execute a builtin using the already-derived target interpretation.
///
/// Runtime authorization calls [`interpret_builtin_effects`] once and passes
/// this exact value here. Keeping this lower-level entry point crate-private
/// prevents the execution path from silently selecting a different operand
/// set after authorization.
fn mutation_operand_reason(error: &FlintError) -> Option<&'static str> {
    if error.code != ErrorCode::ExecutionFailed || !error.partial_mutations.is_empty() {
        return None;
    }
    match error.io_failure {
        Some(IoFailure::NotFound) => Some("No such file or directory"),
        Some(IoFailure::NotADirectory) => Some("Not a directory"),
        Some(IoFailure::IsDirectory) => Some("Is a directory"),
        Some(IoFailure::AlreadyExists) => Some("File exists"),
        Some(IoFailure::DirectoryNotEmpty) => Some("Directory not empty"),
        _ => None,
    }
}

fn record_mutation_operand(
    result: &mut BuiltinOutput,
    attempted: Result<PathBuf, FlintError>,
    diagnostic: &str,
) -> Result<(), FlintError> {
    match attempted {
        Ok(path) => result.mutations.push(path),
        Err(mut error) => {
            if let Some(reason) = mutation_operand_reason(&error) {
                let diagnostic = if error.construct.as_deref() == Some("mkdir_blocking_parent") {
                    format!("mkdir: cannot create directory '{}'", error.message)
                } else {
                    diagnostic.to_owned()
                };
                result.code = 1;
                result
                    .stderr
                    .extend_from_slice(format!("{diagnostic}: {reason}\n").as_bytes());
            } else {
                error
                    .partial_mutations
                    .extend(result.mutations.iter().cloned());
                return Err(error);
            }
        }
    }
    Ok(())
}

fn run_transfer(
    command: &str,
    plan: &TransferPlan,
    cwd: &Path,
    filesystem: &FileSystem,
) -> Result<BuiltinOutput, FlintError> {
    let Some((destination, sources)) = plan.operands.split_last() else {
        return Ok(output_with_stderr(
            format!(
                "{command}: missing file operand\nTry '{command} --help' for more information.\n"
            )
            .into_bytes(),
            1,
            cwd,
        ));
    };
    if sources.is_empty() {
        return Ok(output_with_stderr(
            format!("{command}: missing destination file operand after '{destination}'\nTry '{command} --help' for more information.\n").into_bytes(),
            1,
            cwd,
        ));
    }
    let resolved;
    let (directory, targets) = if let Some(targets) = &plan.targets {
        targets
    } else {
        resolved = plan.resolve_targets(cwd, filesystem)?;
        &resolved
    };
    if targets.is_empty() {
        let diagnostic = if destination.is_empty() && sources.len() == 1 {
            if command == "cp" {
                "cp: cannot create regular file '': No such file or directory\n".into()
            } else {
                format!(
                    "mv: cannot move '{}' to '': No such file or directory\n",
                    sources[0]
                )
            }
        } else {
            format!("{command}: target '{destination}' is not a directory\n")
        };
        return Ok(output_with_stderr(diagnostic.into_bytes(), 1, cwd));
    }

    let mut result = output(Vec::new(), 0, cwd);
    for (source, target) in sources.iter().zip(targets) {
        if source.is_empty() {
            result.code = 1;
            result.stderr.extend_from_slice(
                format!("{command}: cannot stat '': No such file or directory\n").as_bytes(),
            );
            continue;
        }
        let source_path = Path::new(source);
        if command == "mv"
            && !*directory
            && source == destination
            && filesystem.entry_metadata(cwd, source_path).is_ok()
        {
            result.code = 1;
            result.stderr.extend_from_slice(
                format!("mv: '{source}' and '{destination}' are the same file\n").as_bytes(),
            );
            continue;
        }
        let display = if *directory {
            format!(
                "{}/{}",
                destination.trim_end_matches(['/', '\\']),
                target.file_name().unwrap_or_default().to_string_lossy()
            )
        } else {
            destination.clone()
        };
        let operation_target = if !*directory && destination.ends_with(['/', '\\']) {
            Path::new(destination)
        } else {
            target.as_path()
        };
        let transfer = filesystem
            .check_transfer_target(cwd, target)
            .and_then(|()| {
                if command == "cp" {
                    filesystem.copy(cwd, source_path, operation_target, plan.recursive)
                } else {
                    filesystem.rename(cwd, source_path, operation_target)
                }
            });
        match transfer {
            Ok(mutations) => result.mutations.extend(mutations),
            Err(mut error) => {
                let message = if error.code == ErrorCode::ExecutionFailed
                    && error.partial_mutations.is_empty()
                {
                    match (error.construct.as_deref(), error.io_failure) {
                        (_, Some(IoFailure::SameFile)) => Some(format!(
                            "{command}: '{source}' and '{display}' are the same file"
                        )),
                        (Some("copy_source"), Some(IoFailure::IsDirectory)) => Some(format!(
                            "cp: -r not specified; omitting directory '{source}'"
                        )),
                        (Some("copy_self_tree"), _) => Some(format!(
                            "cp: cannot copy a directory, '{source}', into itself, '{display}'"
                        )),
                        (Some("copy_destination_access"), _) => Some(format!(
                            "cp: failed to access '{display}': {}",
                            mutation_operand_reason(&error).unwrap_or("I/O error")
                        )),
                        (Some("copy_directory_destination"), Some(IoFailure::AlreadyExists)) => {
                            Some(format!(
                                "cp: cannot overwrite non-directory '{display}' with directory '{source}'"
                            ))
                        }
                        (Some("copy_directory_destination"), _) => Some(format!(
                            "cp: cannot create directory '{display}': {}",
                            mutation_operand_reason(&error).unwrap_or("I/O error")
                        )),
                        (Some("copy_source" | "move_source"), _) => mutation_operand_reason(&error)
                            .map(|reason| format!("{command}: cannot stat '{source}': {reason}")),
                        (Some("move_destination_access"), _) => Some(format!(
                            "mv: failed to access '{display}': {}",
                            mutation_operand_reason(&error).unwrap_or("I/O error")
                        )),
                        (Some("move_directory_destination"), _) => Some(format!(
                            "mv: cannot overwrite non-directory '{display}' with directory '{source}'"
                        )),
                        (Some("move_self_tree"), _) => Some(format!(
                            "mv: cannot move '{source}' to a subdirectory of itself, '{display}'"
                        )),
                        _ if command == "cp" => mutation_operand_reason(&error)
                            .map(|reason| format!("cp: cannot create regular file '{display}': {reason}")),
                        _ => mutation_operand_reason(&error)
                            .map(|reason| format!("mv: cannot move '{source}' to '{display}': {reason}")),
                    }
                } else {
                    None
                };
                if let Some(message) = message {
                    result.code = 1;
                    result.stderr.extend_from_slice(message.as_bytes());
                    result.stderr.push(b'\n');
                } else {
                    if !result.mutations.is_empty() {
                        result.mutations.append(&mut error.partial_mutations);
                        error.partial_mutations = result.mutations;
                        error.cleanup_complete = Some(false);
                    }
                    return Err(error);
                }
            }
        }
    }
    Ok(result)
}

pub(crate) fn run_builtin_with_effects(
    name: &str,
    args: &[String],
    input: &[u8],
    cwd: &Path,
    filesystem: &FileSystem,
    effects: &BuiltinEffects,
) -> Result<BuiltinOutput, FlintError> {
    run_builtin_interruptible(name, args, input, cwd, filesystem, effects, None)
}

pub(crate) fn run_builtin_interruptible(
    name: &str,
    args: &[String],
    input: &[u8],
    cwd: &Path,
    filesystem: &FileSystem,
    effects: &BuiltinEffects,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    run_builtin_with_output_budget(
        name,
        args,
        input,
        cwd,
        filesystem,
        effects,
        cancel_reason,
        crate::api::ExecutionLimits::default().combined_observed_bytes,
    )
}

pub(crate) fn run_builtin_with_output_budget(
    name: &str,
    args: &[String],
    input: &[u8],
    cwd: &Path,
    filesystem: &FileSystem,
    effects: &BuiltinEffects,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
    output_budget: u64,
) -> Result<BuiltinOutput, FlintError> {
    match name {
        ":" | "true" | "false" => Ok(output(Vec::new(), if name == "false" { 1 } else { 0 }, cwd)),
        "echo" => {
            let suppress_newline = args.first().map(String::as_str) == Some("-n");
            let values = if suppress_newline { &args[1..] } else { args };
            let mut bytes = values.join(" ").into_bytes();
            if !suppress_newline {
                bytes.push(b'\n');
            }
            Ok(output(bytes, 0, cwd))
        }
        "printf" => {
            let args = printf_format_args(args);
            let format = args.first().map(String::as_str).unwrap_or_default();
            let (stdout, stderr, status) = printf_format::render(
                format,
                &args[args.len().min(1)..],
                usize::try_from(output_budget).unwrap_or(usize::MAX),
                printf_integer,
                || check_cancellation(cancel_reason),
            )
            .map_err(|failure| match failure {
                printf_format::Failure::Unsupported(ch) => unsupported_option(&format!("%{ch}")),
                printf_format::Failure::OutputLimit => FlintError::new(
                    ErrorCode::OutputLimitExceeded,
                    "combined output limit exceeded",
                ),
                printf_format::Failure::Interrupted(error) => error,
            })?;
            let mut result = output(stdout, status, cwd);
            result.stderr = stderr;
            Ok(result)
        }
        "pwd" => {
            // D-13 ignores operands; `-P` is the one stateful distinction,
            // resolving a logical cwd through the filesystem for display.
            let path = if args.first().map(String::as_str) == Some("-P") {
                filesystem.resolve_existing(
                    cwd,
                    Path::new("."),
                    crate::filesystem::EffectKind::Read,
                )?
            } else {
                effects
                    .pwd_logical_cwd
                    .clone()
                    .unwrap_or_else(|| cwd.to_path_buf())
            };
            Ok(output(format!("{}\n", path.display()).into_bytes(), 0, cwd))
        }
        "cd" => {
            if let Some((code, diagnostic)) = effects.cd_failure {
                let mut result = output(Vec::new(), code, cwd);
                result.stderr.extend_from_slice(diagnostic.as_bytes());
                return Ok(result);
            }
            let target = effects.cd_target.as_deref().unwrap_or(".");
            // D-14: `cd ''` is rejected as a null directory before the
            // filesystem is touched, and the message names no operand -- there
            // is not one to name.
            if target.is_empty() && args.first().is_some_and(String::is_empty) {
                return Ok(operand_failure(
                    "cd",
                    target,
                    OperandFailure::NullDirectory,
                    cwd,
                ));
            }
            let path_target = if target.is_empty() { "." } else { target };
            // Virtual I/O devices cannot become a working directory.
            let virtual_path = path_target.replace('\\', "/").to_ascii_lowercase();
            if virtual_path.starts_with("/dev/") {
                let normalized =
                    PathBuf::from(path_target.replace('/', std::path::MAIN_SEPARATOR_STR));
                let declared_absent = if normalized.is_absolute() {
                    normalized
                } else {
                    cwd.join(normalized)
                };
                return Err(FlintError::new(
                    ErrorCode::IoDenied,
                    format!(
                        "FlintIo rejected an undeclared Read effect on {}",
                        declared_absent.display()
                    ),
                ));
            }
            let plan = effects
                .cd_path
                .clone()
                .unwrap_or_else(|| plan_cd_path(cwd, cwd, target));
            for component in &plan.discarded {
                let metadata = match filesystem.metadata(cwd, component) {
                    Ok(metadata) => metadata,
                    Err(error)
                        if matches!(error.code, ErrorCode::IoDenied | ErrorCode::PolicyDenied) =>
                    {
                        return Err(error);
                    }
                    Err(error) => {
                        let failure = match error.io_failure {
                            Some(IoFailure::PermissionDenied) => OperandFailure::PermissionDenied,
                            // A child below a non-directory never existed as
                            // a traversable path; only the non-directory
                            // component itself gets the specific diagnosis.
                            Some(IoFailure::NotADirectory) => OperandFailure::Missing,
                            Some(IoFailure::NotFound) => OperandFailure::Missing,
                            Some(_) | None => OperandFailure::Unreadable(error.message.clone()),
                        };
                        return Ok(operand_failure("cd", target, failure, cwd));
                    }
                };
                if !metadata.is_dir() {
                    return Ok(operand_failure(
                        "cd",
                        target,
                        OperandFailure::NotADirectory,
                        cwd,
                    ));
                }
            }
            // Embedded: a cd that cannot happen is an operand-failure RESULT
            // (`cd: nope: No such file or directory`, status 1) and the cwd
            // stays put -- the script continues. A confinement refusal is a
            // denial, not a missing directory: propagate it instead of
            // flattening every resolve error into Missing. The remaining
            // resolve failures are classified by the OS failure the layer
            // carried across, so a denied directory does not claim to be
            // absent and an unreadable one says why.
            let resolved = match filesystem.resolve_existing(
                cwd,
                &plan.path,
                crate::filesystem::EffectKind::Read,
            ) {
                Ok(resolved) => resolved,
                Err(error)
                    if matches!(error.code, ErrorCode::IoDenied | ErrorCode::PolicyDenied) =>
                {
                    return Err(error)
                }
                Err(error) => {
                    let failure = match error.io_failure {
                        Some(IoFailure::PermissionDenied) => OperandFailure::PermissionDenied,
                        Some(IoFailure::NotADirectory) => OperandFailure::NotADirectory,
                        Some(IoFailure::NotFound) => OperandFailure::Missing,
                        Some(_) | None => OperandFailure::Unreadable(error.message.clone()),
                    };
                    return Ok(operand_failure("cd", target, failure, cwd));
                }
            };
            if !filesystem.metadata(cwd, &resolved)?.is_dir() {
                return Ok(operand_failure(
                    "cd",
                    target,
                    OperandFailure::NotADirectory,
                    cwd,
                ));
            }
            let stdout = if effects.cd_print_destination {
                format!("{target}\n").into_bytes()
            } else {
                Vec::new()
            };
            Ok(output(stdout, 0, &resolved))
        }
        "cat" => {
            // D-15: `cat` is the only reader that takes more than one operand,
            // so it is the only one that can show multi-operand continuation.
            // Each operand contributes in the order it was written; a failed
            // operand contributes its own diagnostic WITHOUT stopping the ones
            // after it and WITHOUT discarding what already read. Any failure
            // makes the command fail, and that is a shell result, not an abort.
            let plan = effects.cat_plan.as_ref().expect("cat interpretation");
            let mut out = Vec::new();
            let mut formatter = cat_format::Formatter::new(plan.format);
            let mut append = |input: &[u8]| -> Result<(), FlintError> {
                for chunk in input.chunks(64 * 1024) {
                    check_cancellation(cancel_reason)?;
                    formatter.append(chunk, &mut out);
                }
                Ok(())
            };
            let mut stderr = Vec::new();
            let mut code = 0;
            if plan.inputs.is_empty() {
                append(input)?;
            }
            let mut unread_stdin = input;
            for source in &plan.inputs {
                check_cancellation(cancel_reason)?;
                let path = match source {
                    CatInput::Stdin => {
                        append(std::mem::take(&mut unread_stdin))?;
                        continue;
                    }
                    CatInput::Empty => continue,
                    CatInput::File(path) => path,
                };
                if let Err(failure) = classify_operand(filesystem, cwd, path) {
                    let reported = operand_failure("cat", path, failure, cwd);
                    stderr.extend_from_slice(&reported.stderr);
                    code = reported.code;
                    continue;
                }
                match filesystem.read_interruptible(cwd, Path::new(path), None, cancel_reason) {
                    Ok(bytes) => append(&bytes)?,
                    Err(error)
                        if matches!(
                            error.code,
                            ErrorCode::Cancelled
                                | ErrorCode::TimedOut
                                | ErrorCode::IoDenied
                                | ErrorCode::PolicyDenied
                        ) =>
                    {
                        return Err(error)
                    }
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
            let mut result = output(out, code, cwd);
            result.stderr = stderr;
            Ok(result)
        }
        "head" | "tail" => text_coreutils::head_tail(
            name,
            effects
                .head_tail_plan
                .as_ref()
                .expect("head/tail interpretation"),
            filesystem,
            cwd,
            input,
            effects.stdin_is_file,
            output_budget,
            cancel_reason,
        ),
        "nl" => {
            let plan = effects.nl_plan.as_ref().expect("nl interpretation");
            if let Some(message) = &plan.refusal {
                return Ok(refusal(message.clone(), cwd));
            }
            let mut result = output(Vec::new(), 0, cwd);
            let mut shared = text_coreutils::byte_records(input);
            let mut number = 0usize;
            for spec in &plan.inputs {
                let mut lines = match TextLines::read(filesystem, cwd, spec, cancel_reason)? {
                    Ok(lines) => lines,
                    Err(failure) => {
                        let failure = operand_failure("nl", spec.name(), failure, cwd);
                        result.code = failure.code;
                        result.stderr.extend(failure.stderr);
                        continue;
                    }
                };
                while let Some(line) = lines.next(&mut shared) {
                    check_cancellation(cancel_reason)?;
                    if line.is_empty() && !plan.number_all {
                        result.stdout.extend_from_slice(b"       \n");
                    } else {
                        number += 1;
                        result
                            .stdout
                            .extend_from_slice(format!("{number:>6}\t").as_bytes());
                        result.stdout.extend(line);
                        result.stdout.push(b'\n');
                    }
                }
            }
            Ok(result)
        }
        "comm" => {
            let plan = effects.comm_plan.as_ref().expect("comm interpretation");
            if let Some(message) = &plan.refusal {
                return Ok(refusal(message.clone(), cwd));
            }
            run_comm(plan, filesystem, cwd, input, cancel_reason)
        }
        "paste" => {
            let plan = effects.paste_plan.as_ref().expect("paste interpretation");
            if let Some(message) = &plan.refusal {
                return Ok(refusal(message.clone(), cwd));
            }
            run_paste(plan, filesystem, cwd, input, cancel_reason)
        }
        "rev" => {
            let plan = effects.rev_plan.as_ref().expect("rev interpretation");
            if let Some(message) = &plan.refusal {
                return Ok(refusal(message.clone(), cwd));
            }
            run_rev(plan, filesystem, cwd, input, cancel_reason)
        }
        "wc" => text_coreutils::wc(
            effects.wc_plan.as_ref().expect("wc interpretation"),
            filesystem,
            cwd,
            input,
            effects.stdin_is_file,
            cancel_reason,
        ),
        "diff" => text_coreutils::diff_files(
            effects.diff_plan.as_ref().expect("diff interpretation"),
            filesystem,
            cwd,
            input,
            cancel_reason,
            output_budget,
        ),
        "cut" => {
            let plan = effects.cut_plan.as_ref().expect("cut interpretation");
            text_coreutils::cut(plan, filesystem, cwd, input, cancel_reason, output_budget)
        }
        "tr" => {
            let plan = effects.tr_plan.as_ref().expect("tr interpretation");
            text_coreutils::tr(plan, filesystem, cwd, input, cancel_reason)
        }
        "tee" => {
            let plan = effects.tee_plan.as_ref().expect("tee interpretation");
            text_coreutils::tee(plan, filesystem, cwd, input)
        }
        "du" => {
            let plan = effects.du_plan.as_ref().ok_or_else(|| {
                FlintError::new(ErrorCode::InternalError, "du interpretation is missing")
            })?;
            let snapshot = effects.du_snapshot.as_ref().ok_or_else(|| {
                FlintError::new(ErrorCode::InternalError, "du traversal was not authorized")
            })?;
            if plan.targets.len() != snapshot.targets.len() {
                return Err(FlintError::new(
                    ErrorCode::InternalError,
                    "du traversal does not match its targets",
                ));
            }
            let mut out = String::new();
            for (target, snapshot) in plan.targets.iter().zip(&snapshot.targets) {
                check_cancellation(cancel_reason)?;
                if snapshot.display != *target {
                    return Err(FlintError::new(
                        ErrorCode::InternalError,
                        "du traversal target changed after authorization",
                    ));
                }
                for entry in &snapshot.entries_postorder {
                    check_cancellation(cancel_reason)?;
                    out.push_str(&format!(
                        "{}\t{}\n",
                        plan.format_size(entry.bytes),
                        entry.display
                    ));
                }
            }
            Ok(output(out.into_bytes(), 0, cwd))
        }
        "sort" => text_coreutils::sort(
            effects.sort_plan.as_ref().expect("sort interpretation"),
            filesystem,
            cwd,
            input,
            cancel_reason,
            output_budget,
        ),
        "uniq" => text_coreutils::uniq(
            effects.uniq_plan.as_ref().expect("uniq interpretation"),
            filesystem,
            cwd,
            input,
            cancel_reason,
            output_budget,
        ),
        "grep" | "findstr" => {
            let plan = effects.grep_plan.as_ref().expect("grep interpretation");
            let pattern = match &plan.pattern {
                Some(pattern) => pattern,
                // Embedded: a missing pattern is a shell result, not a
                // refusal (`grep: missing pattern`, status 1).
                None => {
                    return Ok(output_with_stderr(
                        b"grep: missing pattern\n".to_vec(),
                        1,
                        cwd,
                    ))
                }
            };
            let regex = if plan.fixed {
                None
            } else {
                let source = gnu_regex_to_rust("grep", pattern, plan.extended)?;
                let expanded = if plan.insensitive {
                    format!("(?i){source}")
                } else {
                    source
                };
                // C55 a7: an invalid pattern is the observed ExecutionFailed
                // refusal carrying the regex crate's parse error.
                Some(Regex::new(&expanded).map_err(|e| {
                    FlintError::new(
                        ErrorCode::ExecutionFailed,
                        format!("grep: invalid regex: {e}"),
                    )
                })?)
            };
            let fixed_needle = if plan.insensitive {
                pattern.to_ascii_lowercase()
            } else {
                pattern.clone()
            };
            let line_matches = |line: &[u8]| -> bool {
                let text = String::from_utf8_lossy(line);
                let matched = if let Some(re) = &regex {
                    re.is_match(&text)
                } else if plan.insensitive {
                    text.to_ascii_lowercase().contains(&fixed_needle)
                } else {
                    text.contains(&fixed_needle)
                };
                matched != plan.invert
            };
            // Embedded (FLINT-GREP-002): grep's status is three-valued —
            // 0 selected, 1 nothing selected, 2 could not search. Keep every
            // successfully opened operand in order, while collecting ordinary
            // operand failures so later files still run.
            //
            // C54 (CD-observed, batches 1-2): a recursive operand expands to
            // one source PER FILE, each displayed as `operand/relative` with
            // forward slashes, in the sorted walk order `search::find`
            // already produces (T01/T02/T04). `--include` filters files by
            // basename glob (T05) and `--exclude-dir` prunes any walk entry
            // with a matching path component (T06).
            struct GrepSource {
                display: Option<String>,
                binary_name: String,
                stdin: bool,
                bytes: Vec<u8>,
            }
            let mut sources: Vec<GrepSource> = Vec::new();
            let mut grep_stderr: Vec<u8> = Vec::new();
            let mut show_names = plan.implicit_directory || plan.paths.len() > 1;
            let counted = plan.count && !plan.files_with_matches;
            let read_source = |path: &Path| {
                check_cancellation(cancel_reason)?;
                filesystem.read_interruptible(
                    cwd,
                    path,
                    plan.text_mode.then_some(crate::search::MAX_GREP_SOURCE),
                    cancel_reason,
                )
            };
            if plan.paths.is_empty() {
                sources.push(GrepSource {
                    display: None,
                    binary_name: "(standard input)".to_string(),
                    stdin: true,
                    bytes: input.to_vec(),
                });
            } else {
                let mut unread_stdin = input;
                for path in &plan.paths {
                    check_cancellation(cancel_reason)?;
                    if !text_coreutils::real_path(path) {
                        let (label, bytes) = if path == "/dev/null" {
                            (path.as_str(), Vec::new())
                        } else {
                            (
                                "(standard input)",
                                std::mem::take(&mut unread_stdin).to_vec(),
                            )
                        };
                        sources.push(GrepSource {
                            display: Some(label.into()),
                            binary_name: label.into(),
                            stdin: path != "/dev/null",
                            bytes,
                        });
                        continue;
                    }
                    let report_failure =
                        |failure: OperandFailure| operand_failure("grep", path, failure, cwd);
                    let p = match filesystem.resolve_existing(
                        cwd,
                        Path::new(path),
                        crate::filesystem::EffectKind::Read,
                    ) {
                        Ok(p) => p,
                        Err(error) => {
                            let failure = match error.io_failure {
                                Some(IoFailure::NotFound) => OperandFailure::Missing,
                                Some(IoFailure::NotADirectory) => OperandFailure::NotADirectory,
                                Some(IoFailure::PermissionDenied) => {
                                    OperandFailure::PermissionDenied
                                }
                                Some(_) => OperandFailure::Unreadable(error.message),
                                None => return Err(error),
                            };
                            grep_stderr.extend(report_failure(failure).stderr);
                            continue;
                        }
                    };
                    let metadata = match filesystem.metadata(cwd, &p) {
                        Ok(metadata) => metadata,
                        Err(error) => {
                            let failure = match error.io_failure {
                                Some(IoFailure::NotFound) => OperandFailure::Missing,
                                Some(IoFailure::NotADirectory) => OperandFailure::NotADirectory,
                                Some(IoFailure::PermissionDenied) => {
                                    OperandFailure::PermissionDenied
                                }
                                Some(_) => OperandFailure::Unreadable(error.message),
                                None => return Err(error),
                            };
                            grep_stderr.extend(report_failure(failure).stderr);
                            continue;
                        }
                    };
                    if metadata.is_dir() {
                        if !plan.recursive {
                            grep_stderr.extend_from_slice(
                                &report_failure(OperandFailure::IsDirectory).stderr,
                            );
                            if counted {
                                sources.push(GrepSource {
                                    display: Some(path.clone()),
                                    binary_name: path.clone(),
                                    stdin: false,
                                    bytes: Vec::new(),
                                });
                            }
                            continue;
                        }
                        show_names = true;
                        let prefix = path.trim_end_matches(['/', '\\']);
                        let base = prefix.rsplit(['/', '\\']).next().unwrap_or(prefix);
                        if !plan.implicit_directory
                            && plan
                                .exclude_dir
                                .iter()
                                .any(|pattern| crate::search::wildcard(pattern, base))
                        {
                            continue;
                        }
                        // CD T01/T02/T04: a recursive operand is one source
                        // per file, prefixed `operand/relative` in sorted
                        // walk order — not one flattened stream.
                        for (entry, relative) in crate::search::grep_files(
                            filesystem,
                            cwd,
                            &p,
                            &plan.exclude_dir,
                            plan.follow_links,
                            cancel_reason,
                        )? {
                            let relative = relative.to_string_lossy().replace('\\', "/");
                            // T05: `--include` filters by basename glob.
                            if !plan.include.is_empty() {
                                let base = relative.rsplit('/').next().unwrap_or(&relative);
                                if !plan
                                    .include
                                    .iter()
                                    .any(|pattern| crate::search::wildcard(pattern, base))
                                {
                                    continue;
                                }
                            }
                            match read_source(&entry) {
                                Ok(bytes) => {
                                    let display = if plan.implicit_directory {
                                        relative
                                    } else {
                                        format!("{prefix}/{relative}")
                                    };
                                    sources.push(GrepSource {
                                        display: Some(display.clone()),
                                        binary_name: display,
                                        stdin: false,
                                        bytes,
                                    });
                                }
                                Err(error) if error.io_failure.is_some() => {
                                    grep_stderr.extend_from_slice(
                                        format!("grep: {}: {}\n", entry.display(), error.message)
                                            .as_bytes(),
                                    );
                                }
                                Err(error) => return Err(error),
                            }
                        }
                    } else {
                        // C55 g1: `--include` filters explicit file operands
                        // by basename glob exactly like walk entries; a
                        // filtered operand produces no source and no target.
                        if !plan.include.is_empty() {
                            let base = p.file_name().and_then(|name| name.to_str()).unwrap_or("");
                            if !plan
                                .include
                                .iter()
                                .any(|pattern| crate::search::wildcard(pattern, base))
                            {
                                continue;
                            }
                        }
                        match read_source(&p) {
                            Ok(bytes) => sources.push(GrepSource {
                                display: Some(path.clone()),
                                binary_name: path.clone(),
                                stdin: false,
                                bytes,
                            }),
                            Err(error) if error.io_failure.is_some() => {
                                grep_stderr.extend(
                                    report_failure(OperandFailure::Unreadable(error.message))
                                        .stderr,
                                );
                            }
                            Err(error) => return Err(error),
                        }
                    }
                }
            }
            let show_names = !plan.no_prefix && show_names;
            let mut out = Vec::new();
            let mut matched_any = false;
            // C55 f4: the `--` separator state is global across sources.
            let mut prev_group: Option<(usize, usize)> = None;
            let mut read_window = crate::search::GrepReadWindow::new(cancel_reason);
            for (source_index, source) in sources.iter().enumerate() {
                check_cancellation(cancel_reason)?;
                let crate::search::GrepSelection {
                    lines,
                    selected,
                    count,
                    binary_match,
                } = read_window.select(
                    &source.bytes,
                    source.stdin,
                    !source.stdin || effects.stdin_is_file,
                    plan,
                    line_matches,
                )?;
                matched_any |= count > 0;
                if counted {
                    // CD P02/P05/P08/P11/T04: `-c` prints one count per
                    // source — prefixed in recursive mode, zero counts
                    // included, binary sources counted as ordinary lines.
                    if show_names {
                        if let Some(display) = &source.display {
                            out.extend_from_slice(display.as_bytes());
                            out.push(b':');
                        }
                    }
                    out.extend_from_slice(format!("{count}\n").as_bytes());
                    continue;
                }
                if plan.files_with_matches {
                    // C55 c1-c6: `-l` names each source with a selection —
                    // `(standard input)` for stdin (c3), matching binaries
                    // named like text (c5) — and its status counts FILES
                    // (c4: no match is status 1 with no output).
                    if count > 0 {
                        let name = source
                            .display
                            .as_deref()
                            .unwrap_or(source.binary_name.as_str());
                        out.extend_from_slice(name.as_bytes());
                        out.push(b'\n');
                    }
                    continue;
                }
                let display = if show_names {
                    source.display.as_deref()
                } else {
                    None
                };
                let emit = |out: &mut Vec<u8>, index: usize, separator, line: &[u8]| {
                    let line = crate::search::grep_record_body(line, false);
                    let mut record = |bytes: &[u8]| {
                        if let Some(name) = display {
                            out.extend_from_slice(name.as_bytes());
                            out.push(separator);
                        }
                        if plan.number {
                            out.extend_from_slice((index + 1).to_string().as_bytes());
                            out.push(separator);
                        }
                        out.extend_from_slice(bytes);
                        out.push(b'\n');
                    };
                    if !plan.only_matching {
                        record(line);
                    } else if let Some(regex) = &regex {
                        for span in grep_regex_spans(regex, line) {
                            record(span);
                        }
                    } else {
                        for (start, end) in fixed_spans(pattern, line, plan.insensitive) {
                            record(&line[start..end]);
                        }
                    }
                };
                if !plan.context_requested {
                    if !plan.only_matching || !plan.invert {
                        for &index in &selected {
                            check_cancellation(cancel_reason)?;
                            emit(&mut out, index, b':', lines[index]);
                        }
                    }
                } else {
                    // CD T08: contiguous or overlapping selections merge into
                    // one group; disjoint groups are separated by a bare
                    // `--` line, with no trailing separator. With `-n`,
                    // selected lines are `N:` and context lines are `N-`.
                    let mut groups: Vec<(usize, usize)> = Vec::new();
                    for &index in &selected {
                        check_cancellation(cancel_reason)?;
                        let start = index.saturating_sub(plan.before);
                        let end = index
                            .saturating_add(plan.after)
                            .min(lines.len().saturating_sub(1));
                        match groups.last_mut() {
                            Some(last) if start <= last.1 + 1 => last.1 = last.1.max(end),
                            _ => groups.push((start, end)),
                        }
                    }
                    for &(start, end) in groups.iter() {
                        check_cancellation(cancel_reason)?;
                        // C55 f1-f5: the `--` separator logic is global across
                        // the whole output stream — disjoint groups separate
                        // (f1), touching windows merge (f2), and the
                        // separator carries across files (f4).
                        let needs_separator = match prev_group {
                            Some((prev_source, prev_end)) => {
                                prev_source != source_index || start > prev_end + 1
                            }
                            None => false,
                        };
                        if needs_separator {
                            out.extend_from_slice(b"--\n");
                        }
                        prev_group = Some((source_index, end));
                        for (index, line) in lines.iter().enumerate().take(end + 1).skip(start) {
                            check_cancellation(cancel_reason)?;
                            let separator = if selected.binary_search(&index).is_ok() {
                                b':'
                            } else {
                                b'-'
                            };
                            emit(&mut out, index, separator, line);
                        }
                    }
                }
                if binary_match {
                    out.extend_from_slice(
                        format!("Binary file {} matches\n", source.binary_name).as_bytes(),
                    );
                    if plan.context_requested {
                        prev_group = Some((source_index, lines.len()));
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
        "sha256sum" | "md5sum" => {
            // C33 / B-13. The reference digests EVERY operand it can read, in
            // argument order, and an unreadable one contributes a diagnostic
            // without stopping the operands after it:
            //
            // ```text
            //   sha256sum a missing b
            //     reference:  <a> + "sha256sum: missing: No such file..." + <b>, status 1
            //     aborting:   "sha256sum: missing: No such file...",            status 1
            // ```
            //
            // Aborting threw away digests that were already in hand, so the
            // bytes a user actually asked for depended on which operand
            // happened to fail. Continuation is the tool's contract; the
            // nonzero status is what keeps it failing closed.
            let command = if name == "md5sum" {
                "md5sum"
            } else {
                "sha256sum"
            };
            let plan = effects
                .sha256_plan
                .as_ref()
                .expect("checksum interpretation");
            let mut out = Vec::new();
            let mut stderr = Vec::new();
            let mut code = 0;
            // No operand at all digests stdin, labelled `-`. That is NOT the
            // same as an operand list containing only `/dev/null`.
            let sources: Vec<Option<&HashInput>> = if plan.inputs.is_empty() {
                vec![None]
            } else {
                plan.inputs.iter().map(Some).collect()
            };
            let mut unread_stdin = input;
            for source in sources {
                check_cancellation(cancel_reason)?;
                let path = match source {
                    None | Some(HashInput::Stdin(_)) => {
                        out.extend_from_slice(
                            hash_line(
                                plan.algorithm,
                                std::mem::take(&mut unread_stdin),
                                source.map_or("-", HashInput::label),
                                cancel_reason,
                            )?
                            .as_bytes(),
                        );
                        continue;
                    }
                    Some(HashInput::Empty(label)) => {
                        // `/dev/null` digests the EMPTY input, which is a real
                        // digest and not an error.
                        out.extend_from_slice(
                            hash_line(plan.algorithm, &[], label, cancel_reason)?.as_bytes(),
                        );
                        continue;
                    }
                    Some(HashInput::File(path)) => path,
                };
                if let Err(failure) = classify_operand(filesystem, cwd, path) {
                    let reported = operand_failure(command, path, failure, cwd);
                    stderr.extend_from_slice(&reported.stderr);
                    code = reported.code;
                    continue;
                }
                match read_path(filesystem, path, cwd) {
                    Ok(bytes) => out.extend_from_slice(
                        hash_line(plan.algorithm, &bytes, path, cancel_reason)?.as_bytes(),
                    ),
                    Err(error) => {
                        let reported = operand_failure(
                            command,
                            path,
                            OperandFailure::Unreadable(error.message),
                            cwd,
                        );
                        stderr.extend_from_slice(&reported.stderr);
                        code = reported.code;
                    }
                }
            }
            let mut result = output(out, code, cwd);
            result.stderr = stderr;
            Ok(result)
        }
        "ls" | "dir" => {
            let plan = effects.ls_plan.as_ref().expect("ls interpretation");
            run_ls(
                &plan.options,
                &plan.targets,
                cwd,
                filesystem,
                cancel_reason,
                None,
                output_budget,
                None,
            )
        }
        "mkdir" | "md" => {
            let plan = effects.mkdir_plan.as_ref().expect("mkdir interpretation");
            if name == "mkdir" && plan.paths.is_empty() {
                return Ok(output_with_stderr(
                    b"mkdir: missing operand\nTry 'mkdir --help' for more information.\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            let mut result = output(Vec::new(), 0, cwd);
            for path in &plan.paths {
                let attempted = if path.is_empty() {
                    Err(FlintError::new(ErrorCode::ExecutionFailed, "empty path")
                        .with_io_failure(IoFailure::NotFound))
                } else {
                    filesystem.create_dir(cwd, Path::new(path), plan.parents)
                };
                record_mutation_operand(
                    &mut result,
                    attempted,
                    &format!("mkdir: cannot create directory '{path}'"),
                )?;
            }
            Ok(result)
        }
        "touch" => {
            let plan = effects.touch_plan.as_ref().expect("touch interpretation");
            if plan.paths.is_empty() {
                return Ok(output_with_stderr(
                    b"touch: missing file operand\nTry 'touch --help' for more information.\n"
                        .to_vec(),
                    1,
                    cwd,
                ));
            }
            let stamp = match plan.timestamp.as_deref().map(parse_touch_stamp).transpose() {
                Ok(stamp) => stamp,
                Err(error) => {
                    return Ok(output_with_stderr(
                        format!("{}\n", error.message).into_bytes(),
                        1,
                        cwd,
                    ))
                }
            };
            let mut result = output(Vec::new(), 0, cwd);
            for path in &plan.paths {
                let attempted = filesystem.touch(cwd, Path::new(path), stamp);
                record_mutation_operand(
                    &mut result,
                    attempted,
                    &format!("touch: cannot touch '{path}'"),
                )?;
            }
            Ok(result)
        }
        "rm" => {
            let plan = effects.rm_plan.as_ref().expect("rm interpretation");
            if plan.paths.is_empty() && !plan.force {
                return Ok(output_with_stderr(
                    b"rm: missing operand\nTry 'rm --help' for more information.\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            let mut result = output(Vec::new(), 0, cwd);
            for (index, path) in plan.paths.iter().enumerate() {
                let operand = PathBuf::from(path);
                let targets = plan
                    .recursive_targets
                    .get(index)
                    .map_or(std::slice::from_ref(&operand), Vec::as_slice);
                for target in targets.iter().rev() {
                    let attempted = if path.is_empty() {
                        Err(FlintError::new(ErrorCode::ExecutionFailed, "empty path")
                            .with_io_failure(IoFailure::NotFound))
                    } else {
                        filesystem.remove_operand(cwd, target, plan.recursive)
                    };
                    if plan.force
                        && attempted.as_ref().is_err_and(|error| {
                            error.code == ErrorCode::ExecutionFailed
                                && matches!(
                                    error.io_failure,
                                    Some(IoFailure::NotFound | IoFailure::NotADirectory)
                                )
                        })
                    {
                        continue;
                    }
                    record_mutation_operand(
                        &mut result,
                        attempted,
                        &format!("rm: cannot remove '{path}'"),
                    )?;
                }
            }
            Ok(result)
        }
        "cp" | "mv" => run_transfer(
            name,
            effects
                .transfer_plan
                .as_ref()
                .expect("transfer interpretation"),
            cwd,
            filesystem,
        ),
        "move" | "ren" | "rename" => {
            let plan = effects.mv_plan.as_ref().expect("mv interpretation");
            let Some((source, destination)) = &plan.paths else {
                // Embedded: `mv: expected source and destination` is a shell
                // result (status 1), not a Flint refusal.
                return Ok(output_with_stderr(
                    b"mv: expected source and destination\n".to_vec(),
                    1,
                    cwd,
                ));
            };
            let mutations = filesystem.rename(cwd, Path::new(source), Path::new(destination))?;
            let mut result = output(Vec::new(), 0, cwd);
            result.mutations = mutations;
            Ok(result)
        }
        // C56: `copy` executes cp's non-recursive path, but a missing source
        // is reported as CD's read-entry failure with the absolute path (f3).
        "copy" => {
            let plan = effects.cp_plan.as_ref().expect("copy interpretation");
            let Some((source, destination)) = &plan.paths else {
                // Embedded: `cp: expected source and destination` is a shell
                // result (status 1), not a Flint refusal.
                return Ok(output_with_stderr(
                    b"cp: expected source and destination\n".to_vec(),
                    1,
                    cwd,
                ));
            };
            if let Err(error) = filesystem.resolve_entry(
                cwd,
                Path::new(source),
                crate::filesystem::EffectKind::Read,
            ) {
                let target = crate::filesystem::absolute(cwd, Path::new(source));
                return Err(FlintError::new(
                    ErrorCode::ExecutionFailed,
                    format!(
                        "Flint could not open read entry {}: {}",
                        target.display(),
                        error.message
                    ),
                ));
            }
            let mutations =
                filesystem.copy(cwd, Path::new(source), Path::new(destination), false)?;
            let mut result = output(Vec::new(), 0, cwd);
            result.mutations = mutations;
            Ok(result)
        }
        // C56: `del`/`erase` remove through the filesystem layer with the
        // alias's own force/recursive flags; failures carry CD's io wording
        // ("Flint could not remove {path}: ...", d2/e2).
        "del" | "erase" => {
            let plan = effects.del_plan.as_ref().expect("del interpretation");
            let mut mutations = Vec::new();
            for path in &plan.paths {
                match filesystem.remove(cwd, Path::new(path), plan.recursive, plan.force) {
                    Ok(mutation) => mutations.push(mutation),
                    Err(error) => {
                        let target = crate::filesystem::absolute(cwd, Path::new(path));
                        let detail = if error.io_failure == Some(IoFailure::NotFound) {
                            "target does not exist".to_string()
                        } else {
                            error.message.clone()
                        };
                        return Err(FlintError::new(
                            ErrorCode::ExecutionFailed,
                            format!("Flint could not remove {}: {}", target.display(), detail),
                        ));
                    }
                }
            }
            let mut result = output(Vec::new(), 0, cwd);
            result.mutations = mutations;
            Ok(result)
        }
        "find" => {
            let validated = effects.find_plan.as_ref().expect("find interpretation");
            let (stdout, stderr) =
                crate::find::run_find_command(filesystem, cwd, validated, cancel_reason)?;
            let mut result = output(stdout, i32::from(!stderr.is_empty()), cwd);
            result.stderr = stderr;
            Ok(result)
        }
        "test" | "[" => {
            let plan = effects.test_plan.as_ref().expect("test interpretation");
            let success = match plan {
                TestPlan::File { operator, path } => {
                    match filesystem.metadata(cwd, Path::new(path)) {
                        Ok(metadata) => match operator.as_str() {
                            "-e" => true,
                            "-f" => metadata.is_file(),
                            "-d" => metadata.is_dir(),
                            "-s" => metadata.len() > 0,
                            _ => false,
                        },
                        Err(_) => false,
                    }
                }
                TestPlan::String {
                    left,
                    operator,
                    right,
                } => match operator.as_str() {
                    "=" | "==" => left == right,
                    "!=" => left != right,
                    _ => false,
                },
                TestPlan::Numeric {
                    left,
                    operator,
                    right,
                } => match operator.as_str() {
                    "-eq" => left == right,
                    "-ne" => left != right,
                    "-lt" => left < right,
                    "-le" => left <= right,
                    "-gt" => left > right,
                    "-ge" => left >= right,
                    _ => false,
                },
                // C30: no operand is false; one operand is a nonempty test.
                TestPlan::NoArgs => false,
                TestPlan::Single(value) => !value.is_empty(),
            };
            Ok(output(
                Vec::new(),
                i32::from(success == effects.test_negated),
                cwd,
            ))
        }
        // C30. Both are pure string operations over the operand as written --
        // no filesystem access, so nothing is declared or authorized. The
        // explicit Windows spellings use portable lexical parsing.
        "basename" => {
            let name = args.first().map(String::as_str).unwrap_or("");
            let base = lexical_basename(name).to_owned();
            let text = match args.get(1).map(String::as_str).filter(|s| !s.is_empty()) {
                None => base,
                Some(suffix) => base
                    .strip_suffix(suffix)
                    .filter(|stripped| !stripped.is_empty())
                    .unwrap_or(&base)
                    .to_string(),
            };
            Ok(output(format!("{text}\n").into_bytes(), 0, cwd))
        }
        "dirname" => dirname(args, cwd),
        "df" => {
            let mut human = false;
            let mut options = true;
            let mut operands = Vec::new();
            for arg in args {
                match arg.as_str() {
                    "--" if options => options = false,
                    "-h" | "--human-readable" if options => human = true,
                    "-k" if options => human = false,
                    option if options && option.starts_with('-') && option != "-" => {
                        return Err(text_coreutils::unsupported(format!("df option {option}")));
                    }
                    operand => operands.push(operand),
                }
            }
            if operands.is_empty() {
                operands.push(".");
            }
            let mut stdout = if human {
                String::from("Filesystem          Size       Used      Avail Use% Mounted on\n")
            } else {
                String::from("Filesystem     1K-blocks       Used  Available Use% Mounted on\n")
            };
            for operand in operands {
                let target = cwd.join(operand);
                let failure = || {
                    FlintError::new(
                        ErrorCode::ExecutionFailed,
                        format!("df: could not query disk space for {}", target.display()),
                    )
                };
                let resolved = filesystem
                    .resolve_existing(cwd, Path::new(operand), crate::filesystem::EffectKind::Read)
                    .map_err(|_| failure())?;
                if !filesystem.contains(&resolved) {
                    return Err(failure());
                }
                let (total, used, available) =
                    crate::process::disk_space_kib(&resolved).map_err(|_| failure())?;
                let percent = used.saturating_mul(100).checked_div(total).unwrap_or(0);
                let render = |kib: u64| {
                    if human {
                        human_size(kib.saturating_mul(1024))
                    } else {
                        kib.to_string()
                    }
                };
                stdout.push_str(&format!(
                    "{:<14} {:>9} {:>10} {:>10} {:>3}% {}\n",
                    "volume",
                    render(total),
                    render(used),
                    render(available),
                    percent,
                    target.display(),
                ));
            }
            Ok(output(stdout.into_bytes(), 0, cwd))
        }
        "realpath" => {
            // C45. Each operand canonicalizes to its absolute identity and
            // the verbatim prefix is stripped for display. No operand
            // completes silently with status 0 (the executed reference's
            // shape). A missing operand is the operational open failure.
            let mut stdout = Vec::new();
            for operand in args {
                let canonical = match filesystem.resolve_existing(
                    cwd,
                    Path::new(operand),
                    crate::filesystem::EffectKind::Read,
                ) {
                    Ok(canonical) => canonical,
                    // CD's open-failure form embeds the absolute path and
                    // the host's own wording (FLINT-CD-003); the io
                    // failure kind rides along.
                    Err(error) => {
                        let lexical = filesystem.lexical(cwd, Path::new(operand));
                        let mut refusal = text_coreutils::open_failure(&lexical, &error.message);
                        refusal.io_failure = error.io_failure;
                        return Err(refusal);
                    }
                };
                stdout.extend_from_slice(
                    format!(
                        "{}\n",
                        crate::process::host_execution_form(&canonical).display()
                    )
                    .as_bytes(),
                );
            }
            Ok(output(stdout, 0, cwd))
        }
        "readlink" => {
            // C45. No operand is a status-1 shell result with the reference
            // diagnostic. The -f form declares nothing in interpretation, so
            // its access refuses as an undeclared Read effect (the strict
            // declaration check — the workspace standing scope does not
            // apply to this builtin's own boundary). A regular file is
            // status 1 with no diagnostic; a link prints its target.
            let Some(first) = args.first() else {
                return Ok(output_with_stderr(
                    b"readlink: missing operand\n".to_vec(),
                    1,
                    cwd,
                ));
            };
            let (flag_form, target) = if first == "-f" {
                match args.get(1) {
                    Some(next) => (true, next.clone()),
                    None => {
                        return Ok(output_with_stderr(
                            b"readlink: missing operand\n".to_vec(),
                            1,
                            cwd,
                        ))
                    }
                }
            } else {
                (false, first.clone())
            };
            let lexical = filesystem.lexical(cwd, Path::new(&target));
            if flag_form {
                filesystem.ensure_declared(crate::filesystem::EffectKind::Read, &lexical)?;
                let canonical = filesystem.resolve_existing(
                    cwd,
                    Path::new(&target),
                    crate::filesystem::EffectKind::Read,
                )?;
                return Ok(output(
                    format!(
                        "{}\n",
                        crate::process::host_execution_form(&canonical).display()
                    )
                    .into_bytes(),
                    0,
                    cwd,
                ));
            }
            let metadata = filesystem.entry_metadata(cwd, Path::new(&target))?;
            if metadata.file_type().is_symlink() {
                let link = filesystem.read_link(cwd, Path::new(&target))?;
                Ok(output(format!("{}\n", link.display()).into_bytes(), 0, cwd))
            } else {
                Ok(output(Vec::new(), 1, cwd))
            }
        }
        "stat" => {
            if args.first().is_some_and(|arg| arg == "-c") {
                if let Some(format) = args.get(1) {
                    let lexical = filesystem.lexical(cwd, Path::new(format));
                    filesystem.ensure_declared(crate::filesystem::EffectKind::Read, &lexical)?;
                }
                return Err(unsupported_option("-c"));
            }
            if effects.reads.is_empty() {
                return Ok(output_with_stderr(
                    b"stat: missing operand\nTry 'stat --help' for more information.\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            let mut result = output(Vec::new(), 0, cwd);
            for operand in &effects.reads {
                match filesystem.metadata(cwd, Path::new(operand)) {
                    Ok(metadata) => result
                        .stdout
                        .extend_from_slice(render_stat(operand, &metadata).as_bytes()),
                    Err(error) => {
                        let failure = OperandFailure::from_metadata_error(error)?;
                        result.code = 1;
                        result.stderr.extend_from_slice(
                            format!("stat: cannot stat '{operand}': {}\n", failure.reason())
                                .as_bytes(),
                        );
                    }
                }
            }
            Ok(result)
        }
        "ps" => {
            if !args.is_empty() && args != ["--"] {
                return Err(text_coreutils::unsupported(
                    "ps options: Flint only lists its own registered children".into(),
                ));
            }
            let mut stdout = String::from("  PID ELAPSED CMD\n");
            for (pid, command, elapsed) in crate::process::registry::snapshot() {
                stdout.push_str(&format!("{:>5} {:>7} {}\n", pid, elapsed, command));
            }
            Ok(output(stdout.into_bytes(), 0, cwd))
        }
        "kill" => {
            // C46. kill is scoped to the processes Flint itself started: a
            // missing or non-numeric operand is a status-1 diagnostic, a pid
            // outside Flint's own registry is refused with the reference
            // wording and the foreign process is left untouched, and a
            // registered child is terminated (status 0).
            let Some(raw) = args.first() else {
                return Ok(output_with_stderr(
                    b"kill: missing pid operand\n".to_vec(),
                    1,
                    cwd,
                ));
            };
            let Ok(pid) = raw.parse::<u32>() else {
                return Ok(output_with_stderr(
                    format!("kill: invalid pid: {raw}\n").into_bytes(),
                    1,
                    cwd,
                ));
            };
            if crate::process::registry::terminate_registered(pid) {
                Ok(output(Vec::new(), 0, cwd))
            } else {
                Ok(output_with_stderr(
                    format!(
                        "kill: pid {pid} is not a running Flint child; kill is scoped to processes Flint started\n"
                    )
                    .into_bytes(),
                    1,
                    cwd,
                ))
            }
        }
        "sed" => {
            // C57. Missing program and -i-without-file are status-1 shell
            // results; a missing or unreadable operand is the status-2
            // "can't read" form; everything else runs the plan.
            let invocation = effects.sed_plan.as_ref().expect("sed interpretation");
            if !invocation.has_program {
                return Ok(output_with_stderr(
                    b"sed: missing expression\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            if invocation.plan.in_place && invocation.files.is_empty() {
                return Ok(output_with_stderr(
                    b"sed: -i requires a file operand\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            if invocation.plan.in_place {
                let mut mutations = Vec::new();
                let mut stderr = Vec::new();
                let mut code = 0;
                let mut stdin_used = false;
                for file in &invocation.files {
                    check_cancellation(cancel_reason)?;
                    let file_is_stdin = matches!(file.as_str(), "-" | "/dev/stdin");
                    let file_input = if file_is_stdin && std::mem::replace(&mut stdin_used, true) {
                        &[][..]
                    } else if file_is_stdin {
                        input
                    } else {
                        &[][..]
                    };
                    let input_bytes = match text_coreutils::read_input_interruptible(
                        filesystem,
                        cwd,
                        Some(file),
                        file_input,
                        cancel_reason,
                    )? {
                        Ok(bytes) => bytes,
                        Err(OperandFailure::IsDirectory) => {
                            code = code.max(4);
                            stderr.extend_from_slice(
                                format!("sed: couldn't edit {file}: not a regular file\n")
                                    .as_bytes(),
                            );
                            break;
                        }
                        Err(failure) => {
                            let (action, status) = if matches!(
                                failure,
                                OperandFailure::Missing
                                    | OperandFailure::NotADirectory
                                    | OperandFailure::PermissionDenied
                            ) {
                                ("can't read", 2)
                            } else {
                                ("read error on", 4)
                            };
                            code = code.max(status);
                            stderr.extend_from_slice(
                                format!("sed: {action} {file}: {}\n", failure.reason()).as_bytes(),
                            );
                            continue;
                        }
                    };
                    let result = sed_awk::run_sed(&invocation.plan, &input_bytes, cancel_reason)?;
                    if !invocation.plan.backup_suffix.is_empty() {
                        let backup = format!("{file}{}", invocation.plan.backup_suffix);
                        match filesystem.write(cwd, Path::new(&backup), &input_bytes, false) {
                            Ok(path) => mutations.push(path),
                            Err(mut error) => {
                                error.partial_mutations.extend(mutations);
                                return Err(error);
                            }
                        }
                    }
                    match filesystem.write(cwd, Path::new(file), &result, false) {
                        Ok(path) => mutations.push(path),
                        Err(mut error) => {
                            error.partial_mutations.extend(mutations);
                            return Err(error);
                        }
                    }
                }
                let mut completed = output(Vec::new(), code, cwd);
                completed.stderr = stderr;
                completed.mutations = mutations;
                Ok(completed)
            } else {
                let files: Vec<Option<&str>> = if invocation.files.is_empty() {
                    vec![None]
                } else {
                    invocation
                        .files
                        .iter()
                        .map(|file| Some(file.as_str()))
                        .collect()
                };
                let mut streams = Vec::new();
                let mut stderr = Vec::new();
                let mut code = 0;
                let mut stdin_used = false;
                for file in files {
                    check_cancellation(cancel_reason)?;
                    let file_is_stdin = file.is_none_or(|file| matches!(file, "-" | "/dev/stdin"));
                    let file_input = if file_is_stdin && std::mem::replace(&mut stdin_used, true) {
                        &[][..]
                    } else if file_is_stdin {
                        input
                    } else {
                        &[][..]
                    };
                    let bytes = match text_coreutils::read_input_interruptible(
                        filesystem,
                        cwd,
                        file,
                        file_input,
                        cancel_reason,
                    )? {
                        Ok(bytes) => bytes,
                        Err(failure) => {
                            let name = file.unwrap_or("-");
                            let (action, status) = if matches!(
                                failure,
                                OperandFailure::Missing
                                    | OperandFailure::NotADirectory
                                    | OperandFailure::PermissionDenied
                            ) {
                                ("can't read", 2)
                            } else {
                                ("read error on", 4)
                            };
                            code = code.max(status);
                            stderr.extend_from_slice(
                                format!("sed: {action} {name}: {}\n", failure.reason()).as_bytes(),
                            );
                            if status == 4 {
                                break;
                            }
                            continue;
                        }
                    };
                    streams.push(bytes);
                }
                let stream_refs: Vec<&[u8]> = streams.iter().map(Vec::as_slice).collect();
                let result = sed_awk::run_sed_files(&invocation.plan, &stream_refs, cancel_reason)?;
                let mut completed = output(result, code, cwd);
                completed.stderr = stderr;
                Ok(completed)
            }
        }
        "awk" => {
            // C58. A missing program is a status-1 shell result; a missing
            // or non-regular operand is the status-2 fatal form (the
            // executed directory row uses the same wording); FILENAME is the
            // operand as written, or `-` for stdin.
            let invocation = effects.awk_plan.as_ref().expect("awk interpretation");
            if !invocation.has_program {
                return Ok(output_with_stderr(
                    b"awk: missing program\n".to_vec(),
                    1,
                    cwd,
                ));
            }
            let files: Vec<Option<&str>> = if !invocation.reads_input() {
                Vec::new()
            } else if invocation.files.is_empty() {
                vec![None]
            } else {
                invocation
                    .files
                    .iter()
                    .map(|file| Some(file.as_str()))
                    .collect()
            };
            let mut inputs = Vec::new();
            let mut stderr = Vec::new();
            let mut code = 0;
            let mut fatal_open = false;
            let mut stdin_used = false;
            for file in files {
                check_cancellation(cancel_reason)?;
                let file_is_stdin = file.is_none_or(|file| matches!(file, "-" | "/dev/stdin"));
                let file_input = if file_is_stdin && std::mem::replace(&mut stdin_used, true) {
                    &[][..]
                } else if file_is_stdin {
                    input
                } else {
                    &[][..]
                };
                let bytes = match text_coreutils::read_input_interruptible(
                    filesystem,
                    cwd,
                    file,
                    file_input,
                    cancel_reason,
                )? {
                    Ok(bytes) => bytes,
                    Err(OperandFailure::IsDirectory) => {
                        if let Some(file) = file {
                            stderr.extend_from_slice(
                                format!("awk: warning: command line argument `{file}' is a directory: skipped\n").as_bytes(),
                            );
                            inputs.push((file.to_string(), String::new()));
                            continue;
                        }
                        unreachable!("stdin is always readable");
                    }
                    Err(failure) => {
                        let file = file.unwrap_or("-");
                        code = 2;
                        fatal_open = true;
                        stderr.extend_from_slice(
                            format!(
                                "awk: fatal: cannot open file `{file}' for reading: {}\n",
                                failure.reason()
                            )
                            .as_bytes(),
                        );
                        break;
                    }
                };
                let filename = file.unwrap_or("-").to_string();
                inputs.push((filename, String::from_utf8_lossy(&bytes).into_owned()));
            }
            let result = sed_awk::run_awk(
                &invocation.rules,
                &inputs,
                invocation.separator,
                cancel_reason,
                !fatal_open,
            )?;
            let mut completed = output(result.into_bytes(), code, cwd);
            completed.stderr = stderr;
            Ok(completed)
        }
        "which" | "type" => Ok(lookup_command(name, args, cwd, |_| None)),
        "sleep" => run_sleep_interruptible(args, None, cwd, cancel_reason),
        "date" => {
            let plan = effects.date_plan.as_ref().expect("date interpretation");
            let now = std::time::SystemTime::now();
            let text = match &plan.format {
                Some(format) => render_strftime(now, format, "date", plan.utc)?,
                None if plan.utc => render_strftime(now, "%a %b %e %H:%M:%S UTC %Y", "date", true)?,
                None => render_strftime(now, "%a %b %e %H:%M:%S %:z %Y", "date", false)?,
            };
            Ok(output(format!("{text}\n").into_bytes(), 0, cwd))
        }
        "seq" => {
            let plan = effects.seq_plan.as_ref().expect("seq interpretation");
            if let Some(message) = &plan.shell_refusal {
                let mut result = output(Vec::new(), 1, cwd);
                result.stderr = message.clone().into_bytes();
                return Ok(result);
            }
            let (start, step, end) = parse_seq_operands(&plan.operands)?;
            let decimals = plan
                .operands
                .iter()
                .map(|operand| decimals_in(operand))
                .max()
                .unwrap_or(0);
            let count: i64 = if step > 0.0 {
                if end < start {
                    0
                } else {
                    ((end - start) / step).floor() as i64 + 1
                }
            } else if step < 0.0 {
                if end > start {
                    0
                } else {
                    ((start - end) / (-step)).floor() as i64 + 1
                }
            } else {
                // A zero increment is a shell result, not an error envelope:
                // status 1 plus the observed stderr line.
                let mut result = output(Vec::new(), 1, cwd);
                result.stderr = b"seq: increment must not be zero\n".to_vec();
                return Ok(result);
            };
            if count > 1_000_000 {
                return Err(FlintError::new(
                    ErrorCode::ExecutionFailed,
                    "seq output exceeds the 1,000,000-line builtin cap",
                ));
            }
            let mut out = String::new();
            for index in 0..count {
                check_cancellation(cancel_reason)?;
                let value = start + (index as f64) * step;
                out.push_str(&format_seq_value(value, decimals));
                out.push('\n');
            }
            Ok(output(out.into_bytes(), 0, cwd))
        }
        // `env` prints and dispatches through the runtime (it needs the
        // shell's environment and the capability path for children); `timeout`
        // dispatches its child under a deadline the runtime owns.
        "env" | "timeout" => Err(FlintError::new(
            ErrorCode::UnsupportedConstruct,
            format!("{name} requires runtime dispatch through FlintRuntime::execute"),
        )
        .construct(name)),
        "xargs" => {
            let plan = plan_xargs(args, input)?;
            let mut combined = output(Vec::new(), 0, cwd);
            let mut any_child_failed = false;
            for invocation in plan.invocations {
                let effects = interpret_builtin_effects(&plan.command, &invocation)?;
                let result = run_builtin_with_output_budget(
                    &plan.command,
                    &invocation,
                    &[],
                    cwd,
                    filesystem,
                    &effects,
                    cancel_reason,
                    output_budget.saturating_sub(combined.output_bytes()),
                )?;
                combined.stdout.extend(result.stdout);
                combined.stderr.extend(result.stderr);
                combined.mutations.extend(result.mutations);
                // Keep dispatching after a failing child, then report the one
                // aggregate status the reference uses.
                any_child_failed |= result.code != 0;
            }
            if let Some(error) = &plan.parse_error {
                combined.stderr.extend_from_slice(error.as_bytes());
                combined.code = 1;
            } else {
                combined.code = if any_child_failed {
                    XARGS_CHILD_FAILURE_STATUS
                } else {
                    0
                };
            }
            Ok(combined)
        }
        // ponytail: xargs network children need C32's governed async dispatch;
        // refuse until they can share the parent authority, budget, and evidence.
        "fetch" | "curl" | "wget" => Err(FlintError::new(
            ErrorCode::UnsupportedConstruct,
            format!("{name} inside xargs requires governed fetch dispatch"),
        )
        .construct("xargs_fetch")),
        "tar" | "zip" | "unzip" => Err(FlintError::new(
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

pub(crate) fn lookup_command(
    command: &str,
    args: &[String],
    cwd: &Path,
    approved: impl Fn(&str) -> Option<PathBuf>,
) -> BuiltinOutput {
    let mut options = true;
    let mut all = false;
    let mut operands = Vec::new();
    for arg in args {
        if options && arg == "--" {
            options = false;
        } else if options && (arg == "-a" || (command == "which" && arg == "--all")) {
            all = true;
        } else if options && arg.starts_with('-') && arg != "-" {
            return output_with_stderr(
                format!("{command}: unsupported option: {arg}\n").into_bytes(),
                2,
                cwd,
            );
        } else {
            operands.push(arg);
            if command == "type" {
                options = false;
            }
        }
    }

    let mut result = output(Vec::new(), 0, cwd);
    if command == "which" && operands.is_empty() {
        result.code = 1;
    }
    for name in operands {
        let canonical = name.to_ascii_lowercase();
        let builtin = FOUNDATION_BUILTINS.contains(&canonical.as_str());
        if command == "which" {
            if let Some(path) = approved(&canonical) {
                result
                    .stdout
                    .extend_from_slice(format!("{}\n", path.display()).as_bytes());
            } else if builtin {
                result.stderr.extend_from_slice(
                    format!("which: {name} is a Flint builtin, not a file\n").as_bytes(),
                );
            } else {
                result.code = (result.code + 1).min(255);
                result.stderr.extend_from_slice(
                    format!("which: {name}: not found in Flint manifest\n").as_bytes(),
                );
            }
        } else {
            if builtin {
                result
                    .stdout
                    .extend_from_slice(format!("{name} is a Flint builtin\n").as_bytes());
            }
            if !builtin || all {
                if let Some(path) = approved(&canonical) {
                    result
                        .stdout
                        .extend_from_slice(format!("{name} is {}\n", path.display()).as_bytes());
                } else if !builtin {
                    result.code = 1;
                    result
                        .stdout
                        .extend_from_slice(format!("{name}: not found\n").as_bytes());
                }
            }
        }
    }
    result
}

pub(crate) fn duration_seconds(raw: &str) -> Option<f64> {
    let (number, scale) = match raw.as_bytes().last() {
        Some(b's') => (&raw[..raw.len() - 1], 1.0),
        Some(b'm') => (&raw[..raw.len() - 1], 60.0),
        Some(b'h') => (&raw[..raw.len() - 1], 3_600.0),
        Some(b'd') => (&raw[..raw.len() - 1], 86_400.0),
        _ => (raw, 1.0),
    };
    let seconds = number.parse::<f64>().ok()? * scale;
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
}

pub(crate) fn run_sleep_interruptible(
    args: &[String],
    deadline: Option<std::time::Instant>,
    cwd: &Path,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
) -> Result<BuiltinOutput, FlintError> {
    run_sleep_with_clock(
        args,
        deadline,
        cwd,
        cancel_reason,
        std::time::Instant::now,
        std::thread::sleep,
    )
}

fn run_sleep_with_clock(
    args: &[String],
    deadline: Option<std::time::Instant>,
    cwd: &Path,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
    now: impl Fn() -> std::time::Instant,
    sleep: impl Fn(std::time::Duration),
) -> Result<BuiltinOutput, FlintError> {
    use std::time::Duration;
    const USAGE: &str = "Try 'sleep --help' for more information.\n";
    const LIMIT: Duration = Duration::from_secs(300);

    if args.is_empty() {
        return Ok(output_with_stderr(
            format!("sleep: missing operand\n{USAGE}").into_bytes(),
            1,
            cwd,
        ));
    }
    let mut seconds = 0.0;
    for raw in args {
        if raw.starts_with('-') {
            let option = raw.chars().nth(1).unwrap_or('-');
            return Ok(output_with_stderr(
                format!("sleep: unknown option -- {option}\n{USAGE}").into_bytes(),
                1,
                cwd,
            ));
        }
        let Some(value) = duration_seconds(raw) else {
            return Ok(output_with_stderr(
                format!("sleep: invalid time interval '{raw}'\n{USAGE}").into_bytes(),
                1,
                cwd,
            ));
        };
        seconds += value;
    }
    let start = now();
    let requested = if seconds > LIMIT.as_secs_f64() {
        if !deadline.is_some_and(|deadline| deadline.saturating_duration_since(start) <= LIMIT) {
            return Ok(output_with_stderr(
                b"sleep: requested duration exceeds Flint's 300-second maximum\n".to_vec(),
                1,
                cwd,
            ));
        }
        LIMIT
    } else {
        Duration::from_secs_f64(seconds)
    };
    loop {
        let current = now();
        let remaining_budget = deadline.map(|deadline| deadline.saturating_duration_since(current));
        if remaining_budget == Some(Duration::ZERO) {
            return Ok(output(Vec::new(), 124, cwd));
        }
        let remaining = requested.saturating_sub(current.duration_since(start));
        if remaining.is_zero() {
            return Ok(output(Vec::new(), 0, cwd));
        }
        check_cancellation(cancel_reason)?;
        let slice = remaining.min(Duration::from_millis(25));
        sleep(slice.min(remaining_budget.unwrap_or(slice)));
    }
}

/// C30. `exit [N]`: the observed reference contract, parsed here and applied
/// by the runtime dispatcher (which owns the script loop that termination
/// stops). Bare `exit` ends the script with status 0; more than one operand
/// reports `too many arguments` and does NOT exit; an unparseable operand
/// still exits, with status 2 and the numeric-argument diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ExitPlan {
    Bare,
    TooMany,
    Status(i64),
    Malformed(String),
}

pub(crate) fn plan_exit(args: &[String]) -> ExitPlan {
    let Some(raw) = args.first() else {
        return ExitPlan::Bare;
    };
    if args.len() > 1 {
        return ExitPlan::TooMany;
    }
    match raw.parse::<i64>() {
        Ok(code) => ExitPlan::Status(code),
        Err(_) => ExitPlan::Malformed(raw.clone()),
    }
}

/// One piece of a strftime-style format: either a chrono specifier (already
/// validated against the supported set) or the nanoseconds field, which has
/// no chrono specifier and is rendered directly.
enum StrftimePiece {
    Chrono(String),
    Nanos,
}

/// Translate a user `+FORMAT` into renderable pieces, refusing any specifier
/// outside the supported set with the tool's observed refusal shape
/// (`date does not support %Q`). The set covers everything the executed
/// reference matrices use plus the pieces the default formats need.
fn translate_strftime(format: &str, tool: &str) -> Result<Vec<StrftimePiece>, FlintError> {
    let mut pieces = Vec::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            pieces.push(StrftimePiece::Chrono(c.to_string()));
            continue;
        }
        let spec = chars.next().unwrap_or('%');
        match spec {
            'Y' | 'y' | 'm' | 'd' | 'e' | 'H' | 'M' | 'S' | 's' | 'j' | 'a' | 'A' | 'b' | 'B'
            | 'T' | 'D' | 'F' | 'R' | 'z' | 'Z' | 'u' => {
                pieces.push(StrftimePiece::Chrono(format!("%{spec}")));
            }
            ':' => match chars.next() {
                Some('z') => pieces.push(StrftimePiece::Chrono("%:z".into())),
                _ => {
                    return Err(FlintError::new(
                        ErrorCode::UnsupportedConstruct,
                        format!("{tool} does not support %:"),
                    ));
                }
            },
            '.' => {
                let mut digits = String::new();
                while let Some(d) = chars.peek() {
                    if d.is_ascii_digit() {
                        digits.push(*d);
                        chars.next();
                    } else {
                        break;
                    }
                }
                match chars.next() {
                    Some('f') => pieces.push(StrftimePiece::Chrono(format!("%.{digits}f"))),
                    _ => {
                        return Err(FlintError::new(
                            ErrorCode::UnsupportedConstruct,
                            format!("{tool} does not support %."),
                        ));
                    }
                }
            }
            'N' => pieces.push(StrftimePiece::Nanos),
            '%' => pieces.push(StrftimePiece::Chrono("%%".into())),
            other => {
                return Err(FlintError::new(
                    ErrorCode::UnsupportedConstruct,
                    format!("{tool} does not support %{other}"),
                ));
            }
        }
    }
    Ok(pieces)
}

/// Render `format` against `time`, in UTC when `utc` else the shell's local
/// zone. Used by `date` and by `ls --time-style=+FORMAT`.
pub(crate) fn render_strftime(
    time: std::time::SystemTime,
    format: &str,
    tool: &str,
    utc: bool,
) -> Result<String, FlintError> {
    let pieces = translate_strftime(format, tool)?;
    let dt: chrono::DateTime<chrono::FixedOffset> = if utc {
        chrono::DateTime::<chrono::Utc>::from(time).fixed_offset()
    } else {
        chrono::DateTime::<chrono::Local>::from(time).fixed_offset()
    };
    let mut out = String::new();
    for piece in pieces {
        match piece {
            StrftimePiece::Chrono(spec) => out.push_str(&dt.format(&spec).to_string()),
            StrftimePiece::Nanos => out.push_str(&format!("{:09}", dt.timestamp_subsec_nanos())),
        }
    }
    Ok(out)
}

/// Parse `seq`'s 1-3 operands into (start, step, end). An unparseable operand
/// refuses as `ExecutionFailed` with the observed message.
fn parse_seq_operands(operands: &[String]) -> Result<(f64, f64, f64), FlintError> {
    let numbers: Vec<f64> = operands
        .iter()
        .map(|operand| {
            operand.parse::<f64>().map_err(|_| {
                FlintError::new(ErrorCode::ExecutionFailed, "seq: invalid numeric operand")
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(match numbers.len() {
        1 => (1.0, 1.0, numbers[0]),
        2 => (numbers[0], 1.0, numbers[1]),
        _ => (numbers[0], numbers[1], numbers[2]),
    })
}

/// Decimal places after the '.' in an operand as written; drives `seq`'s
/// output precision so `seq 0 0.5 1` renders `0`, `0.5`, `1`.
fn decimals_in(text: &str) -> usize {
    match text.split_once('.') {
        Some((_, fraction)) => fraction.len(),
        None => 0,
    }
}

/// Render one `seq` value with the operands' precision, then trim trailing
/// zeros and a trailing dot so integral values print as integers.
fn format_seq_value(value: f64, decimals: usize) -> String {
    let text = format!("{:.*}", decimals, value);
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LsOptions {
    all: bool,
    almost_all: bool,
    directory: bool,
    recursive: bool,
    size_sort: bool,
    human: bool,
    ignore: Vec<String>,
    /// C38: `-l`/`--long` long-format rows.
    long: bool,
    /// C38: `-t` newest-first ordering.
    time_sort: bool,
    /// C38: `--time-style=full-iso` or `+FORMAT`; `locale` is refused at
    /// parse with the observed supported-list message.
    time_style: Option<LsTimeStyle>,
}

/// The `--time-style` renderings ls supports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LsTimeStyle {
    FullIso,
    LongIso,
    Format(String),
}

fn parse_ls_args(args: &[String]) -> Result<(LsOptions, Vec<String>), FlintError> {
    let mut options = LsOptions::default();
    let mut paths = Vec::new();
    let mut options_enabled = true;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if options_enabled && arg == "--" {
            options_enabled = false;
            continue;
        }
        if options_enabled && arg == "--time-style=locale" {
            return Err(FlintError::new(
                ErrorCode::UnsupportedConstruct,
                "Flint does not support ls --time-style=locale; supported: full-iso, long-iso or +FORMAT; rewrite using the supported batch-shell subset",
            ));
        }
        if options_enabled && arg.starts_with("--time-style=") {
            let value = arg["--time-style=".len()..].to_string();
            options.time_style = Some(if value == "full-iso" {
                LsTimeStyle::FullIso
            } else if value == "long-iso" {
                LsTimeStyle::LongIso
            } else if let Some(spec) = value.strip_prefix('+') {
                // Validate the strftime set now so an unknown specifier
                // refuses at parse, exactly as the date refusal does.
                translate_strftime(spec, "ls")?;
                LsTimeStyle::Format(spec.to_string())
            } else {
                return Err(FlintError::new(
                    ErrorCode::UnsupportedConstruct,
                    format!(
                        "Flint does not support ls --time-style={value}; supported: full-iso, long-iso or +FORMAT; rewrite using the supported batch-shell subset"
                    ),
                ));
            });
            continue;
        }
        if options_enabled && matches!(arg.as_str(), "--ignore" | "-I") {
            options.ignore.push(
                args.next()
                    .ok_or_else(|| {
                        FlintError::new(
                            ErrorCode::UnsupportedConstruct,
                            "ls: missing ignore pattern",
                        )
                    })?
                    .clone(),
            );
            continue;
        }
        if options_enabled {
            if let Some(pattern) = arg.strip_prefix("--ignore=") {
                options.ignore.push(pattern.into());
                continue;
            }
            let short = match arg.as_str() {
                "--all" => Some("a"),
                "--almost-all" => Some("A"),
                "--directory" => Some("d"),
                "--long" => Some("l"),
                "--recursive" => Some("R"),
                "--human-readable" => Some("h"),
                s if s.starts_with('-') && s != "-" => Some(&s[1..]),
                _ => None,
            };
            if let Some(flags) = short {
                for (offset, flag) in flags.char_indices() {
                    match flag {
                        'a' => { options.all=true; options.almost_all=false; }
                        'A' => { options.almost_all=true; options.all=false; }
                        'd' => options.directory=true, 'l' => options.long=true, '1' => {},
                        't' => { options.time_sort=true; options.size_sort=false; }
                        'S' => { options.size_sort=true; options.time_sort=false; }
                        'h' => options.human=true, 'R' => options.recursive=true,
                        'I' => {
                            let rest = &flags[offset+1..];
                            let pat = if rest.is_empty() { args.next().map(String::as_str).ok_or_else(|| FlintError::new(ErrorCode::UnsupportedConstruct, "ls: missing ignore pattern"))? } else { rest };
                            options.ignore.push(pat.to_owned()); break;
                        }
                        _ => return Err(FlintError::new(ErrorCode::UnsupportedConstruct, format!("Flint does not support ls flag {arg}; rewrite using the supported batch-shell subset"))),
                    }
                }
                continue;
            }
        }
        paths.push(arg.clone());
    }
    Ok((options, paths))
}

fn ls_ignored(pattern: &str, name: &str) -> Result<bool, FlintError> {
    if name.starts_with('.') && !pattern.starts_with('.') && !pattern.starts_with("\\.") {
        return Ok(false);
    }
    let mut text = String::new();
    let mut mask = Vec::new();
    let mut it = pattern.chars();
    while let Some(ch) = it.next() {
        if ch == '\\' {
            let Some(ch) = it.next() else {
                return Ok(false);
            };
            text.push(ch);
            mask.push(false);
        } else {
            text.push(ch);
            mask.push(true);
        }
    }
    flint_core::pattern::try_matches(&text, &mask, name)
}

fn ls_ignored_by_any(patterns: &[String], name: &str) -> Result<bool, FlintError> {
    for p in patterns {
        if ls_ignored(p, name)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn run_ls(
    options: &LsOptions,
    interpreted_targets: &[String],
    cwd: &Path,
    filesystem: &FileSystem,
    cancel_reason: Option<&std::sync::atomic::AtomicU8>,
    mut policy: Option<&mut dyn FnMut(&Path) -> Result<(), FlintError>>,
    limit: u64,
    deadline: Option<std::time::Instant>,
) -> Result<BuiltinOutput, FlintError> {
    if options.recursive && !options.directory && policy.is_none() {
        return Err(FlintError::new(
            ErrorCode::PolicyDenied,
            "recursive ls requires descendant authorization",
        ));
    }
    let checkpoint = || {
        check_cancellation(cancel_reason)?;
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            return Err(FlintError::new(
                ErrorCode::TimedOut,
                "ls command deadline reached",
            ));
        }
        Ok(())
    };
    let targets = interpreted_targets;

    let mut files: Vec<(String, Option<std::fs::Metadata>, PathBuf)> = Vec::new();
    let mut directories = Vec::new();
    let mut stderr = Vec::new();
    for target in targets {
        checkpoint()?;
        let meta = if options.recursive {
            filesystem.entry_metadata(cwd, Path::new(&target))
        } else {
            filesystem.metadata(cwd, Path::new(&target))
        };
        match meta {
            Ok(metadata)
                if metadata.is_dir()
                    && !options.directory
                    && (!options.recursive || !crate::filesystem::is_reparse_point(&metadata)) =>
            {
                directories.push((target.clone(), Some(metadata), PathBuf::from(target)));
            }
            Ok(metadata) => files.push((target.clone(), Some(metadata), PathBuf::from(target))),
            Err(error) => {
                let failure = OperandFailure::from_metadata_error(error)?;
                stderr.push(format!(
                    "ls: cannot access '{target}': {}",
                    failure.reason()
                ));
            }
        }
    }

    // `-t` orders newest-first; the name breaks ties. Byte-order sort is the
    // default everywhere else (the observed Alpha/Beta/delta/gamma order).
    let order_entries = |entries: &mut Vec<(String, Option<std::fs::Metadata>, PathBuf)>| {
        if options.size_sort {
            let size = |m: &Option<std::fs::Metadata>| {
                m.as_ref().map(|v| if v.is_dir() { 0 } else { v.len() })
            };
            entries
                .sort_by(|(a, am, _), (b, bm, _)| size(bm).cmp(&size(am)).then_with(|| a.cmp(b)));
        } else if options.time_sort {
            entries.sort_by(|(a, a_meta, _), (b, b_meta, _)| {
                let a_time = a_meta.as_ref().and_then(|m| m.modified().ok());
                let b_time = b_meta.as_ref().and_then(|m| m.modified().ok());
                b_time.cmp(&a_time).then_with(|| a.cmp(b))
            });
        } else {
            entries.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));
        }
    };
    order_entries(&mut files);
    order_entries(&mut directories);
    let labelled = options.recursive || usize::from(!files.is_empty()) + directories.len() > 1;
    let mut sections = 0usize;
    let mut out = String::new();
    let mut append = |s: &str| -> Result<(), FlintError> {
        checkpoint()?;
        if (out.len() as u64).saturating_add(s.len() as u64) > limit {
            return Err(FlintError::new(
                ErrorCode::OutputLimitExceeded,
                "combined output limit exceeded",
            ));
        }
        out.push_str(s);
        Ok(())
    };
    for (name, meta, _) in files {
        append(&render_ls_entry(&name, meta.as_ref(), options)?)?;
        append("\n")?;
        sections = 1;
    }
    directories.reverse();
    while let Some((display, dir_meta, raw_dir)) = directories.pop() {
        checkpoint()?;
        let dir = raw_dir.as_path();
        let mut entries = Vec::new();
        for child in filesystem.read_dir_with_check(cwd, dir, &checkpoint)? {
            let Some(name) = child.file_name().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            if name.starts_with('.') && !(options.all || options.almost_all) {
                continue;
            }
            if ls_ignored_by_any(&options.ignore, &name)? {
                continue;
            }
            checkpoint()?;
            let meta =
                if options.recursive || options.long || options.time_sort || options.size_sort {
                    if let Some(policy) = policy.as_deref_mut() {
                        policy(&child)?;
                        checkpoint()?;
                    }
                    Some(filesystem.entry_metadata(cwd, &child)?)
                } else {
                    None
                };
            entries.push((name, meta, child));
        }
        if options.all {
            for name in [".", ".."] {
                if ls_ignored_by_any(&options.ignore, name)? {
                    continue;
                }
                let meta = if name == "." {
                    dir_meta.clone()
                } else if options.long || options.size_sort || options.time_sort {
                    let parent = filesystem.lexical(cwd, &dir.join(".."));
                    if parent.starts_with(filesystem.root()) {
                        if let Some(policy) = policy.as_deref_mut() {
                            policy(&parent)?;
                            checkpoint()?;
                        }
                        Some(filesystem.entry_metadata(cwd, &parent)?)
                    } else {
                        None
                    }
                } else {
                    None
                };
                entries.push((name.into(), meta, dir.join(name)));
            }
        }
        order_entries(&mut entries);
        if sections > 0 {
            append("\n")?;
        }
        if labelled {
            append(&display)?;
            append(":\n")?;
        }
        sections += 1;
        for (name, meta, _) in &entries {
            append(&render_ls_entry(name, meta.as_ref(), options)?)?;
            append("\n")?;
        }
        if options.recursive {
            for (name, meta, child) in entries.into_iter().rev() {
                if name != "."
                    && name != ".."
                    && meta
                        .as_ref()
                        .is_some_and(|m| m.is_dir() && !crate::filesystem::is_reparse_point(m))
                {
                    let sep = if display.ends_with(['/', '\\']) {
                        ""
                    } else {
                        "/"
                    };
                    directories.push((format!("{display}{sep}{name}"), meta, child));
                }
            }
        }
    }
    let status = if stderr.is_empty() { 0 } else { 2 };
    let mut result = output(out.into_bytes(), status, cwd);
    if !stderr.is_empty() {
        result.stderr = format!("{}\n", stderr.join("\n")).into_bytes();
    }
    Ok(result)
}

/// One ls entry: a plain name, or a `-l` row in the observed reference shape
/// `{mode} ? ? ? {size} {date} {name}`. Directories report size 0; the
/// executable bit comes from a case-insensitive Windows-executable extension
/// (the observed `tool.CMD` row).
fn render_ls_entry(
    name: &str,
    metadata: Option<&std::fs::Metadata>,
    options: &LsOptions,
) -> Result<String, FlintError> {
    let Some(metadata) = metadata else {
        return Ok(if options.long {
            format!("?????????? ? ? ? ? ? {name}")
        } else {
            name.to_string()
        });
    };
    if !options.long {
        return Ok(name.to_string());
    }
    let is_dir = metadata.is_dir();
    let executable = !is_dir && executable_by_extension(name);
    let type_char = if crate::filesystem::is_reparse_point(metadata) {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    };
    let write = if metadata.permissions().readonly() {
        '-'
    } else {
        'w'
    };
    let execute = if is_dir || executable { 'x' } else { '-' };
    let size = ls_size(if is_dir { 0 } else { metadata.len() }, options.human);
    let modified = metadata
        .modified()
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let rendered = match &options.time_style {
        None => {
            const HALF_YEAR_SECONDS: u64 = 15_778_476;
            let recent = std::time::SystemTime::now()
                .duration_since(modified)
                .is_ok_and(|age| age.as_secs() < HALF_YEAR_SECONDS);
            let format = if recent { "%b %e %H:%M" } else { "%b %e  %Y" };
            render_strftime(modified, format, "ls", false)?
        }
        Some(LsTimeStyle::LongIso) => render_strftime(modified, "%Y-%m-%d %H:%M", "ls", false)?,
        Some(LsTimeStyle::FullIso) => {
            render_strftime(modified, "%Y-%m-%d %H:%M:%S%.9f %z", "ls", false)?
        }
        Some(LsTimeStyle::Format(spec)) => render_strftime(modified, spec, "ls", false)?,
    };
    Ok(format!(
        "{type_char}r{write}{execute}?????? ? ? ? {size} {rendered} {name}"
    ))
}

/// GNU-style binary display units: round upwards, keep a tenth below ten,
/// and promote to the next unit rather than printing 1024K.
fn ls_size(bytes: u64, human: bool) -> String {
    if !human || bytes < 1024 {
        return bytes.to_string();
    }
    let mut unit = 1024u128;
    for suffix in ["K", "M", "G", "T", "P", "E"] {
        let b = u128::from(bytes);
        let tenths = (10 * b).div_ceil(unit);
        if tenths < 100 {
            return format!("{}.{}{suffix}", tenths / 10, tenths % 10);
        }
        let whole = b.div_ceil(unit);
        if whole < 1024 {
            return format!("{whole}{suffix}");
        }
        unit *= 1024;
    }
    unreachable!("all u64 sizes fit in EiB")
}

/// Windows executable extensions, matched case-insensitively: the observed
/// `tool.CMD` row renders `-rwx` while `.txt` and `.bin` stay `-rw-`.
fn executable_by_extension(name: &str) -> bool {
    matches!(
        Path::new(name)
            .extension()
            .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
            .as_deref(),
        Some("cmd" | "bat" | "exe" | "com")
    )
}

#[cfg(test)]
mod tests {
    use super::{
        interpret_builtin_effects, run_builtin, run_builtin_with_effects, DuEntrySnapshot,
        DuTargetSnapshot, DuTraversalSnapshot, ErrorCode,
    };
    use crate::filesystem::FileSystem;

    #[test]
    fn ls_ignore_pattern_errors_never_admit_an_entry() {
        let error = super::ls_ignored_by_any(&["?".repeat(135_000)], &"x".repeat(255)).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidExpansion);
    }

    #[test]
    fn p205_printf_xargs_low_level_shares_output_budget() {
        let workspace = tempfile::tempdir().unwrap();
        let cwd = workspace.path();
        let fs = FileSystem::new(cwd).unwrap();
        let argv = ["-n", "1", "printf", "%8s"].map(String::from);
        let effects = interpret_builtin_effects("xargs", &argv).unwrap();
        let run = |limit| {
            super::run_builtin_with_output_budget(
                "xargs", &argv, b"a b c d", cwd, &fs, &effects, None, limit,
            )
        };
        assert_eq!(run(31).unwrap_err().code, ErrorCode::OutputLimitExceeded);
        let result = run(32).unwrap();
        assert_eq!(result.output_bytes(), 32);
        assert_eq!(result.stdout, b"       a       b       c       d");
    }

    #[test]
    fn sleep_clamp_and_deadline_use_controllable_time() {
        use std::cell::Cell;
        use std::path::Path;
        use std::time::{Duration, Instant};

        let cases = [
            ("-5", None, 1, Duration::ZERO),
            ("0.05s", None, 0, Duration::from_millis(50)),
            ("299", None, 0, Duration::from_secs(299)),
            ("300", None, 0, Duration::from_secs(300)),
            ("3600", None, 1, Duration::ZERO),
            ("3600", Some(1), 124, Duration::from_secs(1)),
            ("5", Some(5), 124, Duration::from_secs(5)),
        ];
        for (raw, deadline_secs, expected_code, expected_elapsed) in cases {
            let start = Instant::now();
            let clock = Cell::new(start);
            let deadline = deadline_secs.map(|seconds| start + Duration::from_secs(seconds));
            let result = super::run_sleep_with_clock(
                &[raw.into()],
                deadline,
                Path::new("."),
                None,
                || clock.get(),
                |duration| {
                    assert!(duration > Duration::ZERO && duration <= Duration::from_millis(50));
                    clock.set(clock.get() + duration);
                },
            )
            .unwrap();
            assert_eq!(
                result.code, expected_code,
                "{raw}, deadline {deadline_secs:?}"
            );
            assert_eq!(clock.get().duration_since(start), expected_elapsed, "{raw}");
            assert!(result.stdout.is_empty());
            assert_eq!(result.stderr.is_empty(), expected_code != 1);
        }
    }

    #[test]
    fn c10_effect_interpretation_is_side_effect_free_and_uses_builtin_targets() {
        let ls = interpret_builtin_effects("ls", &["--".into(), "-secret".into()]).unwrap();
        assert_eq!(ls.reads, vec!["-secret"]);
        assert_eq!(ls.ls_plan.unwrap().targets, vec!["-secret"]);
        // C34: every independent operand is declared as a read before native
        // execution, so an authorization denial cannot be broadened or skipped.
        let effects =
            interpret_builtin_effects("head", &["denied.txt".into(), "allowed.txt".into()])
                .unwrap();
        assert_eq!(effects.reads, vec!["denied.txt", "allowed.txt"]);
        assert_eq!(
            effects.head_tail_plan.as_ref().unwrap().paths,
            vec!["denied.txt", "allowed.txt"]
        );
        assert_eq!(
            interpret_builtin_effects("wc", &["denied.txt".into(), "allowed.txt".into()])
                .unwrap()
                .reads,
            vec!["denied.txt", "allowed.txt"]
        );
        assert_eq!(
            interpret_builtin_effects("test", &["-s".into(), "empty-or-not.txt".into()])
                .unwrap()
                .reads,
            vec!["empty-or-not.txt"]
        );
    }

    #[test]
    fn du_execution_uses_only_its_interpreted_root_target() {
        let workspace = tempfile::tempdir().unwrap();
        let filesystem = FileSystem::new(workspace.path()).unwrap();
        filesystem
            .write(
                workspace.path(),
                std::path::Path::new("authorized.bin"),
                &vec![b'a'; 1536],
                false,
            )
            .unwrap();
        filesystem
            .write(
                workspace.path(),
                std::path::Path::new("broader.bin"),
                &vec![b'b'; 3072],
                false,
            )
            .unwrap();

        let authorized = ["-sh".into(), "authorized.bin".into()];
        let mut effects = interpret_builtin_effects("du", &authorized).unwrap();
        assert_eq!(effects.reads, vec!["authorized.bin"]);
        effects.du_snapshot = Some(DuTraversalSnapshot {
            targets: vec![DuTargetSnapshot {
                display: "authorized.bin".into(),
                entries_postorder: vec![DuEntrySnapshot {
                    display: "authorized.bin".into(),
                    bytes: 1536,
                }],
            }],
        });

        let changed = ["-sh".into(), "broader.bin".into()];
        let result =
            run_builtin_with_effects("du", &changed, &[], workspace.path(), &filesystem, &effects)
                .unwrap();

        assert_eq!(result.stdout, b"1.5K\tauthorized.bin\n");
    }

    #[test]
    fn du_effects_authorize_default_and_every_explicit_target() {
        let default = interpret_builtin_effects("du", &[]).unwrap();
        assert_eq!(default.reads, vec!["."]);

        let multiple =
            interpret_builtin_effects("du", &["-s".into(), "Alpha".into(), "Beta".into()]).unwrap();
        assert_eq!(multiple.reads, vec!["Alpha", "Beta"]);
        let plan = multiple.du_plan.unwrap();
        assert!(plan.summarize);
        assert!(!plan.human_readable);
        assert_eq!(plan.targets, vec!["Alpha", "Beta"]);
    }

    /// Whether an argument is one of `comm`'s bundled column selectors (`-1`, `-12`).
    fn is_column_selector(arg: &str) -> bool {
        arg.len() > 1
            && arg.starts_with('-')
            && arg[1..]
                .bytes()
                .all(|byte| matches!(byte, b'1' | b'2' | b'3'))
    }

    #[test]
    fn c44_text_utilities_match_the_pinned_gnu_fixture() {
        // The same fixture drives the Code Dweller implementation, so both
        // sides are held to one set of captured expectations.
        #[derive(serde::Deserialize)]
        struct Fixture {
            files: std::collections::BTreeMap<String, String>,
            cases: Vec<Case>,
            /// Forms outside the owned scope. Agreement required is between the
            /// two Flint implementations, not with the reference.
            #[serde(default)]
            refusals: Vec<Refusal>,
        }
        #[derive(serde::Deserialize)]
        struct Refusal {
            id: String,
            builtin: String,
            args: Vec<String>,
            #[serde(default)]
            stderr: Option<String>,
        }
        #[derive(serde::Deserialize)]
        struct Case {
            id: String,
            builtin: String,
            args: Vec<String>,
            expected: Expected,
        }
        #[derive(serde::Deserialize)]
        struct Expected {
            status: i32,
            stdout: String,
            stderr: String,
        }

        let fixture: Fixture = serde_json::from_str(include_str!(
            "../../../corpus/convergence/c44-cases-v1.json"
        ))
        .expect("C44 fixture parses");
        assert!(
            fixture.cases.len() + fixture.refusals.len() >= 40,
            "fixture lost cases"
        );

        // Authorization is derived separately from dispatch here, so this checks
        // the two agree: the declared reads are exactly the file operands, and a
        // rejected argv declares none at all.
        let invocations: Vec<(&str, &Vec<String>)> = fixture
            .cases
            .iter()
            .map(|case| (case.builtin.as_str(), &case.args))
            .chain(
                fixture
                    .refusals
                    .iter()
                    .map(|item| (item.builtin.as_str(), &item.args)),
            )
            .collect();
        for (builtin, args) in invocations {
            let effects = interpret_builtin_effects(builtin, args).expect("interpretation");
            // Operands are matched the way each parser sees them: option-shaped
            // arguments are not operands unless `--` ended option parsing, and
            // `-d` swallows its following argument -- which is why
            // `paste -d p1.txt p2.txt` reads p2.txt alone.
            let expected: Vec<String> = {
                let mut options = true;
                let mut out = Vec::new();
                let mut index = 0usize;
                while index < args.len() {
                    let arg = args[index].as_str();
                    if options && arg == "--" {
                        options = false;
                        index += 1;
                        continue;
                    }
                    if options && arg == "-d" && builtin == "paste" {
                        // `-d` swallows its argument; an unusable escape there
                        // is itself a refusal, so parsing stops with no reads.
                        match args.get(index + 1) {
                            Some(raw) if super::expand_delimiters(raw).is_ok() => {}
                            _ => break,
                        }
                        index += 2;
                        continue;
                    }
                    if options && arg.starts_with('-') && arg != "-" {
                        // A recognised option is skipped; an unrecognised one
                        // ends parsing, because a rejected argv declares no
                        // reads and execution refuses before opening anything.
                        let recognised = arg == "-ba"
                            || arg == "--check-order"
                            || arg == "--nocheck-order"
                            || arg == "-s"
                            || (builtin == "comm" && is_column_selector(arg));
                        if !recognised {
                            break;
                        }
                        index += 1;
                        continue;
                    }
                    if fixture.files.contains_key(arg) {
                        out.push(arg.to_string());
                    }
                    index += 1;
                }
                out
            };
            assert_eq!(
                effects.reads, expected,
                "{builtin} {args:?}: declared reads must match dispatch operands"
            );
        }

        for case in &fixture.cases {
            let workspace = tempfile::tempdir().unwrap();
            let filesystem = FileSystem::new(workspace.path()).unwrap();
            for (name, content) in &fixture.files {
                filesystem
                    .write(
                        workspace.path(),
                        &workspace.path().join(name),
                        content.as_bytes(),
                        false,
                    )
                    .unwrap();
            }
            // Cases pass `-` to mean stdin; supply an empty stdin so the
            // expectation matches what the reference saw.
            let result = run_builtin(
                &case.builtin,
                &case.args,
                b"",
                workspace.path(),
                &filesystem,
            )
            .unwrap_or_else(|error| {
                panic!("{} ({}) returned error: {error:?}", case.id, case.builtin)
            });

            assert_eq!(
                result.code, case.expected.status,
                "{}: status mismatch",
                case.id
            );
            assert_eq!(
                String::from_utf8_lossy(&result.stdout),
                case.expected.stdout,
                "{}: stdout mismatch",
                case.id
            );
            assert_eq!(
                String::from_utf8_lossy(&result.stderr),
                case.expected.stderr,
                "{}: stderr mismatch",
                case.id
            );
        }

        for refusal in &fixture.refusals {
            let workspace = tempfile::tempdir().unwrap();
            let filesystem = FileSystem::new(workspace.path()).unwrap();
            for (name, content) in &fixture.files {
                filesystem
                    .write(
                        workspace.path(),
                        &workspace.path().join(name),
                        content.as_bytes(),
                        false,
                    )
                    .unwrap();
            }
            let result = run_builtin(
                &refusal.builtin,
                &refusal.args,
                b"",
                workspace.path(),
                &filesystem,
            )
            .unwrap_or_else(|error| panic!("{} returned error: {error:?}", refusal.id));

            // A refusal must be a shell failure -- status 1, empty stdout -- not
            // a silent success and not a runtime error.
            assert_eq!(result.code, 1, "{}: refusal must set status 1", refusal.id);
            assert_eq!(
                result.stdout.len(),
                0,
                "{}: refusal must not write stdout",
                refusal.id
            );
            let want = refusal.stderr.clone().unwrap_or_default();
            if !want.is_empty() {
                assert_eq!(
                    String::from_utf8_lossy(&result.stderr),
                    want,
                    "{}: refusal stderr mismatch",
                    refusal.id
                );
            }
        }
    }

    #[test]
    fn direct_du_helper_fails_closed_without_runtime_authorization() {
        let workspace = tempfile::tempdir().unwrap();
        let filesystem = FileSystem::new(workspace.path()).unwrap();

        let error = run_builtin(
            "du",
            &["-sh".into(), ".".into()],
            &[],
            workspace.path(),
            &filesystem,
        )
        .unwrap_err();

        assert_eq!(error.code, ErrorCode::UnsupportedConstruct);
        assert!(error.message.contains("FlintRuntime::execute"));
    }

    #[test]
    fn c10_find_execution_consumes_the_authorized_interpretation() {
        let workspace = tempfile::tempdir().unwrap();
        let filesystem = FileSystem::new(workspace.path()).unwrap();
        filesystem
            .create_dir(workspace.path(), std::path::Path::new("allowed"), false)
            .unwrap();
        filesystem
            .create_dir(workspace.path(), std::path::Path::new("broader"), false)
            .unwrap();
        let authorized = ["allowed".into(), "-maxdepth".into(), "0".into()];
        let effects = interpret_builtin_effects("find", &authorized).unwrap();

        let broadened = [".".into(), "-maxdepth".into(), "0".into()];
        let result = run_builtin_with_effects(
            "find",
            &broadened,
            &[],
            workspace.path(),
            &filesystem,
            &effects,
        )
        .unwrap();

        assert_eq!(result.stdout, b"allowed\n");
    }

    #[test]
    fn c10_ls_execution_consumes_the_authorized_target_and_mode() {
        let workspace = tempfile::tempdir().unwrap();
        let filesystem = FileSystem::new(workspace.path()).unwrap();
        filesystem
            .create_dir(workspace.path(), std::path::Path::new("allowed"), false)
            .unwrap();
        filesystem
            .write(
                workspace.path(),
                std::path::Path::new("allowed/inside.txt"),
                b"inside\n",
                false,
            )
            .unwrap();
        filesystem
            .create_dir(workspace.path(), std::path::Path::new("broader"), false)
            .unwrap();
        filesystem
            .write(
                workspace.path(),
                std::path::Path::new("broader/other.txt"),
                b"other\n",
                false,
            )
            .unwrap();
        let authorized = ["-d".into(), "allowed".into()];
        let effects = interpret_builtin_effects("ls", &authorized).unwrap();

        let broadened = ["broader".into()];
        let result = run_builtin_with_effects(
            "ls",
            &broadened,
            &[],
            workspace.path(),
            &filesystem,
            &effects,
        )
        .unwrap();

        assert_eq!(result.stdout, b"allowed\n");
    }
}

#[cfg(test)]
mod native_work_stop_tests {
    use super::*;
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::time::Instant;

    // Call the authorized body directly, past the launch check. Each row
    // exercises its own safe point without depending on scheduler timing.
    #[test]
    fn read_only_work_polls_stop_and_timeout_in_its_own_body() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path();
        let fs = FileSystem::new(cwd).unwrap();
        fs.write(cwd, Path::new("a"), b"alpha\nbeta\n", false)
            .unwrap();
        fs.write(cwd, Path::new("b"), b"alpha\ngamma\n", false)
            .unwrap();
        let rows: &[(&str, &[&str])] = &[
            ("sleep", &["1"]),
            ("seq", &["1", "10"]),
            ("find", &[".", "-type", "f"]),
            ("ls", &["."]),
            ("dir", &["."]),
            ("cat", &["a", "b"]),
            ("nl", &["a"]),
            ("comm", &["a", "b"]),
            ("paste", &["a", "b"]),
            ("rev", &["a"]),
            ("sha256sum", &["a"]),
            ("md5sum", &["a"]),
            ("head", &["-n", "1", "a"]),
            ("tail", &["-n", "1", "a"]),
            ("wc", &["a"]),
            ("sort", &["a"]),
            ("uniq", &["a"]),
            ("diff", &["a", "b"]),
            ("cut", &["-c", "1", "a"]),
            ("tr", &["a", "A"]),
            ("sed", &["-n", "/a/p", "a"]),
            ("awk", &["{ print $1 }", "a"]),
        ];
        for (name, raw) in rows {
            let args: Vec<String> = raw.iter().map(|s| (*s).into()).collect();
            let effects = interpret_builtin_effects(name, &args).unwrap();
            for (reason, expected) in [(1, ErrorCode::Cancelled), (2, ErrorCode::TimedOut)] {
                let flag = AtomicU8::new(reason);
                let result = run_builtin_interruptible(
                    name,
                    &args,
                    b"alpha\n",
                    cwd,
                    &fs,
                    &effects,
                    Some(&flag),
                );
                assert_eq!(result.unwrap_err().code, expected, "{name}");
            }
        }
        let args: Vec<String> = ["-i.bak", "s/alpha/delta/", "a"]
            .into_iter()
            .map(String::from)
            .collect();
        let effects = interpret_builtin_effects("sed", &args).unwrap();
        let stop = AtomicU8::new(1);
        assert_eq!(
            run_builtin_interruptible("sed", &args, b"", cwd, &fs, &effects, Some(&stop))
                .unwrap_err()
                .code,
            ErrorCode::Cancelled
        );
        assert_eq!(std::fs::read(cwd.join("a")).unwrap(), b"alpha\nbeta\n");
        assert!(!cwd.join("a.bak").exists());
    }

    #[test]
    fn sleeping_observes_stop_after_start_without_masking_prior_completion() {
        use std::cell::Cell;
        let now = Cell::new(Instant::now());
        let flag = AtomicU8::new(0);
        let error = run_sleep_with_clock(
            &["1".into()],
            None,
            Path::new("."),
            Some(&flag),
            || now.get(),
            |d| {
                now.set(now.get() + d);
                flag.store(1, Ordering::Release);
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Cancelled);
        // Zero-duration sleep has already finished by the time we reach its
        // first safe point. A late Stop does not relabel it.
        let result = run_sleep_with_clock(
            &["0".into()],
            None,
            Path::new("."),
            Some(&flag),
            || now.get(),
            |_| panic!("already finished"),
        )
        .unwrap();
        assert_eq!(result.code, 0);
    }
}
