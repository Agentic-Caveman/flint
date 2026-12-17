use crate::error::{ErrorCode, FlintError};

enum GlobToken {
    AnyRun,
    AnyOne,
    Set(GlobSet),
    Literal(char),
}

type CharacterClassPredicate = fn(char) -> bool;

enum GlobSetMember {
    Character(char),
    Range(char, char),
    Class(CharacterClassPredicate),
}

struct GlobSet {
    negated: bool,
    members: Vec<GlobSetMember>,
}

impl GlobSet {
    fn matches(&self, ch: char) -> bool {
        let matched = self.members.iter().any(|member| match member {
            GlobSetMember::Character(character) => *character == ch,
            GlobSetMember::Range(start, end) => (*start..=*end).contains(&ch),
            GlobSetMember::Class(test) => test(ch),
        });
        matched != self.negated
    }
}

fn glob_tokens_masked(pattern: &[char], mask: &[bool]) -> Vec<GlobToken> {
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < pattern.len() {
        let active = mask.get(index).copied().unwrap_or(false);
        match pattern[index] {
            '*' if active => {
                tokens.push(GlobToken::AnyRun);
                index += 1;
            }
            '?' if active => {
                tokens.push(GlobToken::AnyOne);
                index += 1;
            }
            '[' if active => {
                let mut scan = index + 1;
                if matches!(pattern.get(scan), Some('!') | Some('^'))
                    && mask.get(scan).copied().unwrap_or(false)
                {
                    scan += 1;
                }
                if pattern.get(scan) == Some(&']') && mask.get(scan).copied().unwrap_or(false) {
                    scan += 1;
                }
                let mut close = None;
                while scan < pattern.len() {
                    if let Some((after, _)) = named_class(pattern, mask, scan) {
                        scan = after;
                    } else if pattern[scan] == ']' && mask.get(scan) == Some(&true) {
                        close = Some(scan);
                        break;
                    } else {
                        scan += 1;
                    }
                }
                if let Some(close) = close {
                    tokens.push(GlobToken::Set(glob_set(pattern, mask, index + 1, close)));
                    index = close + 1;
                } else {
                    tokens.push(GlobToken::Literal('['));
                    index += 1;
                }
            }
            literal => {
                tokens.push(GlobToken::Literal(literal));
                index += 1;
            }
        }
    }
    tokens
}

fn glob_set(pattern: &[char], mask: &[bool], start: usize, end: usize) -> GlobSet {
    let mut index = start;
    let negated = matches!(pattern.get(index), Some('!') | Some('^'))
        && mask.get(index).copied().unwrap_or(false);
    if negated {
        index += 1;
    }
    let mut members = Vec::new();
    if index < end && pattern[index] == ']' && mask.get(index).copied().unwrap_or(false) {
        members.push(GlobSetMember::Character(']'));
        index += 1;
    }
    while index < end {
        if let Some((after, test)) = named_class(pattern, mask, index) {
            members.push(GlobSetMember::Class(test));
            index = after;
        } else if index + 2 < end
            && pattern[index + 1] == '-'
            && mask.get(index + 1).copied().unwrap_or(false)
        {
            members.push(GlobSetMember::Range(pattern[index], pattern[index + 2]));
            index += 3;
        } else {
            members.push(GlobSetMember::Character(pattern[index]));
            index += 1;
        }
    }
    GlobSet { negated, members }
}

fn named_class(
    pattern: &[char],
    mask: &[bool],
    start: usize,
) -> Option<(usize, CharacterClassPredicate)> {
    if mask.get(start) != Some(&true) || !pattern.get(start..)?.starts_with(&['[', ':']) {
        return None;
    }
    let name = &pattern[start + 2..];
    let length = name
        .iter()
        .take_while(|ch| ch.is_ascii_lowercase())
        .take(7)
        .count();
    if !name.get(length..)?.starts_with(&[':', ']']) || mask.get(start + length + 3) != Some(&true)
    {
        return None;
    }
    let predicate: CharacterClassPredicate =
        match name[..length].iter().collect::<String>().as_str() {
            "alnum" => char::is_alphanumeric,
            "alpha" => char::is_alphabetic,
            "blank" => |c| matches!(c, ' ' | '\t'),
            "cntrl" => char::is_control,
            "digit" => |c| c.is_ascii_digit(),
            "graph" => |c| !c.is_whitespace() && !c.is_control(),
            "lower" => char::is_lowercase,
            "print" => |c| !c.is_control(),
            "punct" => |c| c.is_ascii_punctuation(),
            "space" => char::is_whitespace,
            "upper" => char::is_uppercase,
            "xdigit" => |c| c.is_ascii_hexdigit(),
            _ => return None,
        };
    Some((start + length + 4, predicate))
}

pub fn try_matches(pattern: &str, mask: &[bool], value: &str) -> Result<bool, FlintError> {
    let bounds = match_bounds(pattern, mask, value)?;
    Ok(bounds[0].is_some_and(|(_, end)| end == value.chars().count()))
}

pub fn matches(pattern: &str, mask: &[bool], value: &str) -> bool {
    match_bounds(pattern, mask, value)
        .is_ok_and(|bounds| bounds[0].is_some_and(|(_, end)| end == value.chars().count()))
}

/// Match at every starting character position, retaining the shortest and
/// longest exclusive ends. A rolling table supports prefix/suffix removal and
/// leftmost-longest substitution with a single pass over the pattern.
pub(crate) fn match_bounds(
    pattern: &str,
    mask: &[bool],
    value: &str,
) -> Result<Vec<Option<(usize, usize)>>, FlintError> {
    let pattern = pattern.chars().collect::<Vec<_>>();
    let value = value.chars().collect::<Vec<_>>();
    let n = value.len();
    if pattern.len().saturating_add(1).saturating_mul(n + 1) > 32 * 1024 * 1024 {
        return Err(FlintError::new(
            ErrorCode::InvalidExpansion,
            "parameter pattern exceeds bounded matching budget",
        ));
    }
    let tokens = glob_tokens_masked(&pattern, mask);
    let mut next = (0..=n).map(|j| Some((j, j))).collect::<Vec<_>>();
    let mut row = vec![None; n + 1];
    for token in tokens.iter().rev() {
        row.fill(None);
        for j in (0..=n).rev() {
            row[j] = match token {
                GlobToken::AnyRun => {
                    let zero = next[j];
                    let more = if j < n { row[j + 1] } else { None };
                    match (zero, more) {
                        (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
                        (a, b) => a.or(b),
                    }
                }
                _ if j == n => None,
                GlobToken::AnyOne => next[j + 1],
                GlobToken::Set(set) => {
                    if set.matches(value[j]) {
                        next[j + 1]
                    } else {
                        None
                    }
                }
                GlobToken::Literal(c) => {
                    if *c == value[j] {
                        next[j + 1]
                    } else {
                        None
                    }
                }
            };
        }
        std::mem::swap(&mut row, &mut next);
    }
    Ok(next)
}
