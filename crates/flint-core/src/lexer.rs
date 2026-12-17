use crate::ast::Span;
use crate::error::{ErrorCode, FlintError};
use crate::expand::{ansi_c_quote_error, dollar_expansion_end_bytes};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    Word(String),
    Pipe,
    AndAnd,
    OrOr,
    Semicolon,
    Newline,
    LParen,
    RParen,
    DoubleSemi,
    Redirect { fd: Option<u32>, op: RedirectToken },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectToken {
    HereDoc,
    HereDocTabs,
    HereLiteral,
    HereString,
    Read,
    Write,
    Append,
    WriteBoth,
    DuplicateInput,
    DuplicateOutput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub fn lex(source: &str) -> Result<Vec<Token>, FlintError> {
    lex_tracking_bodies(source, &mut Vec::new(), false)
}

pub(crate) fn lex_tracking_bodies(
    source: &str,
    bodies: &mut Vec<Span>,
    agent: bool,
) -> Result<Vec<Token>, FlintError> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut pending: Vec<(usize, bool)> = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b' ' | b'\t' | b'\r' => i += 1,
            b'\n' => {
                tokens.push(Token {
                    kind: TokenKind::Newline,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
                for (at, strip_tabs) in pending.drain(..) {
                    let raw = match &tokens[at + 1].kind {
                        TokenKind::Word(raw) => raw,
                        _ => unreachable!("lexer queued an invalid here-document"),
                    };
                    let body =
                        crate::heredoc::read_body(source, i, raw, strip_tabs).map_err(|msg| {
                            FlintError::new(ErrorCode::ParseError, msg)
                                .at(tokens[at].span.clone())
                                .construct("here-document")
                        })?;
                    if let TokenKind::Redirect { op, .. } = &mut tokens[at].kind {
                        *op = if body.literal {
                            RedirectToken::HereLiteral
                        } else {
                            RedirectToken::HereDoc
                        };
                    }
                    tokens[at + 1].kind = TokenKind::Word(body.text);
                    // The parser uses physical body coordinates for diagnostics,
                    // not the delimiter token that introduced the redirection.
                    tokens[at + 1].span = Span {
                        start: i,
                        end: body.end,
                    };
                    bodies.push(Span {
                        start: i,
                        end: body.end,
                    });
                    i = body.end;
                }
            }
            b'#' if i == 0
                || matches!(
                    bytes[i - 1],
                    b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b'&' | b'<' | b'>'
                ) =>
            {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'|' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                    tokens.push(Token {
                        kind: TokenKind::OrOr,
                        span: Span {
                            start: i,
                            end: i + 2,
                        },
                    });
                    i += 2;
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Pipe,
                        span: Span {
                            start: i,
                            end: i + 1,
                        },
                    });
                    i += 1;
                }
            }
            b'&' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                    if bytes.get(i + 2) == Some(&b'(') {
                        return Err(process_substitution(i, i + 3));
                    }
                    tokens.push(Token {
                        kind: TokenKind::Redirect {
                            fd: None,
                            op: RedirectToken::WriteBoth,
                        },
                        span: Span {
                            start: i,
                            end: i + 2,
                        },
                    });
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'&' {
                    tokens.push(Token {
                        kind: TokenKind::AndAnd,
                        span: Span {
                            start: i,
                            end: i + 2,
                        },
                    });
                    i += 2;
                } else {
                    return Err(FlintError::new(
                        ErrorCode::UnsupportedConstruct,
                        "background execution is not supported",
                    )
                    .at(Span {
                        start: i,
                        end: i + 1,
                    })
                    .construct("background"));
                }
            }
            b'(' | b')' if agent => {
                let kind = if bytes[i] == b'(' {
                    TokenKind::LParen
                } else {
                    TokenKind::RParen
                };
                tokens.push(Token {
                    kind,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
            }
            b';' if agent && bytes.get(i + 1) == Some(&b';') => {
                tokens.push(Token {
                    kind: TokenKind::DoubleSemi,
                    span: Span {
                        start: i,
                        end: i + 2,
                    },
                });
                i += 2;
            }
            b';' => {
                tokens.push(Token {
                    kind: TokenKind::Semicolon,
                    span: Span {
                        start: i,
                        end: i + 1,
                    },
                });
                i += 1;
            }
            b'<' | b'>' | b'0'..=b'9' => {
                if let Some(token) = redirect_at(source, i, agent)? {
                    i = token.span.end;
                    let here = match token.kind {
                        TokenKind::Redirect {
                            op: RedirectToken::HereDoc,
                            ..
                        } => Some(false),
                        TokenKind::Redirect {
                            op: RedirectToken::HereDocTabs,
                            ..
                        } => Some(true),
                        _ => None,
                    };
                    tokens.push(token);
                    if let Some(strip) = here {
                        pending.push((tokens.len() - 1, strip));
                        while matches!(bytes.get(i), Some(b' ' | b'\t' | b'\r')) {
                            i += 1;
                        }
                        if i == bytes.len() || bytes[i] == b'#' {
                            return Err(FlintError::new(
                                ErrorCode::ParseError,
                                "missing here-document delimiter",
                            )
                            .at(tokens.last().unwrap().span.clone())
                            .construct("here-document"));
                        }
                        lex_word(source, &mut i, &mut tokens, agent)?;
                    }
                } else {
                    lex_word(source, &mut i, &mut tokens, agent)?;
                }
            }
            _ => lex_word(source, &mut i, &mut tokens, agent)?,
        }
    }
    if let Some((at, _)) = pending.first() {
        return Err(
            FlintError::new(ErrorCode::ParseError, "missing here-document body")
                .at(tokens[*at].span.clone())
                .construct("here-document"),
        );
    }
    Ok(tokens)
}

fn redirect_at(source: &str, start: usize, agent: bool) -> Result<Option<Token>, FlintError> {
    let b = source.as_bytes();
    let mut i = start;
    let fd_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i >= b.len() || !matches!(b[i], b'<' | b'>') {
        return Ok(None);
    }
    if b.get(i + 1) == Some(&b'(') {
        return Err(process_substitution(i, i + 2));
    }
    let fd = if i > fd_start {
        Some(
            source[fd_start..i]
                .parse::<u32>()
                .map_err(|_| FlintError::new(ErrorCode::ParseError, "invalid descriptor"))?,
        )
    } else {
        None
    };
    let op = match b[i] {
        b'<' if agent && b.get(i + 1) == Some(&b'<') => {
            i += 2;
            match b.get(i) {
                Some(b'<') => {
                    i += 1;
                    RedirectToken::HereString
                }
                Some(b'-') => {
                    i += 1;
                    RedirectToken::HereDocTabs
                }
                _ => RedirectToken::HereDoc,
            }
        }
        b'<' if i + 1 < b.len() && b[i + 1] == b'&' => {
            i += 2;
            RedirectToken::DuplicateInput
        }
        b'>' if i + 1 < b.len() && b[i + 1] == b'&' => {
            i += 2;
            RedirectToken::DuplicateOutput
        }
        b'>' if i + 1 < b.len() && b[i + 1] == b'>' => {
            i += 2;
            RedirectToken::Append
        }
        b'<' => {
            i += 1;
            RedirectToken::Read
        }
        b'>' => {
            i += 1;
            RedirectToken::Write
        }
        _ => unreachable!(),
    };
    Ok(Some(Token {
        kind: TokenKind::Redirect { fd, op },
        span: Span { start, end: i },
    }))
}

fn process_substitution(start: usize, end: usize) -> FlintError {
    FlintError::new(
        ErrorCode::UnsupportedConstruct,
        "process substitution is not supported",
    )
    .at(Span { start, end })
    .construct("process_substitution")
}

fn lex_word(
    source: &str,
    i: &mut usize,
    tokens: &mut Vec<Token>,
    agent: bool,
) -> Result<(), FlintError> {
    let b = source.as_bytes();
    let start = *i;
    let windows_drive_word = b.len() >= start + 3
        && b[start].is_ascii_alphabetic()
        && b[start + 1] == b':'
        && b[start + 2] == b'\\';
    let mut single = false;
    let mut double = false;
    // A `$( ... )` body stays ONE word token no matter what it contains:
    // spaces, pipes, `&&`, `;`. Otherwise `echo $(printf x | tr x y)` would
    // lex as a pipeline of the outer command and the substitution could never
    // carry an inner one. `(` depth is counted from the opening `$(`.
    let mut has = false;
    while *i < b.len() {
        let c = b[*i];
        if single {
            if c == b'\'' {
                single = false;
            }
            *i += 1;
            has = true;
            continue;
        }
        if c == b'$' {
            if !double && b.get(*i + 1) == Some(&b'\'') {
                if !agent {
                    return Err(ansi_c_quote_error(*i));
                }
                let chars: Vec<char> = source[*i..].chars().collect();
                let (_, length) = crate::ansi::ansi(&chars, 0)
                    .map_err(|msg| FlintError::new(ErrorCode::ParseError, msg))?;
                *i += chars
                    .iter()
                    .take(length)
                    .map(|ch| ch.len_utf8())
                    .sum::<usize>();
                has = true;
                continue;
            }
            if matches!(b.get(*i + 1), Some(b'{' | b'(')) {
                *i = dollar_expansion_end_bytes(source, *i)?;
                has = true;
                continue;
            }
        }
        if double {
            if c == b'"' {
                double = false;
                *i += 1;
                has = true;
                continue;
            }
            if c == b'\\'
                && b.get(*i + 1)
                    .copied()
                    .is_some_and(double_quoted_backslash_consumes)
            {
                *i += 2;
                has = true;
                continue;
            }
            *i += 1;
            has = true;
            continue;
        }
        match c {
            b'\'' => {
                single = true;
                *i += 1;
                has = true;
            }
            b'"' => {
                double = true;
                *i += 1;
                has = true;
            }
            b'\\' => {
                if windows_drive_word {
                    *i += 1;
                } else if b.get(*i + 1).is_some() {
                    *i += 2;
                } else {
                    *i += 1;
                }
                has = true;
            }
            b' ' | b'\t' | b'\r' | b'\n' | b'|' | b'&' | b';' | b'<' | b'>' => break,
            b'(' | b')' if agent => break,
            _ => {
                *i += 1;
                has = true;
            }
        }
    }
    if single || double {
        return Err(FlintError::new(ErrorCode::ParseError, "unterminated quote")
            .at(Span { start, end: *i }));
    }
    if !has {
        return Err(
            FlintError::new(ErrorCode::ParseError, "unexpected token").at(Span {
                start,
                end: start + 1,
            }),
        );
    }
    tokens.push(Token {
        kind: TokenKind::Word(source[start..*i].to_string()),
        span: Span { start, end: *i },
    });
    Ok(())
}

pub(crate) fn double_quoted_backslash_consumes(next: u8) -> bool {
    matches!(next, b'"' | b'\\' | b'$' | b'`' | b'\n')
}
