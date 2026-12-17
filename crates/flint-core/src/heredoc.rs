//! Physical here-document handling, intentionally independent of host IO.
//! The lexer queues redirections until newline and consumes their bodies in order.
pub struct HereBody {
    pub text: String,
    pub literal: bool,
    pub end: usize,
}

fn delimiter(raw: &str) -> Result<(String, bool), String> {
    let mut chars = raw.chars().peekable();
    let mut quote = None;
    let mut literal = false;
    let mut result = String::new();
    while let Some(c) = chars.next() {
        if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            literal = true;
            quote = Some(c);
        } else if c == '\\'
            && quote != Some('\'')
            && (quote.is_none() || matches!(chars.peek(), Some('$' | '\\' | '"' | '\u{60}' | '\n')))
        {
            let escaped = chars.next().ok_or("missing escaped delimiter character")?;
            if escaped != '\n' {
                literal = true;
                result.push(escaped);
            }
        } else {
            result.push(c);
        }
    }
    if quote.is_some() {
        return Err("unterminated here-document delimiter".into());
    }
    Ok((result, literal))
}

pub fn read_body(
    source: &str,
    start: usize,
    raw_delimiter: &str,
    strip_tabs: bool,
) -> Result<HereBody, String> {
    let (terminator, literal) = delimiter(raw_delimiter)?;
    let mut text = String::new();
    let mut end = start;
    let mut logical = String::new();
    while end < source.len() {
        let rest = &source[end..];
        let width = rest.find('\n').map_or(rest.len(), |i| i + 1);
        let raw = &rest[..width];
        end += width;
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !literal
            && raw.ends_with('\n')
            && line.bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
        {
            logical.push_str(&line[..line.len() - 1]);
            continue;
        }
        logical.push_str(line);
        let content = if strip_tabs {
            logical.trim_start_matches('\t')
        } else {
            &logical
        };
        if content == terminator {
            return Ok(HereBody { text, literal, end });
        }
        text.push_str(content);
        text.push('\n');
        logical.clear();
    }
    Err("unterminated here-document".into())
}

/// Build a scalar expansion word, NOT a command. Ordinary quotes in unquoted
/// here-data are literal. Preserve nested expression source for the host's own
/// substitution parser; quotes inside it still have shell meaning.
pub fn prepare_body<E>(
    body: &str,
    end_of_expansion: impl Fn(&str, usize) -> Result<usize, E>,
) -> Result<String, E> {
    let mut word = String::from("\"");
    let mut i = 0;
    while i < body.len() {
        let c = body.as_bytes()[i];
        match c {
            b'$' if matches!(body.as_bytes().get(i + 1), Some(b'(' | b'{')) => {
                let end = end_of_expansion(body, i)?;
                word.push_str(&body[i..end]);
                i = end;
            }
            b'\\' if matches!(body.as_bytes().get(i + 1), Some(b'\\' | b'$' | 96)) => {
                word.push_str(&body[i..i + 2]);
                i += 2;
            }
            b'\\' | b'"' => {
                word.push('\\');
                word.push(c as char);
                i += 1;
            }
            _ => {
                let ch = body[i..].chars().next().expect("UTF-8 character boundary");
                word.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    word.push('"');
    Ok(word)
}
