use crate::ast::Word;
use crate::error::{ErrorCode, FlintError};
use crate::lexer::{double_quoted_backslash_consumes, unquoted_backslash_consumes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub struct ExpansionContext<'a> {
    pub variables: &'a BTreeMap<String, String>,
    pub home: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExpandedWord {
    pub fields: Vec<String>,
    pub requests_glob: bool,
}

pub fn expand_word(
    word: &Word,
    context: &ExpansionContext<'_>,
) -> Result<ExpandedWord, FlintError> {
    let raw = word.raw.as_str();
    let mut out = String::new();
    let mut i = 0;
    let b = raw.as_bytes();
    let mut quote: Option<u8> = None;
    let mut glob = false;
    let mut split = false;
    while i < b.len() {
        match b[i] {
            b'\'' if quote == Some(b'\'') => {
                quote = None;
                i += 1;
            }
            b'\'' if quote.is_none() => {
                quote = Some(b'\'');
                i += 1;
            }
            b'"' if quote == Some(b'"') => {
                quote = None;
                i += 1;
            }
            b'"' if quote.is_none() => {
                quote = Some(b'"');
                i += 1;
            }
            b'\\'
                if quote == Some(b'"')
                    && b.get(i + 1)
                        .copied()
                        .is_some_and(double_quoted_backslash_consumes) =>
            {
                out.push(b[i + 1] as char);
                i += 2;
            }
            b'\\'
                if quote.is_none()
                    && b.get(i + 1)
                        .copied()
                        .is_some_and(unquoted_backslash_consumes) =>
            {
                out.push(b[i + 1] as char);
                i += 2;
            }
            b'\\' => {
                out.push('\\');
                i += 1;
            }
            b'~' if i == 0 && quote.is_none() => {
                out.push_str(context.home.unwrap_or("~"));
                i += 1;
            }
            b'*' | b'?' | b'[' if quote.is_none() => {
                glob = true;
                out.push(b[i] as char);
                i += 1;
            }
            b'$' => {
                let (value, consumed) = variable_or_arithmetic(raw, i, context)?;
                if quote.is_none() {
                    split = true;
                }
                out.push_str(&value);
                i += consumed;
            }
            c => {
                out.push(c as char);
                i += 1;
            }
        }
    }
    if quote.is_some() {
        return Err(
            FlintError::new(ErrorCode::InvalidExpansion, "unterminated quote")
                .at(word.span.clone()),
        );
    }
    let fields = if split {
        out.split_ascii_whitespace()
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>()
    } else {
        vec![out]
    };
    Ok(ExpandedWord {
        fields: if fields.is_empty() {
            vec![String::new()]
        } else {
            fields
        },
        requests_glob: glob,
    })
}

fn variable_or_arithmetic(
    raw: &str,
    start: usize,
    context: &ExpansionContext<'_>,
) -> Result<(String, usize), FlintError> {
    let b = raw.as_bytes();
    if raw[start..].starts_with("$((") {
        let end = raw[start + 3..].find("))").ok_or_else(|| {
            FlintError::new(
                ErrorCode::InvalidExpansion,
                "unterminated arithmetic expansion",
            )
        })? + start
            + 3;
        let value = Arithmetic::new(&raw[start + 3..end])
            .eval()
            .map_err(|m| FlintError::new(ErrorCode::ArithmeticError, m))?;
        return Ok((value.to_string(), end + 2 - start));
    }
    if start + 1 >= b.len() {
        return Ok(("$".into(), 1));
    }
    if b[start + 1] == b'{' {
        let close = raw[start + 2..].find('}').ok_or_else(|| {
            FlintError::new(
                ErrorCode::InvalidExpansion,
                "unterminated parameter expansion",
            )
        })? + start
            + 2;
        let body = &raw[start + 2..close];
        let (name, default, assign) = if let Some((n, d)) = body.split_once(":-") {
            (n, Some(d), false)
        } else if let Some((n, d)) = body.split_once(":=") {
            (n, Some(d), true)
        } else {
            (body, None, false)
        };
        validate_name(name)?;
        let current = context.variables.get(name).cloned().unwrap_or_default();
        let value = if current.is_empty() {
            default.unwrap_or("").to_string()
        } else {
            current
        };
        let _ = assign;
        return Ok((value, close + 1 - start));
    }
    let mut end = start + 1;
    while end < b.len() && (b[end].is_ascii_alphanumeric() || b[end] == b'_') {
        end += 1;
    }
    if end == start + 1 {
        return Ok(("$".into(), 1));
    }
    let name = &raw[start + 1..end];
    validate_name(name)?;
    Ok((
        context.variables.get(name).cloned().unwrap_or_default(),
        end - start,
    ))
}

fn validate_name(name: &str) -> Result<(), FlintError> {
    if name.is_empty()
        || name.as_bytes()[0].is_ascii_digit()
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        Err(FlintError::new(
            ErrorCode::InvalidExpansion,
            "invalid variable name",
        ))
    } else {
        Ok(())
    }
}

struct Arithmetic<'a> {
    input: &'a [u8],
    pos: usize,
}
impl<'a> Arithmetic<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input: input.as_bytes(),
            pos: 0,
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
        if start == self.pos {
            return Err("expected integer".into());
        }
        std::str::from_utf8(&self.input[start..self.pos])
            .unwrap()
            .parse()
            .map_err(|_| "arithmetic overflow".into())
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
