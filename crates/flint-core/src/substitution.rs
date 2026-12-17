//! Match a dollar expansion using either caller's byte or character indices.
//! In a command context a comment, a physical here-document body and a case
//! pattern's closing parenthesis are not command-substitution terminators.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Word,
    In,
    Pattern,
    Body,
}

pub fn scan(
    len: usize,
    start: usize,
    depth: usize,
    get: impl Fn(usize) -> Option<char> + Copy,
) -> Result<usize, &'static str> {
    if depth >= 128 {
        return Err("shell expansion nesting limit exceeded");
    }
    let open = get(start + 1).ok_or("incomplete expansion")?;
    let close = if open == '{' { '}' } else { ')' };
    let command = open == '(' && get(start + 2) != Some('(');
    let mut nesting = 1usize;
    let mut quote = None;
    let mut i = start + 2;
    let mut cases = Vec::<Case>::new();
    let mut pending = Vec::<(String, bool)>::new();
    let mut head = true;
    let mut boundary = true;
    let separator =
        |c: char| c.is_ascii_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '<' | '>');
    while let Some(ch) = get(i) {
        let next = get(i + 1);
        if quote == Some('\'') {
            if ch == '\'' {
                quote = None;
            }
            i += 1;
            continue;
        }
        if command && quote.is_none() {
            if ch == '#' && boundary {
                while i < len && get(i) != Some('\n') {
                    i += 1;
                }
                continue;
            }
            if ch == '\n' {
                i += 1;
                boundary = true;
                head = true;
                if !pending.is_empty() {
                    let raw: String = (i..len).filter_map(get).collect();
                    let mut end = 0;
                    for (delimiter, strip) in pending.drain(..) {
                        end = super::heredoc::read_body(&raw, end, &delimiter, strip)
                            .map_err(|_| "unterminated here-document")?
                            .end;
                    }
                    i += raw[..end].chars().count();
                }
                continue;
            }
            if ch == '<' && next == Some('<') {
                if get(i + 2) == Some('<') {
                    i += 3;
                    boundary = true;
                    continue;
                }
                let strip = get(i + 2) == Some('-');
                i += if strip { 3 } else { 2 };
                while matches!(get(i), Some(' ' | '\t')) {
                    i += 1;
                }
                let mut delimiter = String::new();
                let mut q = None;
                while let Some(c) = get(i) {
                    if q.is_none() && separator(c) {
                        break;
                    }
                    delimiter.push(c);
                    i += 1;
                    if c == '\\' && q != Some('\'') {
                        if let Some(c) = get(i) {
                            delimiter.push(c);
                            i += 1;
                        }
                    } else if q == Some(c) {
                        q = None;
                    } else if q.is_none() && matches!(c, '\'' | '"') {
                        q = Some(c);
                    }
                }
                if delimiter.is_empty() {
                    return Err("missing here-document delimiter");
                }
                pending.push((delimiter, strip));
                boundary = false;
                continue;
            }
            if boundary && !separator(ch) {
                let mut end = i;
                while get(end).is_some_and(|c| c.is_ascii_alphabetic()) {
                    end += 1;
                }
                let word = if get(end).is_none_or(separator) {
                    (i..end).filter_map(get).collect::<String>()
                } else {
                    String::new()
                };
                match cases.last().copied() {
                    Some(Case::Word) => {
                        *cases.last_mut().unwrap() = Case::In;
                        head = false;
                    }
                    Some(Case::In) if word == "in" => {
                        *cases.last_mut().unwrap() = Case::Pattern;
                        head = false;
                    }
                    Some(Case::Pattern) if word == "esac" => {
                        cases.pop();
                        head = false;
                    }
                    Some(Case::Body) if head && word == "esac" => {
                        cases.pop();
                        head = false;
                    }
                    _ if head && word == "case" => {
                        cases.push(Case::Word);
                        head = false;
                    }
                    _ => {
                        head = head
                            && matches!(
                                word.as_str(),
                                "then" | "if" | "while" | "until" | "do" | "elif" | "else"
                            )
                    }
                }
            }
            boundary = separator(ch);
            if ch == ';' && next == Some(';') && cases.last() == Some(&Case::Body) {
                *cases.last_mut().unwrap() = Case::Pattern;
                i += 2;
                head = false;
                continue;
            }
            if matches!(ch, ';' | '|' | '&' | '(') {
                head = true;
            }
            if cases.last() == Some(&Case::Pattern) {
                if ch == '(' {
                    i += 1;
                    continue;
                }
                if ch == ')' {
                    *cases.last_mut().unwrap() = Case::Body;
                    i += 1;
                    head = true;
                    continue;
                }
            }
        }
        if ch == '\\' {
            i = (i + 2).min(len);
            continue;
        }
        if ch == '$' && quote.is_none() && next == Some('\'') {
            i += 2;
            while let Some(c) = get(i) {
                if c == '\'' {
                    break;
                }
                i += if c == '\\' { 2 } else { 1 };
            }
            if i >= len {
                return Err("unterminated ANSI-C quote");
            }
            i += 1;
            continue;
        }
        if ch == '$' && matches!(next, Some('{' | '(')) {
            i = scan(len, i, depth + 1, get)?;
            continue;
        }
        if ch == '`' {
            i += 1;
            while let Some(c) = get(i) {
                if c == '`' {
                    break;
                }
                i += if c == '\\' { 2 } else { 1 };
            }
            if i >= len {
                return Err("unterminated backtick");
            }
            i += 1;
            continue;
        }
        if quote == Some('"') {
            if ch == '"' {
                quote = None;
            }
            i += 1;
            continue;
        }
        if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if ch == open && open == '(' {
            nesting += 1;
        } else if ch == close {
            nesting -= 1;
            if nesting == 0 {
                return Ok(i + 1);
            }
        }
        i += 1;
    }
    Err("unterminated substitution")
}
