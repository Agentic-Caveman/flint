use crate::ast::*;
use crate::error::{ErrorCode, FlintError};
use crate::lexer::{lex, RedirectToken, Token, TokenKind};
use crate::lexer::{double_quoted_backslash_consumes, unquoted_backslash_consumes};
use crate::steer::Steer;

pub fn parse(source: &str) -> Result<Script, FlintError> {
    Parser {
        source,
        tokens: lex(source)?,
        pos: 0,
        next_id: 1,
    }
    .parse_script()
}

pub fn check(source: &str) -> Result<Script, FlintError> {
    let script = parse(source)?;
    validate_foundation(&script)?;
    Ok(script)
}

pub fn validate_foundation(script: &Script) -> Result<(), FlintError> {
    for list in &script.lists {
        for pipeline in
            std::iter::once(&list.first).chain(list.rest.iter().map(|(_, pipeline)| pipeline))
        {
            for command in &pipeline.commands {
                for word in command.words.iter().chain(
                    command
                        .redirections
                        .iter()
                        .map(|redirection| &redirection.target),
                ) {
                    if let Some((start, end)) = backtick_substitution(&word.raw) {
                        return Err(FlintError::new(
                            ErrorCode::UnsupportedConstruct,
                            "backtick command substitution is outside foundation-1; use $(...)",
                        )
                        .at(Span {
                            start: word.span.start + start,
                            end: word.span.start + end,
                        })
                        .construct("command_substitution")
                        .with_steer(Steer::new("rewrite_syntax")));
                    }
                }
            }
        }
    }
    Ok(())
}

/// `$(...)` is language: the lexer, expander, and runtime execute it. A
/// backtick has no such path in this implementation, so it is refused at check
/// time instead of silently running as literal text.
fn backtick_substitution(raw: &str) -> Option<(usize, usize)> {
    let bytes = raw.as_bytes();
    let mut index = 0;
    let mut single = false;
    let mut double = false;
    while index < bytes.len() {
        match bytes[index] {
            b'\\'
                if !single
                    && bytes.get(index + 1).copied().is_some_and(|next| {
                        if double {
                            double_quoted_backslash_consumes(next)
                        } else {
                            unquoted_backslash_consumes(next)
                        }
                    }) =>
            {
                index = (index + 2).min(bytes.len());
                continue;
            }
            b'\'' if !double => single = !single,
            b'"' if !single => double = !double,
            b'`' if !single => return Some((index, index + 1)),
            _ => {}
        }
        index += 1;
    }
    None
}

struct Parser<'a> {
    source: &'a str,
    tokens: Vec<Token>,
    pos: usize,
    next_id: NodeId,
}

impl<'a> Parser<'a> {
    fn id(&mut self) -> NodeId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn parse_script(mut self) -> Result<Script, FlintError> {
        let id = self.id();
        let mut lists = Vec::new();
        while self.pos < self.tokens.len() {
            while self.consume_separator() {}
            if self.pos >= self.tokens.len() {
                break;
            }
            lists.push(self.parse_and_or()?);
            if self.pos < self.tokens.len()
                && !matches!(
                    &self.tokens[self.pos].kind,
                    TokenKind::Semicolon | TokenKind::Newline
                )
            {
                return Err(self.error_here("expected list separator", "list"));
            }
        }
        Ok(Script {
            id,
            lists,
            span: Span {
                start: 0,
                end: self.source.len(),
            },
        })
    }

    fn consume_separator(&mut self) -> bool {
        if self.pos < self.tokens.len()
            && matches!(
                &self.tokens[self.pos].kind,
                TokenKind::Semicolon | TokenKind::Newline
            )
        {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_and_or(&mut self) -> Result<AndOrList, FlintError> {
        let id = self.id();
        let first = self.parse_pipeline()?;
        let start = first.span.start;
        let mut rest = Vec::new();
        while self.pos < self.tokens.len() {
            let op = match &self.tokens[self.pos].kind {
                TokenKind::AndAnd => AndOrOp::And,
                TokenKind::OrOr => AndOrOp::Or,
                _ => break,
            };
            self.pos += 1;
            rest.push((op, self.parse_pipeline()?));
        }
        let end = rest
            .last()
            .map(|(_, p)| p.span.end)
            .unwrap_or(first.span.end);
        Ok(AndOrList {
            id,
            first,
            rest,
            span: Span { start, end },
        })
    }

    fn parse_pipeline(&mut self) -> Result<Pipeline, FlintError> {
        let negated = matches!(
            self.tokens.get(self.pos).map(|token| &token.kind),
            Some(TokenKind::Word(word)) if word == "!"
        );
        if negated {
            self.pos += 1;
        }
        let id = self.id();
        let first = self.parse_command()?;
        let start = first.span.start;
        let mut commands = vec![first];
        while self.pos < self.tokens.len() && matches!(&self.tokens[self.pos].kind, TokenKind::Pipe)
        {
            self.pos += 1;
            commands.push(self.parse_command()?);
        }
        let end = commands.last().map(|c| c.span.end).unwrap_or(start);
        Ok(Pipeline {
            id,
            negated,
            commands,
            span: Span { start, end },
        })
    }

    fn parse_command(&mut self) -> Result<SimpleCommand, FlintError> {
        let id = self.id();
        let start = self
            .tokens
            .get(self.pos)
            .map(|t| t.span.start)
            .unwrap_or(self.source.len());
        let mut words = Vec::new();
        let mut redirections = Vec::new();
        while self.pos < self.tokens.len() {
            let token = self.tokens[self.pos].clone();
            match token.kind.clone() {
                TokenKind::Word(raw) => {
                    self.pos += 1;
                    words.push(Word {
                        raw,
                        span: token.span,
                    });
                }
                TokenKind::Redirect { fd, op } => {
                    self.pos += 1;
                    let target = match self.tokens.get(self.pos).cloned() {
                        Some(Token {
                            kind: TokenKind::Word(raw),
                            span,
                        }) => {
                            self.pos += 1;
                            Word { raw, span }
                        }
                        _ => {
                            return Err(
                                self.error_here("redirection requires a target", "redirection")
                            )
                        }
                    };
                    if matches!(
                        op,
                        RedirectToken::DuplicateInput | RedirectToken::DuplicateOutput
                    ) {
                        let fd = fd.unwrap_or(match op {
                            RedirectToken::DuplicateInput => 0,
                            RedirectToken::DuplicateOutput => 1,
                            _ => unreachable!(),
                        });
                        let valid = match op {
                            RedirectToken::DuplicateInput => {
                                fd == 0 && matches!(target.raw.as_str(), "0" | "-")
                            }
                            RedirectToken::DuplicateOutput => {
                                matches!(fd, 1 | 2)
                                    && matches!(target.raw.as_str(), "1" | "2" | "-")
                            }
                            _ => unreachable!(),
                        };
                        if !valid {
                            return Err(
                                FlintError::new(
                                    ErrorCode::UnsupportedConstruct,
                                    "descriptor duplication outside Flint's 0/1/2 subset",
                                )
                                .at(target.span.clone())
                                .construct("redirection"),
                            );
                        }
                    }
                    let kind = match op {
                        RedirectToken::Read => RedirectionKind::Read,
                        RedirectToken::Write => RedirectionKind::Write,
                        RedirectToken::Append => RedirectionKind::Append,
                        RedirectToken::WriteBoth => RedirectionKind::WriteBoth,
                        RedirectToken::DuplicateInput => RedirectionKind::DuplicateInput,
                        RedirectToken::DuplicateOutput => RedirectionKind::DuplicateOutput,
                    };
                    redirections.push(Redirection {
                        fd,
                        kind,
                        span: Span {
                            start: token.span.start,
                            end: target.span.end,
                        },
                        target,
                    });
                }
                _ => break,
            }
        }
        if words.is_empty() && redirections.is_empty() {
            return Err(self.error_here("expected command", "command"));
        }
        if let Some(word) = words.first() {
            let name = word.raw.trim_matches(|c| c == '\'' || c == '"');
            if matches!(
                name,
                "if" | "then"
                    | "elif"
                    | "else"
                    | "fi"
                    | "for"
                    | "select"
                    | "while"
                    | "until"
                    | "case"
                    | "esac"
                    | "function"
                    | "do"
                    | "done"
                    | "{"
                    | "}"
            ) {
                let construct = match name {
                    "if" | "elif" | "else" | "fi" => "if/elif control flow",
                    "for" | "select" => "for/select control flow",
                    "while" | "until" | "do" | "done" => "while/until control flow",
                    "case" | "esac" => "case control flow",
                    "function" => "shell functions",
                    _ => name,
                };
                return Err(FlintError::new(
                    ErrorCode::UnsupportedConstruct,
                    format!(
                        "Flint does not support {construct}; rewrite using the supported batch-shell subset"
                    ),
                )
                .at(word.span.clone())
                .construct(construct)
                .with_steer(Steer::new("rewrite_syntax")));
            }
        }
        let end = redirections
            .last()
            .map(|r| r.span.end)
            .or_else(|| words.last().map(|w| w.span.end))
            .unwrap_or(start);
        Ok(SimpleCommand {
            id,
            words,
            redirections,
            span: Span { start, end },
        })
    }

    fn error_here(&self, message: &str, construct: &str) -> FlintError {
        let span = self
            .tokens
            .get(self.pos)
            .map(|t| t.span.clone())
            .unwrap_or(Span {
                start: self.source.len(),
                end: self.source.len(),
            });
        FlintError::new(ErrorCode::ParseError, message)
            .at(span)
            .construct(construct)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_lists_and_ids() {
        let script = parse("echo hi | cat && printf ok; true").unwrap();
        assert_eq!(script.lists.len(), 2);
        assert_eq!(script.id, 1);
        assert_eq!(script.lists[0].id, 2);
        assert_eq!(script.lists[0].first.id, 3);
        assert_eq!(script.lists[0].first.commands[0].id, 4);
        assert_eq!(script.lists[0].first.commands[0].words[0].raw, "echo");
    }
    #[test]
    fn comments_and_quotes() {
        let script = parse("echo 'a b' # comment\ntrue").unwrap();
        assert_eq!(script.lists.len(), 2);
        assert_eq!(script.lists[0].first.commands[0].words.len(), 2);
    }
    #[test]
    fn comments_and_empty_scripts_follow_flint_contract() {
        for source in ["", "   ", "\t\r\n", "# comment", "  # comment\n"] {
            let script = parse(source)
                .unwrap_or_else(|error| panic!("{source:?} must be a no-op: {}", error.message));
            assert!(script.lists.is_empty(), "{source:?} must execute no commands");
        }
        let cases = [
            ("echo foo#bar", vec!["echo", "foo#bar"]),
            ("echo foo #bar", vec!["echo", "foo"]),
            ("echo '#x'", vec!["echo", "'#x'"]),
            ("echo \"#x\"", vec!["echo", "\"#x\""]),
            (r"echo \#x", vec!["echo", r"\#x"]),
            ("# leading\necho x", vec!["echo", "x"]),
            ("echo x; # trailing", vec!["echo", "x"]),
            ("echo x;# adjacent", vec!["echo", "x"]),
        ];
        for (source, expected) in cases {
            let script = parse(source)
                .unwrap_or_else(|error| panic!("{source:?} must parse: {}", error.message));
            let first = &script.lists[0].first.commands[0];
            let actual = first.words.iter().map(|word| word.raw.as_str()).collect::<Vec<_>>();
            assert_eq!(actual, expected, "source={source:?}");
        }
        for source in [
            "true &&# adjacent\n",
            "false ||# adjacent\n",
            "echo x |# adjacent\n",
        ] {
            assert!(parse(source).is_err(), "{source:?} must remain incomplete after its comment");
        }
    }
    #[test]
    fn rejects_unclosed_quote() {
        assert!(parse("echo 'x").is_err());
    }
}
