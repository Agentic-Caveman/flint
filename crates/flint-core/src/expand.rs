use crate::ast::{Span, Word};
use crate::error::{ErrorCode, FlintError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

/// The shell status as word expansion sees it, one per COMMAND.
///
/// `$?` is not constant during one command: a command substitution updates it
/// as each substitution completes, left to right, across every word of the
/// command:
///
/// ```text
///   false; printf '%s|%s' "$(true)" "$?"   ->  |0    substitution ran first
///   false; printf '%s|%s' "$?" "$(true)"   ->  1|    $? read first
/// ```
///
/// Seeded from the last completed pipeline. The substitution update is
/// applied when the substitution's output is SPLICED, so a `$?` appearing
/// earlier in the same word still sees the pre-substitution value â€” exactly
/// the proven embedded contract.
#[derive(Debug, Clone, Copy)]
pub struct ExpansionStatus {
    /// What `$?` expands to at this point in the expansion.
    pub current: i32,
    /// The status of the last completed substitution in this command. An
    /// assignment-only command reports it as its own status:
    /// `x=$(false)` exits 1, `x=plain` exits 0.
    pub last_substitution: Option<i32>,
}

/// A pre-executed `$(...)`: the captured stdout the expansion splices, and
/// the exit status of the body that produced it (which becomes `$?` for the
/// rest of the command, at splice time).
#[derive(Debug, Clone)]
pub struct SubstitutionResult {
    pub stdout: String,
    pub status: i32,
}

pub struct ExpansionContext<'a> {
    pub variables: &'a mut BTreeMap<String, String>,
    pub home: Option<&'a str>,
}

#[derive(Debug, Clone, Copy)]
struct MarkedChar {
    ch: char,
    split: bool,
    glob: bool,
    backslash_separator: bool,
    empty: bool,
    pattern_active: bool,
    argument_boundary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExpandedWord {
    pub fields: Vec<String>,
    pub glob_masks: Vec<Vec<bool>>,
    #[serde(default)]
    pub backslash_separator_masks: Vec<Vec<bool>>,
    pub requests_glob: bool,
}

/// The end of a syntactic dollar substitution, exclusive. Shared by the
/// lexer and the expander so spaces, operators and nested braces in a
/// parameter word cannot be mistaken for top-level shell tokens.
fn dollar_expansion_end(chars: &[char], start: usize) -> Result<usize, FlintError> {
    scan_dollar_expansion(chars.len(), start, 0, |index| chars.get(index).copied())
}

fn scan_dollar_expansion(
    len: usize,
    start: usize,
    depth: usize,
    get: impl Fn(usize) -> Option<char> + Copy,
) -> Result<usize, FlintError> {
    crate::substitution::scan(len, start, depth, get).map_err(|message| {
        if message == "shell expansion nesting limit exceeded" {
            FlintError::new(ErrorCode::InvalidExpansion, message)
        } else {
            scan_error(message, start)
        }
    })
}

pub fn assignment_name(raw: &str) -> Option<&str> {
    let (name, _) = raw.split_once('=')?;
    let mut bytes = name.bytes();
    (bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    .then_some(name)
}

fn scan_error(message: &str, at: usize) -> FlintError {
    FlintError::new(ErrorCode::ParseError, message).at(Span {
        start: at,
        end: at + 1,
    })
}

pub fn dollar_expansion_end_bytes(raw: &str, start: usize) -> Result<usize, FlintError> {
    let bytes = raw.as_bytes();
    scan_dollar_expansion(bytes.len(), start, 0, |index| {
        bytes.get(index).copied().map(char::from)
    })
}

/// List direct command substitutions in source order. Parameter alternatives
/// are evaluated lazily by the expander and may contain further substitutions.
pub fn command_substitutions(raw: &str) -> Result<Vec<String>, FlintError> {
    let bytes = raw.as_bytes();
    let mut bodies = Vec::new();
    let mut quote = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quote != Some(b'\'') && i + 1 < bytes.len() => i += 2,
            ch @ (b'"' | b'\'') if quote.is_none() || quote == Some(ch) => {
                quote = if quote.is_none() { Some(ch) } else { None };
                i += 1;
            }
            b'$' if quote != Some(b'\'') && matches!(bytes.get(i + 1), Some(b'{' | b'(')) => {
                let end = dollar_expansion_end_bytes(raw, i).map_err(expansion_error)?;
                if bytes[i + 1] == b'(' && bytes.get(i + 2) != Some(&b'(') {
                    bodies.push(raw[i + 2..end - 1].to_owned());
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    Ok(bodies)
}

/// Execute a substitution when expansion selects it. Each call sees the
/// variables and status at that position in the enclosing word.
pub trait CommandSubstitution: Send {
    fn positional(&self) -> &[String] {
        &[]
    }
    fn nounset(&self) -> bool {
        false
    }
    fn option_flags(&self) -> Option<String> {
        None
    }
    fn substitute<'a>(
        &'a mut self,
        body: &'a str,
        variables: &'a BTreeMap<String, String>,
        status: i32,
    ) -> Pin<Box<dyn Future<Output = Result<SubstitutionResult, FlintError>> + Send + 'a>>;
}

struct CapturedSubstitutions<'a>(std::slice::Iter<'a, SubstitutionResult>);

impl CommandSubstitution for CapturedSubstitutions<'_> {
    fn substitute<'a>(
        &'a mut self,
        _body: &'a str,
        _variables: &'a BTreeMap<String, String>,
        _status: i32,
    ) -> Pin<Box<dyn Future<Output = Result<SubstitutionResult, FlintError>> + Send + 'a>> {
        Box::pin(std::future::ready(self.0.next().cloned().ok_or_else(
            || {
                FlintError::new(
                    ErrorCode::InvalidExpansion,
                    "command substitution has no host execution result",
                )
            },
        )))
    }
}

pub fn expand_word(
    word: &Word,
    context: &mut ExpansionContext<'_>,
    substitutions: &[SubstitutionResult],
    status: &mut ExpansionStatus,
) -> Result<ExpandedWord, FlintError> {
    let mut captured = CapturedSubstitutions(substitutions.iter());
    let future = std::pin::pin!(expand_word_with(
        word,
        context,
        false,
        status,
        &mut captured
    ));
    match future.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result,
        Poll::Pending => unreachable!("captured substitutions are immediately ready"),
    }
}

/// Expand without brace, field or path generation; preserve quote masks for case/[[.
pub async fn expand_scalar(
    raw: &str,
    variables: &mut BTreeMap<String, String>,
    status: &mut ExpansionStatus,
    substitute: &mut impl CommandSubstitution,
) -> Result<(String, Vec<bool>), FlintError> {
    let mut context = ExpansionContext {
        variables,
        home: None,
    };
    let marked = expand_marked(raw, &mut context, status, substitute, false, false, 0).await?;
    let mut text = String::new();
    let mut pattern = Vec::new();
    for m in marked {
        if m.argument_boundary {
            text.push(' ');
            pattern.push(false);
        }
        if !m.empty {
            text.push(m.ch);
            pattern.push(m.pattern_active);
        }
    }
    Ok((text, pattern))
}

pub async fn expand_word_with(
    word: &Word,
    context: &mut ExpansionContext<'_>,
    assignment: bool,
    status: &mut ExpansionStatus,
    substitute: &mut impl CommandSubstitution,
) -> Result<ExpandedWord, FlintError> {
    let mut expanded = ExpandedWord {
        fields: Vec::new(),
        glob_masks: Vec::new(),
        backslash_separator_masks: Vec::new(),
        requests_glob: false,
    };
    let alternatives = if assignment {
        vec![word.raw.clone()]
    } else {
        brace_words(&word.raw).map_err(|error| expansion_error(error).at(word.span.clone()))?
    };
    for alternative in alternatives {
        if !assignment
            && substitute.positional().is_empty()
            && matches!(alternative.as_str(), "$@" | "\"$@\"" | "${@}" | "\"${@}\"")
        {
            continue;
        }
        let (prefix, raw) = if assignment {
            let (name, rhs) = alternative.split_once('=').expect("syntactic assignment");
            (Some(name), rhs)
        } else {
            (None, alternative.as_str())
        };
        let marked = expand_marked(raw, context, status, substitute, false, assignment, 0)
            .await
            .map_err(|mut error| {
                error.span = Some(if let Some(span) = error.span {
                    let relative = prefix.map_or(0, |name| name.len() + 1);
                    word.span_at(relative + span.start, span.end - span.start)
                } else {
                    word.span.clone()
                });
                expansion_error(error)
            })?;
        if let Some(name) = prefix {
            let value: String = marked.iter().filter(|m| !m.empty).map(|m| m.ch).collect();
            expanded.fields.push(format!("{name}={value}"));
            expanded.glob_masks.push(Vec::new());
            expanded.backslash_separator_masks.push(Vec::new());
        } else {
            let ifs = context
                .variables
                .get("IFS")
                .map(String::as_str)
                .unwrap_or(" \t\n");
            for (field, glob_mask, separator_mask) in split_fields(&marked, ifs) {
                expanded.requests_glob |= has_active_glob(&field, &glob_mask);
                expanded.fields.push(field);
                expanded.glob_masks.push(glob_mask);
                expanded.backslash_separator_masks.push(separator_mask);
            }
        }
    }
    Ok(expanded)
}

fn expansion_error(mut error: FlintError) -> FlintError {
    if error.code == ErrorCode::ParseError {
        error.code = ErrorCode::InvalidExpansion;
    }
    error
}
/// Expand into marked characters without losing quote provenance. A selected
/// parameter word is evaluated through this same function, never through a
/// second shell or by reinterpreting a variable's resolved contents.
async fn expand_marked(
    raw: &str,
    context: &mut ExpansionContext<'_>,
    status: &mut ExpansionStatus,
    command_substitute: &mut impl CommandSubstitution,
    outer_quoted: bool,
    split_literals: bool,
    depth: usize,
) -> Result<Vec<MarkedChar>, FlintError> {
    if depth >= 128 {
        return Err(FlintError::new(
            ErrorCode::InvalidExpansion,
            "shell expansion nesting limit exceeded",
        ));
    }
    let env = &mut *context.variables;
    let home = context.home;
    let chars = raw.chars().collect::<Vec<_>>();
    let windows_drive_word =
        chars.len() >= 3 && chars[0].is_ascii_alphabetic() && chars[1] == ':' && chars[2] == '\\';
    let mut out = Vec::<MarkedChar>::new();
    let mut index = 0;
    let mut quote = None;
    let mut quote_start = 0;
    while index < chars.len() {
        let ch = chars[index];
        if quote == Some('\'') {
            if ch == '\'' {
                if out.len() == quote_start {
                    out.push(MarkedChar::empty());
                }
                quote = None;
            } else {
                push_text(&mut out, &ch.to_string(), false, false);
            }
            index += 1;
            continue;
        }
        if ch == '\'' && !outer_quoted && quote.is_none() {
            quote_start = out.len();
            quote = Some('\'');
            index += 1;
            continue;
        }
        if ch == '"' {
            if quote == Some('"') {
                if out.len() == quote_start {
                    out.push(MarkedChar::empty());
                }
                quote = None;
            } else {
                quote_start = out.len();
                quote = Some('"');
            }
            index += 1;
            continue;
        }
        let quoted = outer_quoted || quote == Some('"');
        if ch == '\\' {
            if !quoted && windows_drive_word {
                push_text(&mut out, "\\", false, false);
                index += 1;
                continue;
            }
            match chars.get(index + 1).copied() {
                Some(next)
                    if quoted
                        && !matches!(next, '$' | '`' | '"' | '\\' | '\n')
                        && !(depth > 0 && next == '}') =>
                {
                    push_text(&mut out, "\\", false, false);
                    push_text(&mut out, &next.to_string(), false, false);
                    index += 2;
                }
                Some('\n') => index += 2,
                Some(next) => {
                    push_text_with_separator(
                        &mut out,
                        &next.to_string(),
                        false,
                        false,
                        next != '\\',
                    );
                    index += 2;
                }
                None => index += 1,
            }
            continue;
        }
        let tilde_boundary = matches!(chars.get(index + 1), None | Some('/' | '\\'));
        if ch == '~' && index == 0 && !quoted && tilde_boundary {
            let home = env
                .get("HOME")
                .or_else(|| env.get("USERPROFILE"))
                .map(String::as_str)
                .or(home)
                .unwrap_or("~");
            if home.is_empty() {
                out.push(MarkedChar::empty());
            }
            push_text(&mut out, home, false, false);
            index += 1;
            continue;
        }
        if ch == '$' {
            if !quoted && chars.get(index + 1) == Some(&'\'') {
                return Err(ansi_c_quote_error(
                    raw.char_indices().nth(index).map_or(raw.len(), |(i, _)| i),
                ));
            }
            if matches!(chars.get(index + 1), Some('(' | '{')) {
                let end = dollar_expansion_end(&chars, index).map_err(|error| {
                    error.at(Span {
                        start: 0,
                        end: raw.len(),
                    })
                })?;
                if chars[index + 1] == '{' {
                    let expression = chars[index + 2..end - 1].iter().collect::<String>();
                    let values = Box::pin(expand_parameter_marked(
                        &expression,
                        env,
                        home,
                        status,
                        command_substitute,
                        quoted,
                        depth + 1,
                    ))
                    .await?;
                    out.extend(values);
                } else if chars.get(index + 2) == Some(&'(') {
                    if chars.get(end - 2) != Some(&')') {
                        return Err(scan_error("arithmetic expansion requires ))", index));
                    }
                    let body = chars[index + 3..end - 2].iter().collect::<String>();
                    let value = Box::pin(eval_arithmetic_source(
                        &body,
                        env,
                        home,
                        status,
                        command_substitute,
                        depth + 1,
                    ))
                    .await?;
                    push_expansion(&mut out, &value.to_string(), quoted);
                } else {
                    let body = chars[index + 2..end - 1].iter().collect::<String>();
                    let SubstitutionResult {
                        stdout: output,
                        status: substitution_status,
                    } = command_substitute
                        .substitute(&body, env, status.current)
                        .await?;
                    status.current = substitution_status;
                    status.last_substitution = Some(substitution_status);
                    let value = output.trim_end_matches(['\r', '\n']);
                    push_expansion(&mut out, value, quoted);
                }
                index = end;
                continue;
            }
            if let Some(next) = chars.get(index + 1).copied() {
                if next == '@' {
                    positional_fields(&mut out, command_substitute.positional(), quoted);
                    index += 2;
                    continue;
                }
                if let Some(value) =
                    special_parameter(next, status.current, command_substitute, env).map_err(
                        |error| {
                            let start = raw.char_indices().nth(index).map_or(raw.len(), |(i, _)| i);
                            error.at(Span {
                                start,
                                end: start + 2,
                            })
                        },
                    )?
                {
                    push_expansion(&mut out, &value, quoted);
                    index += 2;
                    continue;
                }
            }
            let mut end = index + 1;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            if end > index + 1 {
                let name = chars[index + 1..end].iter().collect::<String>();
                let value = named_parameter(env, &name, command_substitute.nounset())?;
                push_expansion(&mut out, value, quoted);
                index = end;
                continue;
            }
        }
        push_text(
            &mut out,
            &ch.to_string(),
            split_literals && !quoted,
            !quoted,
        );
        index += 1;
    }
    if quote.is_some() {
        return Err(scan_error("unterminated quote", raw.len()));
    }
    Ok(out)
}

fn push_expansion(out: &mut Vec<MarkedChar>, text: &str, quoted: bool) {
    if text.is_empty() && quoted {
        out.push(MarkedChar::empty());
    }
    push_text(out, text, !quoted, !quoted);
}

impl MarkedChar {
    fn empty() -> Self {
        Self {
            ch: '\0',
            split: false,
            glob: false,
            backslash_separator: false,
            empty: true,
            pattern_active: false,
            argument_boundary: false,
        }
    }
}

fn push_text(out: &mut Vec<MarkedChar>, text: &str, split: bool, glob: bool) {
    push_text_with_separator(out, text, split, glob, true);
}

fn push_text_with_separator(
    out: &mut Vec<MarkedChar>,
    text: &str,
    split: bool,
    glob: bool,
    backslash_is_separator: bool,
) {
    out.extend(text.chars().map(|ch| MarkedChar {
        ch,
        split,
        glob: glob && matches!(ch, '*' | '?' | '[' | ']' | '-' | '!' | '^'),
        backslash_separator: ch == '\\' && backslash_is_separator,
        empty: false,
        pattern_active: glob,
        argument_boundary: false,
    }));
}

/// IFS whitespace is only space, tab and newline. A non-whitespace IFS
/// delimiter (plus adjacent IFS whitespace) can delimit an empty field.
/// Quoted null fragments mark a real field at their position.
fn split_fields(chars: &[MarkedChar], ifs: &str) -> Vec<(String, Vec<bool>, Vec<bool>)> {
    let delimiter = |m: &MarkedChar| !m.empty && m.split && ifs.contains(m.ch);
    let whitespace = |m: &MarkedChar| delimiter(m) && matches!(m.ch, ' ' | '\t' | '\n');
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut glob = Vec::new();
    let mut separators = Vec::new();
    let mut present = false;
    let mut i = 0;
    while i < chars.len() {
        let m = &chars[i];
        if m.argument_boundary {
            if present {
                fields.push((
                    std::mem::take(&mut current),
                    std::mem::take(&mut glob),
                    std::mem::take(&mut separators),
                ));
            }
            present = false;
            i += 1;
            continue;
        }
        if delimiter(m) {
            let mut nonwhite = !whitespace(m);
            i += 1;
            if !nonwhite {
                while i < chars.len() && whitespace(&chars[i]) {
                    i += 1;
                }
                if i < chars.len() && delimiter(&chars[i]) {
                    nonwhite = true;
                    i += 1;
                }
            }
            if nonwhite {
                while i < chars.len() && whitespace(&chars[i]) {
                    i += 1;
                }
            }
            if present || nonwhite {
                fields.push((
                    std::mem::take(&mut current),
                    std::mem::take(&mut glob),
                    std::mem::take(&mut separators),
                ));
            }
            present = false;
            continue;
        }
        present = true;
        if !m.empty {
            current.push(m.ch);
            glob.push(m.glob);
            separators.push(m.backslash_separator);
        }
        i += 1;
    }
    if present {
        fields.push((current, glob, separators));
    }
    fields
}

async fn expand_parameter_marked(
    expression: &str,
    env: &mut BTreeMap<String, String>,
    home: Option<&str>,
    status: &mut ExpansionStatus,
    substitute: &mut impl CommandSubstitution,
    quoted: bool,
    depth: usize,
) -> Result<Vec<MarkedChar>, FlintError> {
    let mut out = Vec::new();
    let mut chars = expression.chars();
    if let (Some(only), None) = (chars.next(), chars.next()) {
        if only == '@' {
            positional_fields(&mut out, substitute.positional(), quoted);
            return Ok(out);
        }
        if let Some(value) = special_parameter(only, status.current, substitute, env)? {
            push_expansion(&mut out, &value, quoted);
            return Ok(out);
        }
    }
    if let Some(name) = expression.strip_prefix('#') {
        if substitute.option_flags().is_some() && matches!(name, "@" | "*") {
            push_expansion(&mut out, &substitute.positional().len().to_string(), quoted);
            return Ok(out);
        }
        validate_variable_name(name)?;
        named_parameter(env, name, substitute.nounset())?;
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .find_map(|key| env.get(*key).filter(|v| !v.is_empty()));
        let byte_locale = locale.is_some_and(|v| matches!(v.as_str(), "C" | "POSIX"));
        let count = env
            .get(name)
            .map(|v| {
                if byte_locale {
                    v.len()
                } else {
                    v.chars().count()
                }
            })
            .unwrap_or(0);
        push_expansion(&mut out, &count.to_string(), quoted);
        return Ok(out);
    }
    let name_end = expression
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    let (name, tail) = expression.split_at(name_end);
    let positional = name
        .parse::<usize>()
        .ok()
        .filter(|n| *n != 0 && substitute.option_flags().is_some());
    if positional.is_none() {
        validate_variable_name(name)?;
    }
    let parameter = |env: &BTreeMap<String, String>| match positional {
        Some(n) => substitute.positional().get(n - 1).cloned(),
        None => env.get(name).cloned(),
    };
    if tail.is_empty() {
        let value = parameter(env);
        if value.is_none() && substitute.nounset() {
            return Err(unbound(name));
        }
        push_expansion(&mut out, value.as_deref().unwrap_or_default(), quoted);
        return Ok(out);
    }
    let (colon, operator_word) = if let Some(rest) = tail.strip_prefix(':') {
        (true, rest)
    } else {
        (false, tail)
    };
    if let Some(op) = operator_word
        .chars()
        .next()
        .filter(|c| matches!(c, '-' | '=' | '+' | '?'))
    {
        let current = parameter(env);
        if op == '=' && positional.is_some() {
            return Err(FlintError::new(
                ErrorCode::InvalidExpansion,
                "cannot assign positional parameter",
            ));
        }
        let missing = current.is_none() || (colon && current.as_deref() == Some(""));
        let selected = if op == '+' { !missing } else { missing };
        if selected {
            if op == '?' {
                let word = &operator_word[1..];
                let message = if word.is_empty() {
                    if colon {
                        "parameter null or not set".to_string()
                    } else {
                        "parameter not set".to_string()
                    }
                } else {
                    let values = Box::pin(expand_marked(
                        word,
                        &mut ExpansionContext {
                            variables: &mut *env,
                            home,
                        },
                        status,
                        substitute,
                        false,
                        false,
                        depth,
                    ))
                    .await?;
                    let ifs = env.get("IFS").map(String::as_str).unwrap_or(" \t\n");
                    split_fields(&values, ifs)
                        .into_iter()
                        .map(|(field, _, _)| field)
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                let diagnostic = format!("{name}: {message}");

                // Shell status is observable alongside the typed terminal
                // error. Only this designated shell-language failure can be
                // caught at a real subshell/pipeline boundary.
                return Err(FlintError::new(ErrorCode::InvalidExpansion, diagnostic)
                    .construct("required_parameter")
                    .with_shell_exit_code(127));
            }
            let word = &operator_word[1..];
            let mut values = Box::pin(expand_marked(
                word,
                &mut ExpansionContext {
                    variables: &mut *env,
                    home,
                },
                status,
                substitute,
                quoted,
                true,
                depth,
            ))
            .await?;
            if op == '=' {
                let value: String = values.iter().filter(|m| !m.empty).map(|m| m.ch).collect();
                env.insert(name.to_string(), value.clone());
                // := stores a scalar; the expansion of that scalar follows
                // the enclosing quote context, as in ordinary $NAME.
                values.clear();
                push_expansion(&mut values, &value, quoted);
            }
            if values.is_empty() && quoted {
                values.push(MarkedChar::empty());
            }
            return Ok(values);
        }
        let value = if op == '+' {
            ""
        } else {
            current.as_deref().unwrap_or_default()
        };
        push_expansion(&mut out, value, quoted);
        return Ok(out);
    }
    if tail.starts_with(['%', '#', '/']) {
        return expand_pattern_parameter(
            name,
            tail,
            &mut ExpansionContext {
                variables: env,
                home,
            },
            status,
            substitute,
            quoted,
            depth,
        )
        .await;
    }
    Err(FlintError::new(
        ErrorCode::InvalidExpansion,
        "invalid variable name",
    ))
}

/// Split the pattern and replacement at a source slash, not one produced by
/// expanding a variable or by a nested substitution.
fn pattern_replacement_split(raw: &str) -> Result<(&str, &str), FlintError> {
    let chars = raw.chars().collect::<Vec<_>>();
    let offsets = raw.char_indices().map(|(i, _)| i).collect::<Vec<_>>();
    let mut quote = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if quote == Some('\'') {
            if c == '\'' {
                quote = None;
            }
            i += 1;
            continue;
        }
        if c == '\\' {
            i = (i + 2).min(chars.len());
            continue;
        }
        if c == '$' && matches!(chars.get(i + 1), Some('{' | '(')) {
            i = dollar_expansion_end(&chars, i)?;
            continue;
        }
        if quote == Some('"') {
            if c == '"' {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '/' => return Ok((&raw[..offsets[i]], &raw[offsets[i] + 1..])),
            _ => {}
        }
        i += 1;
    }
    Ok((raw, ""))
}

fn parameter_pattern_values(marked: &[MarkedChar]) -> (String, Vec<bool>) {
    let mut pattern = String::new();
    let mut mask = Vec::new();
    let mut iter = marked.iter().filter(|m| !m.empty).peekable();
    while let Some(m) = iter.next() {
        if m.ch == '\\' && m.pattern_active {
            if let Some(next) = iter.next() {
                pattern.push(next.ch);
                mask.push(false);
                continue;
            }
        }
        pattern.push(m.ch);
        mask.push(m.pattern_active);
    }
    (pattern, mask)
}

fn append_parameter_replacement(
    result: &mut String,
    replacement: &[MarkedChar],
    matched: &str,
) -> Result<(), FlintError> {
    const MAX_REPLACEMENT_BYTES: usize = 16 * 1024 * 1024;
    let mut iter = replacement.iter().filter(|m| !m.empty).peekable();
    while let Some(m) = iter.next() {
        if m.ch == '\\'
            && m.pattern_active
            && iter.peek().is_some_and(|n| matches!(n.ch, '&' | '\\'))
        {
            result.push(iter.next().unwrap().ch);
        } else if m.ch == '&' && m.pattern_active {
            result.push_str(matched);
        } else {
            result.push(m.ch);
        }
        if result.len() > MAX_REPLACEMENT_BYTES {
            return Err(FlintError::new(
                ErrorCode::InvalidExpansion,
                "parameter replacement exceeds bounded byte budget",
            ));
        }
    }
    Ok(())
}

async fn expand_pattern_parameter(
    name: &str,
    tail: &str,
    context: &mut ExpansionContext<'_>,
    status: &mut ExpansionStatus,
    substitute: &mut impl CommandSubstitution,
    quoted: bool,
    depth: usize,
) -> Result<Vec<MarkedChar>, FlintError> {
    let mut out = Vec::new();
    let op = tail.as_bytes()[0];
    let rest = &tail[1..];
    let longest = op != b'/' && rest.as_bytes().first() == Some(&op);
    let (all, anchor, pattern_raw, replacement_raw) = if op == b'/' {
        let (all, raw) = if let Some(raw) = rest.strip_prefix('/') {
            (true, raw)
        } else {
            (false, rest)
        };
        let (anchor, raw) = if !all && raw.starts_with(['#', '%']) {
            (raw.as_bytes()[0], &raw[1..])
        } else {
            (0, raw)
        };
        let (pattern, replacement) = pattern_replacement_split(raw)?;
        (all, anchor, pattern, replacement)
    } else {
        (false, op, if longest { &rest[1..] } else { rest }, "")
    };
    // The outer quotes protect the result, not the pattern. Explicit quotes
    // inside the operator word protect wildcard syntax and replacement '&'.
    let marked = Box::pin(expand_marked(
        pattern_raw,
        context,
        status,
        substitute,
        false,
        false,
        depth,
    ))
    .await?;
    let (pattern, mask) = parameter_pattern_values(&marked);
    let replacement = if op == b'/' {
        Box::pin(expand_marked(
            replacement_raw,
            context,
            status,
            substitute,
            false,
            false,
            depth,
        ))
        .await?
    } else {
        Vec::new()
    };
    let Some(value) = context.variables.get(name) else {
        push_expansion(&mut out, "", quoted);
        return Ok(out);
    };
    let value = value.clone();
    let offsets = value
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(value.len()))
        .collect::<Vec<_>>();
    let n = offsets.len() - 1;
    let bounds = crate::pattern::match_bounds(&pattern, &mask, &value)?;
    let result = match op {
        b'#' => {
            let end = bounds[0]
                .map(|(lo, hi)| if longest { hi } else { lo })
                .unwrap_or(0);
            value[offsets[end]..].to_string()
        }
        b'%' => {
            let mut starts = (0..=n).filter(|&i| bounds[i].is_some_and(|(_, hi)| hi == n));
            let start = if longest {
                starts.next()
            } else {
                starts.next_back()
            }
            .unwrap_or(n);
            value[..offsets[start]].to_string()
        }
        _ => {
            let mut rendered = String::new();
            if anchor == b'#' || anchor == b'%' {
                let matched = if anchor == b'#' {
                    bounds[0].map(|(_, hi)| (0, hi))
                } else {
                    (0..=n)
                        .find(|&i| bounds[i].is_some_and(|(_, hi)| hi == n))
                        .map(|i| (i, n))
                };
                if let Some((start, end)) = matched {
                    rendered.push_str(&value[..offsets[start]]);
                    append_parameter_replacement(
                        &mut rendered,
                        &replacement,
                        &value[offsets[start]..offsets[end]],
                    )?;
                    rendered.push_str(&value[offsets[end]..]);
                } else {
                    rendered = value;
                }
            } else if pattern.is_empty() {
                rendered = value;
            } else {
                let mut pos = 0usize;
                let mut matched_any = false;
                while pos <= n {
                    let found = (pos..=n).find_map(|i| {
                        bounds[i].and_then(|(_, hi)| {
                            (hi > i || (n == 0 && !matched_any)).then_some((i, hi))
                        })
                    });
                    let Some((start, end)) = found else {
                        rendered.push_str(&value[offsets[pos]..]);
                        break;
                    };
                    rendered.push_str(&value[offsets[pos]..offsets[start]]);
                    append_parameter_replacement(
                        &mut rendered,
                        &replacement,
                        &value[offsets[start]..offsets[end]],
                    )?;
                    matched_any = true;
                    pos = end;
                    if !all || end == n {
                        rendered.push_str(&value[offsets[end]..]);
                        break;
                    }
                }
            }
            rendered
        }
    };
    push_expansion(&mut out, &result, quoted);
    Ok(out)
}

/// Brace expansion is performed on source text, before parameters, never on
/// values obtained from the environment or command substitution. Quoted and
/// escaped delimiters are literal; malformed/non-expanding braces remain
/// literal. Bound expansion work before allocating a Cartesian product.
const MAX_BRACE_WORDS: usize = 32768;
const MAX_BRACE_BYTES: usize = 64 * 1024 * 1024;

fn brace_sequence(body: &str) -> Result<Option<Vec<String>>, FlintError> {
    let parts = body.split("..").collect::<Vec<_>>();
    if !(2..=3).contains(&parts.len()) {
        return Ok(None);
    }
    let stride = if parts.len() == 3 {
        match parts[2].parse::<i64>() {
            Ok(n) => n.unsigned_abs().max(1),
            Err(_) => return Ok(None),
        }
    } else {
        1
    };
    let numeric = parts[0]
        .parse::<i64>()
        .ok()
        .zip(parts[1].parse::<i64>().ok());
    let alpha = |s: &str| {
        let mut c = s.chars();
        let ch = c.next()?;
        (ch.is_ascii_alphabetic() && c.next().is_none()).then_some(ch as i64)
    };
    let (start, end, letters) = if let Some((a, b)) = numeric {
        (a, b, false)
    } else if let Some((a, b)) = alpha(parts[0]).zip(alpha(parts[1])) {
        (a, b, true)
    } else {
        return Ok(None);
    };
    let padded =
        |s: &str| s.trim_start_matches('-').starts_with('0') && s.trim_start_matches('-').len() > 1;
    let width = if !letters && (padded(parts[0]) || padded(parts[1])) {
        parts[0].len().max(parts[1].len())
    } else {
        0
    };
    let count = start.abs_diff(end) / stride;
    if count >= MAX_BRACE_WORDS as u64 {
        return Err(FlintError::new(
            ErrorCode::InvalidExpansion,
            "brace expansion exceeds bounded word budget",
        ));
    }
    let direction: i128 = if end >= start { 1 } else { -1 };
    let mut values = Vec::with_capacity(count as usize + 1);
    for i in 0..=count {
        let n = (start as i128 + direction * stride as i128 * i as i128) as i64;
        let value = if letters {
            // A backslash generated by a letter range is data, not an
            // escape that may consume the next character in the source.
            let c = char::from_u32(n as u32).unwrap_or_default();
            if c == '\\' {
                "\\\\".to_string()
            } else {
                c.to_string()
            }
        } else {
            format!("{n:0width$}")
        };
        values.push(value);
    }
    Ok(Some(values))
}
fn first_brace_group(raw: &str) -> Result<Option<(usize, usize, Vec<String>)>, FlintError> {
    let chars = raw.chars().collect::<Vec<_>>();
    let mut stack: Vec<(usize, Vec<usize>)> = Vec::new();
    let mut groups = Vec::new();
    let mut quote = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if quote == Some('\'') {
            if c == '\'' {
                quote = None;
            }
            i += 1;
            continue;
        }
        if c == '\\' {
            i = (i + 2).min(chars.len());
            continue;
        }
        if c == '$' && matches!(chars.get(i + 1), Some('{' | '(')) {
            i = dollar_expansion_end(&chars, i)?;
            continue;
        }
        if quote == Some('"') {
            if c == '"' {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '{' => stack.push((i, Vec::new())),
            ',' => {
                if let Some((_, commas)) = stack.last_mut() {
                    commas.push(i);
                }
            }
            '}' => {
                if let Some((start, commas)) = stack.pop() {
                    let body = chars[start + 1..i].iter().collect::<String>();
                    let alternatives = if !commas.is_empty() {
                        let mut start = start + 1;
                        let mut alternatives = Vec::new();
                        for end in commas.into_iter().chain(std::iter::once(i)) {
                            alternatives.push(chars[start..end].iter().collect());
                            start = end + 1;
                        }
                        Some(alternatives)
                    } else {
                        brace_sequence(&body)?
                    };
                    if let Some(alternatives) = alternatives {
                        groups.push((start, i + 1, alternatives));
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok(groups.into_iter().min_by_key(|(start, _, _)| *start))
}
fn brace_words(raw: &str) -> Result<Vec<String>, FlintError> {
    let mut pending = vec![raw.to_string()];
    let mut finished = Vec::new();
    let mut bytes = raw.len();
    while let Some(word) = pending.pop() {
        if let Some((start, end, alternatives)) = first_brace_group(&word)? {
            let chars = word.chars().collect::<Vec<_>>();
            let prefix = chars[..start].iter().collect::<String>();
            let suffix = chars[end..].iter().collect::<String>();
            if pending
                .len()
                .saturating_add(finished.len())
                .saturating_add(alternatives.len())
                > MAX_BRACE_WORDS
            {
                return Err(FlintError::new(
                    ErrorCode::InvalidExpansion,
                    "brace expansion exceeds bounded word budget",
                ));
            }
            bytes = bytes.saturating_sub(word.len());
            for value in alternatives.into_iter().rev() {
                bytes = bytes
                    .saturating_add(prefix.len())
                    .saturating_add(value.len())
                    .saturating_add(suffix.len());
                if bytes > MAX_BRACE_BYTES {
                    return Err(FlintError::new(
                        ErrorCode::InvalidExpansion,
                        "brace expansion exceeds bounded byte budget",
                    ));
                }
                pending.push(format!("{prefix}{value}{suffix}"));
            }
        } else {
            finished.push(word);
        }
    }
    Ok(finished)
}

fn has_active_glob(value: &str, mask: &[bool]) -> bool {
    value.chars().enumerate().any(|(index, character)| {
        mask.get(index).copied().unwrap_or(false) && matches!(character, '*' | '?' | '[')
    })
}

fn validate_variable_name(name: &str) -> Result<(), FlintError> {
    let mut bytes = name.bytes();
    let valid_start = bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_');
    if valid_start && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') {
        Ok(())
    } else {
        Err(FlintError::new(
            ErrorCode::InvalidExpansion,
            "invalid variable name",
        ))
    }
}

/// Expand source-written nested substitutions before checked arithmetic.
/// Resolved text is never scanned again for shell syntax or commands.
async fn eval_arithmetic_source(
    expression: &str,
    env: &BTreeMap<String, String>,
    home: Option<&str>,
    status: &mut ExpansionStatus,
    substitute: &mut impl CommandSubstitution,
    depth: usize,
) -> Result<i64, FlintError> {
    if depth >= 128 {
        return Err(FlintError::new(
            ErrorCode::InvalidExpansion,
            "shell expansion nesting limit exceeded",
        ));
    }
    let active = substitute.option_flags().is_some();
    if !expression.contains("$(") && !(active && expression.contains('$')) {
        return Arithmetic::new(expression, env)
            .eval()
            .map_err(|message| FlintError::new(ErrorCode::ArithmeticError, message));
    }
    let chars: Vec<char> = expression.chars().collect();
    let mut expanded = String::with_capacity(expression.len());
    let mut i = 0;
    while i < chars.len() {
        if matches!(chars[i], '\'' | '"' | '\\') {
            // Quotes and escapes are outside the existing arithmetic grammar;
            // never reinterpret a quoted/escaped substitution as executable.
            return Err(FlintError::new(
                ErrorCode::InvalidExpansion,
                "invalid arithmetic expression",
            ));
        }
        if chars[i] == '$' && chars.get(i + 1) == Some(&'(') {
            let end = dollar_expansion_end(&chars, i)?;
            if chars.get(i + 2) == Some(&'(') {
                if chars.get(end - 2) != Some(&')') {
                    return Err(scan_error("arithmetic expansion requires ))", i));
                }
                let body: String = chars[i + 3..end - 2].iter().collect();
                let value = Box::pin(eval_arithmetic_source(
                    &body,
                    env,
                    home,
                    status,
                    substitute,
                    depth + 1,
                ))
                .await?;
                expanded.push_str(&value.to_string());
            } else {
                let body: String = chars[i + 2..end - 1].iter().collect();
                let SubstitutionResult {
                    stdout: output,
                    status: code,
                } = substitute.substitute(&body, env, status.current).await?;
                status.current = code;
                status.last_substitution = Some(code);
                expanded.push_str(output.trim_end_matches(['\r', '\n']));
            }
            i = end;
        } else if active && chars[i] == '$' {
            // Positional and named values enter the arithmetic evaluator as
            // operands only, never as another expansion or shell program.
            let (name, end) = if chars.get(i + 1) == Some(&'{') {
                let end = dollar_expansion_end(&chars, i)?;
                (chars[i + 2..end - 1].iter().collect::<String>(), end)
            } else {
                let mut end = i + 1;
                if chars
                    .get(end)
                    .is_some_and(|c| c.is_ascii_alphabetic() || *c == '_')
                {
                    while chars
                        .get(end)
                        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
                    {
                        end += 1;
                    }
                } else if end < chars.len() {
                    end += 1;
                }
                (chars[i + 1..end].iter().collect::<String>(), end)
            };
            let value = match name.as_str() {
                "#" => substitute.positional().len().to_string(),
                "?" => status.current.to_string(),
                _ if crate::compound::shell_identifier(&name) => {
                    named_parameter(env, &name, substitute.nounset())?.to_owned()
                }
                _ => {
                    let index = name
                        .parse::<usize>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| {
                            FlintError::new(
                                ErrorCode::InvalidExpansion,
                                "expected arithmetic parameter",
                            )
                        })?;
                    match substitute.positional().get(index - 1) {
                        Some(value) => value.clone(),
                        None if substitute.nounset() => return Err(unbound(&name)),
                        None => String::new(),
                    }
                }
            };
            expanded.push_str(&value);
            i = end;
        } else {
            expanded.push(chars[i]);
            i += 1;
        }
    }
    Arithmetic::new(&expanded, env)
        .eval()
        .map_err(|message| FlintError::new(ErrorCode::ArithmeticError, message))
}

fn unbound(name: &str) -> FlintError {
    FlintError::new(
        ErrorCode::InvalidExpansion,
        format!("{name}: unbound variable"),
    )
    .construct("unbound_variable")
    .with_shell_exit_code(127)
}

fn named_parameter<'a>(
    env: &'a BTreeMap<String, String>,
    name: &str,
    nounset: bool,
) -> Result<&'a str, FlintError> {
    match env.get(name) {
        Some(value) => Ok(value),
        None if nounset => Err(unbound(name)),
        None => Ok(""),
    }
}

fn positional_fields(out: &mut Vec<MarkedChar>, args: &[String], quoted: bool) {
    for (n, arg) in args.iter().enumerate() {
        if n != 0 {
            out.push(MarkedChar {
                argument_boundary: true,
                ..MarkedChar::empty()
            });
        }
        push_expansion(out, arg, quoted);
    }
}

fn special_parameter(
    name: char,
    status: i32,
    context: &impl CommandSubstitution,
    env: &BTreeMap<String, String>,
) -> Result<Option<String>, FlintError> {
    let refuse = |what: &str| {
        Err(FlintError::new(
            ErrorCode::UnsupportedConstruct,
            format!("special parameter ${name} ({what}); Flint does not model it"),
        ))
    };
    Ok(match name {
        // The exit status of the most recent foreground pipeline.
        '?' => Some(status.to_string()),
        '#' => Some(context.positional().len().to_string()),
        '*' => Some(
            context.positional().join(
                &env.get("IFS")
                    .map_or_else(|| " ".into(), |ifs| ifs.chars().take(1).collect::<String>()),
            ),
        ),
        '0' if context.option_flags().is_some() => Some("flint".into()),
        '0' => return refuse("the shell's own name"),
        digit if digit.is_ascii_digit() => {
            match context.positional().get(digit as usize - '1' as usize) {
                Some(value) => Some(value.clone()),
                None if context.nounset() => return Err(unbound(&digit.to_string())),
                None => Some(String::new()),
            }
        }
        // A process identity Flint does not have. The host PID belongs to a
        // different process than the shell being emulated, and is not
        // reproducible either.
        '$' => return refuse("shell process id"),
        // Job control: Flint has no background jobs to report.
        '!' => return refuse("last background job id"),
        '-' => match context.option_flags() {
            Some(flags) => Some(flags),
            None => return refuse("shell option flags"),
        },
        _ => None,
    })
}

pub(crate) fn ansi_c_quote_error(start: usize) -> FlintError {
    FlintError::new(
        ErrorCode::UnsupportedConstruct,
        "ANSI-C quoted strings are not supported",
    )
    .construct("ANSI-C quoted strings")
    .at(Span {
        start,
        end: start + 2,
    })
}
struct Arithmetic<'a> {
    input: &'a [u8],
    pos: usize,
    variables: &'a BTreeMap<String, String>,
}
impl<'a> Arithmetic<'a> {
    fn new(input: &'a str, variables: &'a BTreeMap<String, String>) -> Self {
        Self {
            input: input.as_bytes(),
            pos: 0,
            variables,
        }
    }
    fn eval(mut self) -> Result<i64, String> {
        let v = self.expr()?;
        self.ws();
        if self.pos == self.input.len() {
            Ok(v)
        } else {
            Err("invalid arithmetic expression".into())
        }
    }
    fn ws(&mut self) {
        while self.pos < self.input.len() && self.input[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn expr(&mut self) -> Result<i64, String> {
        let mut v = self.term()?;
        loop {
            self.ws();
            if self.take(b'+') {
                v = v.checked_add(self.term()?).ok_or("arithmetic overflow")?;
            } else if self.take(b'-') {
                v = v.checked_sub(self.term()?).ok_or("arithmetic overflow")?;
            } else {
                return Ok(v);
            }
        }
    }
    fn term(&mut self) -> Result<i64, String> {
        let mut v = self.factor()?;
        loop {
            self.ws();
            if self.take(b'*') {
                v = v.checked_mul(self.factor()?).ok_or("arithmetic overflow")?;
            } else if self.take(b'/') {
                let d = self.factor()?;
                if d == 0 {
                    return Err("division by zero".into());
                }
                v = v.checked_div(d).ok_or("arithmetic overflow")?;
            } else if self.take(b'%') {
                let d = self.factor()?;
                if d == 0 {
                    return Err("division by zero".into());
                }
                v = v.checked_rem(d).ok_or("arithmetic overflow")?;
            } else {
                return Ok(v);
            }
        }
    }
    fn factor(&mut self) -> Result<i64, String> {
        self.ws();
        if self.take(b'+') {
            return self.factor();
        }
        if self.take(b'-') {
            return self
                .factor()?
                .checked_neg()
                .ok_or("arithmetic overflow".into());
        }
        if self.take(b'(') {
            let v = self.expr()?;
            self.ws();
            if !self.take(b')') {
                return Err("missing closing parenthesis".into());
            }
            return Ok(v);
        }
        let start = self.pos;
        while self.pos < self.input.len() && self.input[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if start != self.pos {
            return std::str::from_utf8(&self.input[start..self.pos])
                .unwrap()
                .parse()
                .map_err(|_| "arithmetic overflow".into());
        }
        if self
            .input
            .get(self.pos)
            .is_some_and(|byte| byte.is_ascii_alphabetic() || *byte == b'_')
        {
            let start = self.pos;
            self.pos += 1;
            while self
                .input
                .get(self.pos)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            {
                self.pos += 1;
            }
            let name = std::str::from_utf8(&self.input[start..self.pos]).unwrap();
            return self
                .variables
                .get(name)
                .and_then(|value| value.parse::<i64>().ok())
                .ok_or_else(|| format!("unsupported arithmetic expression: {name}"));
        }
        Err("expected integer".into())
    }
    fn take(&mut self, c: u8) -> bool {
        if self.pos < self.input.len() && self.input[self.pos] == c {
            self.pos += 1;
            true
        } else {
            false
        }
    }
}
