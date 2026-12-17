use crate::ast::*;
use crate::compound::CompoundParser;
use crate::error::{ErrorCode, FlintError};
use crate::lexer::{lex, RedirectToken, TokenKind};
use crate::steer::Steer;

#[derive(Debug, Clone)]
struct ParsedToken {
    kind: TokenKind,
    span: Span,
    offsets: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LanguageProfile {
    Foundation,
    #[default]
    AgentShell,
}

impl LanguageProfile {
    pub fn name(self) -> &'static str {
        match self {
            Self::Foundation => "foundation-1",
            Self::AgentShell => "agent-shell-1",
        }
    }
}

pub fn parse(source: &str) -> Result<Script, FlintError> {
    check_profile(source, LanguageProfile::default())
}

pub fn check_profile(source: &str, profile: LanguageProfile) -> Result<Script, FlintError> {
    let root = parse_one(source, profile, &[])?;
    if profile == LanguageProfile::AgentShell {
        // Check nested syntax before the first operation. This never expands a
        // word, performs a file read, resolves a capability or executes a branch.
        let mut pending = Vec::new();
        queue_nested(&root, &mut pending)?;
        while let Some((body, origin)) = pending.pop() {
            let nested = parse_one(&body, profile, &origin)?;
            queue_nested(&nested, &mut pending)?;
        }
    }
    Ok(root)
}

fn parse_one(
    source: &str,
    profile: LanguageProfile,
    origin: &[usize],
) -> Result<Script, FlintError> {
    let mut normalized = normalize_profile(source, profile)?;
    if !origin.is_empty() {
        for offset in &mut normalized.offsets {
            *offset = origin
                .get(*offset)
                .copied()
                .unwrap_or_else(|| *origin.last().unwrap());
        }
        normalized.source_len = *origin.last().unwrap();
    }
    let raw_tokens = if profile == LanguageProfile::Foundation {
        lex(&normalized.text)
    } else {
        crate::lexer::lex_tracking_bodies(&normalized.text, &mut Vec::new(), true)
    }
    .map_err(|error| normalized.remap_error(error))?;
    let tokens = raw_tokens
        .into_iter()
        .map(|token| {
            let mut offsets = normalized.offsets_for_range(token.span.start, token.span.end);
            if let TokenKind::Word(raw) = &token.kind {
                // Here bodies can omit tabs, CRs and escaped newlines. Map the
                // retained bytes onto their own positions, not the terminator.
                if raw.len() != token.span.end - token.span.start {
                    let bytes = normalized.text.as_bytes();
                    let mut at = token.span.start;
                    offsets.clear();
                    for &byte in raw.as_bytes() {
                        while at < token.span.end && bytes[at] != byte {
                            at += 1;
                        }
                        offsets.push(normalized.remap_offset(at));
                        at += 1;
                    }
                    offsets.push(normalized.remap_offset(at.min(token.span.end)));
                }
            }
            let span = normalized.remap_span(&token.span);
            ParsedToken {
                kind: token.kind,
                span,
                offsets,
            }
        })
        .collect();
    let parsed = Parser {
        agent: profile == LanguageProfile::AgentShell,
        source_len: normalized.source_len,
        tokens,
        pos: 0,
        next_id: 1,
    }
    .parse_script()?;
    if profile == LanguageProfile::Foundation {
        validate_foundation(&parsed)?;
    }
    Ok(parsed)
}

fn queue_nested(
    script: &Script,
    pending: &mut Vec<(String, Vec<usize>)>,
) -> Result<(), FlintError> {
    use crate::Compound;
    fn commands<'a>(s: &'a Script, queue: &mut Vec<&'a SimpleCommand>) {
        for list in &s.lists {
            for p in std::iter::once(&list.first).chain(list.rest.iter().map(|(_, p)| p)) {
                queue.extend(&p.commands);
            }
        }
    }
    let mut queue = Vec::new();
    commands(script, &mut queue);
    while let Some(command) = queue.pop() {
        let mut words: Vec<&Word> = command.words.iter().collect();
        if let Some(node) = command.compound.as_deref() {
            match node {
                Compound::Group { body, .. } => commands(body, &mut queue),
                Compound::Function { body, .. } => queue.push(body),
                Compound::For {
                    words: values,
                    body,
                    ..
                } => {
                    if let Some(values) = values {
                        words.extend(values);
                    }
                    commands(body, &mut queue);
                }
                Compound::While {
                    condition, body, ..
                } => {
                    commands(condition, &mut queue);
                    commands(body, &mut queue);
                }
                Compound::If { arms, otherwise } => {
                    for (test, body) in arms {
                        commands(test, &mut queue);
                        commands(body, &mut queue);
                    }
                    if let Some(body) = otherwise {
                        commands(body, &mut queue);
                    }
                }
                Compound::Case { word, arms } => {
                    words.push(word);
                    for (patterns, body) in arms {
                        words.extend(patterns);
                        commands(body, &mut queue);
                    }
                }
                Compound::Test { words: test } => words.extend(test),
            }
        }
        for r in &command.redirections {
            match r.kind {
                RedirectionKind::HereLiteral => {}
                RedirectionKind::HereDoc => {
                    scan_nested(&r.target.raw, &r.target.offsets, true, pending)?;
                }
                _ => words.push(&r.target),
            }
        }
        for w in words {
            if w.raw.contains("$(") {
                scan_nested(&w.raw, &w.offsets, false, pending)?;
            }
        }
    }
    Ok(())
}

fn scan_nested(
    raw: &str,
    origin: &[usize],
    here: bool,
    pending: &mut Vec<(String, Vec<usize>)>,
) -> Result<(), FlintError> {
    let b = raw.as_bytes();
    let mut i = 0;
    let mut quote = None;
    while i < b.len() {
        match b[i] {
            b'\\' if quote != Some(b'\'') => i += 2,
            96 if here => {
                let start = i + 1;
                i = start;
                while i < b.len() && b[i] != 96 {
                    if b[i] == b'\\' && i + 1 < b.len() {
                        i += 1;
                    }
                    i += 1;
                }
                if i == b.len() {
                    return Err(FlintError::new(
                        ErrorCode::ParseError,
                        "unterminated backtick in here-document",
                    ));
                }
                pending.push((raw[start..i].to_string(), origin[start..=i].to_vec()));
                i += 1;
            }
            c @ (b'\'' | b'"') if !here && (quote.is_none() || quote == Some(c)) => {
                quote = if quote.is_none() { Some(c) } else { None };
                i += 1;
            }
            b'$' if quote != Some(b'\'') && matches!(b.get(i + 1), Some(b'{' | b'(')) => {
                let end = crate::expand::dollar_expansion_end_bytes(raw, i)?;
                if b[i + 1] == b'(' && b.get(i + 2) != Some(&b'(') {
                    pending.push((raw[i + 2..end - 1].to_owned(), origin[i + 2..end].to_vec()));
                } else if raw[i + 2..end - 1].contains("$(") {
                    scan_nested(&raw[i + 2..end - 1], &origin[i + 2..end], false, pending)?;
                }
                i = end;
            }
            _ => i += 1,
        }
    }
    Ok(())
}

pub fn check(source: &str) -> Result<Script, FlintError> {
    parse(source)
}

pub fn validate_foundation(script: &Script) -> Result<(), FlintError> {
    for command in script
        .lists
        .iter()
        .flat_map(|l| std::iter::once(&l.first).chain(l.rest.iter().map(|(_, p)| p)))
        .flat_map(|p| &p.commands)
    {
        if command.compound.is_some()
            || command.redirections.iter().any(|r| {
                matches!(
                    r.kind,
                    RedirectionKind::HereDoc
                        | RedirectionKind::HereLiteral
                        | RedirectionKind::HereString
                )
            })
        {
            return Err(FlintError::new(
                ErrorCode::UnsupportedConstruct,
                "compound or here-input requires agent-shell-1",
            )
            .construct("agent-shell-1")
            .at(command.span.clone())
            .with_steer(Steer::new("select_agent_shell_profile")));
        }
    }
    Ok(())
}

#[derive(Debug)]
struct NormalizedSource {
    text: String,
    /// Original-source byte boundary for each normalized byte boundary.
    offsets: Vec<usize>,
    source_len: usize,
}

impl NormalizedSource {
    fn remap_offset(&self, offset: usize) -> usize {
        self.offsets.get(offset).copied().unwrap_or(self.source_len)
    }

    fn remap_span(&self, span: &Span) -> Span {
        Span {
            start: self.remap_offset(span.start),
            end: self.remap_offset(span.end),
        }
    }

    fn offsets_for_range(&self, start: usize, end: usize) -> Vec<usize> {
        if start <= end && end < self.offsets.len() {
            self.offsets[start..=end].to_vec()
        } else {
            Vec::new()
        }
    }

    fn remap_error(&self, mut error: FlintError) -> FlintError {
        if let Some(span) = error.span.clone() {
            error.span = Some(self.remap_span(&span));
        }
        error
    }
}

fn push_mapped_char(
    text: &mut String,
    offsets: &mut Vec<usize>,
    ch: char,
    start: usize,
    end: usize,
) {
    text.push(ch);
    for _ in 1..ch.len_utf8() {
        offsets.push(start);
    }
    offsets.push(end);
}

/// Normalize the Code Dweller backtick contract into the existing `$()` path.
///
/// An active backtick pair is a command substitution, including inside double
/// quotes. Single-quoted and escaped backticks remain literal. C01 comment
/// starts consume the rest of the line before normalization, so backticks in
/// comments cannot open or close a substitution. The scanner deliberately
/// follows Code Dweller's established one-level backtick boundary; nested
/// command substitutions use `$()` inside the body.
pub fn normalize_word_substitutions(input: &str) -> Result<String, FlintError> {
    normalize_profile(input, LanguageProfile::AgentShell).map(|normalized| normalized.text)
}

fn normalize_profile(
    input: &str,
    profile: LanguageProfile,
) -> Result<NormalizedSource, FlintError> {
    if !input.as_bytes().contains(&96)
        && !(profile == LanguageProfile::AgentShell && input.contains("$\'"))
    {
        return Ok(NormalizedSource {
            source_len: input.len(),
            text: input.into(),
            offsets: (0..=input.len()).collect(),
        });
    }
    let mut bodies = Vec::new();
    if input.contains("<<") {
        crate::lexer::lex_tracking_bodies(
            input,
            &mut bodies,
            profile == LanguageProfile::AgentShell,
        )?;
    }
    let mut bodies = bodies.into_iter().peekable();
    let chars = input.char_indices().collect::<Vec<_>>();
    let bytes = input.as_bytes();
    let mut text = String::with_capacity(input.len());
    let mut offsets = vec![0];
    let mut quote = None;
    let mut backtick_offset = None;
    let mut index = 0usize;

    while index < chars.len() {
        let (offset, ch) = chars[index];
        if bodies.peek().is_some_and(|span| span.start == offset) {
            let end = bodies.next().unwrap().end;
            text.push_str(&input[offset..end]);
            offsets.extend(offset + 1..=end);
            while index < chars.len() && chars[index].0 < end {
                index += 1;
            }
            continue;
        }
        if backtick_offset.is_some() {
            if ch == '\\' {
                push_mapped_char(&mut text, &mut offsets, ch, offset, offset + ch.len_utf8());
                if let Some((next_offset, escaped)) = chars.get(index + 1) {
                    push_mapped_char(
                        &mut text,
                        &mut offsets,
                        *escaped,
                        *next_offset,
                        *next_offset + escaped.len_utf8(),
                    );
                    index += 2;
                } else {
                    index += 1;
                }
                continue;
            }
            if ch == '`' {
                push_mapped_char(&mut text, &mut offsets, ')', offset, offset + ch.len_utf8());
                backtick_offset = None;
            } else {
                push_mapped_char(&mut text, &mut offsets, ch, offset, offset + ch.len_utf8());
            }
            index += 1;
            continue;
        }

        // A command substitution is a separate lexical scope. In particular,
        // outer double quotes do not affect its single quotes or here-docs.
        // Preserve byte origins for the child's own preflight and parser.
        if profile == LanguageProfile::AgentShell
            && quote != Some('\'')
            && ch == '$'
            && bytes.get(offset + 1) == Some(&b'(')
            && bytes.get(offset + 2) != Some(&b'(')
        {
            let end = crate::expand::dollar_expansion_end_bytes(input, offset)?;
            text.push_str(&input[offset..end]);
            offsets.extend(offset + 1..=end);
            while index < chars.len() && chars[index].0 < end {
                index += 1;
            }
            continue;
        }
        if profile == LanguageProfile::AgentShell
            && quote.is_none()
            && ch == '$'
            && chars.get(index + 1).map(|v| v.1) == Some('\'')
        {
            let word = input[offset..].chars().collect::<Vec<_>>();
            let (decoded, length) = crate::ansi::ansi(&word, 0).map_err(|msg| {
                FlintError::new(ErrorCode::ParseError, msg).at(Span {
                    start: offset,
                    end: offset + 2,
                })
            })?;
            index += length;
            let end = chars.get(index).map_or(input.len(), |v| v.0);
            let quoted = format!("'{}'", decoded.replace('\'', "'\\''"));
            text.push_str(&quoted);
            offsets.extend(std::iter::repeat_n(offset, quoted.len() - 1));
            offsets.push(end);
            continue;
        }
        if quote.is_none() && ch == '#' && is_comment_start(bytes, offset) {
            push_mapped_char(&mut text, &mut offsets, ch, offset, offset + ch.len_utf8());
            index += 1;
            while let Some((comment_offset, comment_char)) = chars.get(index) {
                push_mapped_char(
                    &mut text,
                    &mut offsets,
                    *comment_char,
                    *comment_offset,
                    *comment_offset + comment_char.len_utf8(),
                );
                index += 1;
                if *comment_char == '\n' {
                    break;
                }
            }
            continue;
        }

        if ch == '\\' && quote != Some('\'') {
            push_mapped_char(&mut text, &mut offsets, ch, offset, offset + ch.len_utf8());
            if let Some((next_offset, escaped)) = chars.get(index + 1) {
                push_mapped_char(
                    &mut text,
                    &mut offsets,
                    *escaped,
                    *next_offset,
                    *next_offset + escaped.len_utf8(),
                );
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }
        if ch == '\'' {
            if quote == Some('\'') {
                quote = None;
            } else if quote.is_none() {
                quote = Some('\'');
            }
            push_mapped_char(&mut text, &mut offsets, ch, offset, offset + ch.len_utf8());
            index += 1;
            continue;
        }
        if ch == '"' {
            if quote == Some('"') {
                quote = None;
            } else if quote.is_none() {
                quote = Some('"');
            }
            push_mapped_char(&mut text, &mut offsets, ch, offset, offset + ch.len_utf8());
            index += 1;
            continue;
        }
        if ch == '`' && quote != Some('\'') {
            push_mapped_char(&mut text, &mut offsets, '$', offset, offset);
            push_mapped_char(&mut text, &mut offsets, '(', offset, offset + ch.len_utf8());
            backtick_offset = Some(offset);
            index += 1;
            continue;
        }
        push_mapped_char(&mut text, &mut offsets, ch, offset, offset + ch.len_utf8());
        index += 1;
    }

    if let Some(offset) = backtick_offset {
        return Err(FlintError::new(
            ErrorCode::ParseError,
            "unterminated backtick command substitution",
        )
        .at(Span {
            start: offset,
            end: offset + 1,
        }));
    }
    debug_assert_eq!(offsets.len(), text.len() + 1);
    Ok(NormalizedSource {
        text,
        offsets,
        source_len: input.len(),
    })
}

fn is_comment_start(bytes: &[u8], offset: usize) -> bool {
    offset == 0
        || bytes.get(offset.saturating_sub(1)).is_some_and(|previous| {
            matches!(
                previous,
                b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b'&' | b'<' | b'>'
            )
        })
}

struct Parser {
    agent: bool,
    source_len: usize,
    tokens: Vec<ParsedToken>,
    pos: usize,
    next_id: NodeId,
}

impl CompoundParser for Parser {
    fn peek_shell(&self, n: usize) -> Option<&str> {
        Some(match &self.tokens.get(self.pos + n)?.kind {
            TokenKind::Word(word) => word,
            TokenKind::Pipe => "|",
            TokenKind::LParen => "(",
            TokenKind::RParen => ")",
            TokenKind::Semicolon => ";",
            TokenKind::Newline => "\n",
            TokenKind::DoubleSemi => ";;",
            TokenKind::AndAnd => "&&",
            TokenKind::OrOr => "||",
            TokenKind::Redirect { .. } => "&",
        })
    }
    fn advance_shell(&mut self) {
        self.pos += 1;
    }
    fn shell_error(&self, msg: &str) -> FlintError {
        self.error_here(msg, "compound")
    }
    fn shell_command(&mut self) -> Result<SimpleCommand, FlintError> {
        self.parse_command()
    }
    fn pop_word(&mut self) -> Result<Word, FlintError> {
        let Some(ParsedToken {
            kind: TokenKind::Word(raw),
            span,
            offsets,
        }) = self.tokens.get(self.pos).cloned()
        else {
            return Err(self.shell_error("expected word"));
        };
        self.pos += 1;
        Ok(Word { raw, span, offsets })
    }
    fn pop_test_word(&mut self) -> Result<Word, FlintError> {
        let Some(token) = self.tokens.get(self.pos) else {
            return Err(self.shell_error("expected test"));
        };
        match token.kind {
            TokenKind::Word(_) => self.pop_word(),
            TokenKind::AndAnd
            | TokenKind::OrOr
            | TokenKind::LParen
            | TokenKind::RParen
            | TokenKind::Redirect {
                fd: None,
                op: RedirectToken::Write | RedirectToken::Read,
            } => {
                let raw = match token.kind {
                    TokenKind::Redirect {
                        op: RedirectToken::Read,
                        ..
                    } => "<".to_owned(),
                    TokenKind::Redirect {
                        op: RedirectToken::Write,
                        ..
                    } => ">".to_owned(),
                    _ => self.peek_shell(0).unwrap().to_owned(),
                };
                self.pos += 1;
                Ok(Word {
                    raw,
                    span: token.span.clone(),
                    offsets: token.offsets.clone(),
                })
            }
            _ => Err(self.shell_error("unexpected operator inside [[ test")),
        }
    }
    fn shell_body(&mut self, stops: &[&str], allow_empty: bool) -> Result<Script, FlintError> {
        let id = self.id();
        let start = self
            .tokens
            .get(self.pos)
            .map_or(self.source_len, |t| t.span.start);
        let mut lists = Vec::new();
        self.linebreaks();
        while let Some(head) = self.peek_shell(0) {
            if stops.contains(&head) {
                break;
            }
            lists.push(self.parse_and_or()?);
            if !self.consume_separator() && !matches!(self.peek_shell(0), None | Some(")" | ";;")) {
                return Err(self.shell_error("expected list separator"));
            }
            self.linebreaks();
        }
        if lists.is_empty() && !allow_empty {
            return Err(self.shell_error("expected command list"));
        }
        let end = self
            .tokens
            .get(self.pos)
            .map_or(self.source_len, |t| t.span.start);
        Ok(Script {
            id,
            lists,
            span: Span { start, end },
        })
    }
}

impl Parser {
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
                end: self.source_len,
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
            self.linebreaks();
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
            self.linebreaks();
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
            .unwrap_or(self.source_len);
        let compound = if self.agent {
            self.parse_compound()?
        } else {
            None
        };
        if let Some(crate::Compound::Test { words }) = compound.as_deref() {
            crate::condition::parse_test(words).map_err(|msg| self.shell_error(&msg))?;
        }
        let mut words = Vec::new();
        let mut redirections = Vec::new();
        while self.pos < self.tokens.len() {
            let token = self.tokens[self.pos].clone();
            match token.kind.clone() {
                TokenKind::Word(raw) if compound.is_none() => {
                    self.pos += 1;
                    words.push(Word {
                        raw,
                        span: token.span,
                        offsets: token.offsets,
                    });
                }
                TokenKind::Redirect { fd, op } => {
                    self.pos += 1;
                    let target = match self.tokens.get(self.pos).cloned() {
                        Some(ParsedToken {
                            kind: TokenKind::Word(raw),
                            span,
                            offsets,
                        }) => {
                            self.pos += 1;
                            Word { raw, span, offsets }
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
                            return Err(FlintError::new(
                                ErrorCode::UnsupportedConstruct,
                                "descriptor duplication outside Flint's 0/1/2 subset",
                            )
                            .at(target.span.clone())
                            .construct("redirection"));
                        }
                    }
                    let kind = match op {
                        RedirectToken::HereDoc | RedirectToken::HereDocTabs => {
                            RedirectionKind::HereDoc
                        }
                        RedirectToken::HereLiteral => RedirectionKind::HereLiteral,
                        RedirectToken::HereString => RedirectionKind::HereString,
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
        if compound.is_none() && words.is_empty() && redirections.is_empty() {
            return Err(self.error_here("expected command", "command"));
        }
        if let Some(word) = words.first() {
            if self.agent
                && matches!(
                    word.raw.as_str(),
                    "then" | "elif" | "else" | "fi" | "esac" | "do" | "done" | "}"
                )
            {
                return Err(FlintError::new(
                    ErrorCode::ParseError,
                    "unexpected compound terminator",
                )
                .at(word.span.clone())
                .construct("compound"));
            }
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
        let end = self
            .tokens
            .get(self.pos.saturating_sub(1))
            .map_or(start, |t| t.span.end);
        Ok(SimpleCommand {
            compound,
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
                start: self.source_len,
                end: self.source_len,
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
            assert!(
                script.lists.is_empty(),
                "{source:?} must execute no commands"
            );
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
            let actual = first
                .words
                .iter()
                .map(|word| word.raw.as_str())
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "source={source:?}");
        }
        for source in [
            "true &&# adjacent\n",
            "false ||# adjacent\n",
            "echo x |# adjacent\n",
        ] {
            assert!(
                parse(source).is_err(),
                "{source:?} must remain incomplete after its comment"
            );
        }
    }
    #[test]
    fn rejects_unclosed_quote() {
        assert!(parse("echo 'x").is_err());
    }
}
