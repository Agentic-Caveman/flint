//! P2-05: bounded, literal field widths and precisions for native printf.
//! No host formatter, external process, dynamic conversion, or new resource limit.
use std::{iter::Peekable, str::Chars};

pub(super) struct Field {
    pub(super) verb: char,
    left: bool,
    zero: bool,
    width: usize,
    precision: Option<usize>,
}

fn digits(chars: &mut Peekable<Chars<'_>>) -> usize {
    let mut n = 0usize;
    while let Some(c @ '0'..='9') = chars.peek().copied() {
        chars.next();
        n = n
            .saturating_mul(10)
            .saturating_add(c as usize - '0' as usize);
    }
    n
}

/// No value consumed by %% or a lone terminal % (the existing Flint contract).
pub(super) fn field(chars: &mut Peekable<Chars<'_>>) -> Result<Option<Field>, char> {
    let Some(first) = chars.peek().copied() else {
        return Ok(None);
    };
    if first == '%' {
        chars.next();
        return Ok(None);
    }
    let mut left = false;
    let mut zero = false;
    while let Some(c @ ('-' | '0')) = chars.peek().copied() {
        left |= c == '-';
        zero |= c == '0';
        chars.next();
    }
    let width = digits(chars);
    let precision = if chars.peek() == Some(&'.') {
        chars.next();
        Some(digits(chars))
    } else {
        None
    };
    let verb = chars.next().ok_or(first)?;
    if !matches!(verb, 's' | 'd' | 'c') || verb == 'c' && precision.is_some() {
        return Err(verb);
    }
    Ok(Some(Field {
        verb,
        left,
        zero,
        width,
        precision,
    }))
}

#[derive(Debug)]
pub(super) enum Failure<E> {
    Unsupported(char),
    OutputLimit,
    Interrupted(E),
}

pub(super) type Output = (Vec<u8>, Vec<u8>, i32);

/// budget is the caller's existing combined stdout/stderr limit, never a field-width cap.
pub(super) fn render<E>(
    format: &str,
    values: &[String],
    budget: usize,
    integer: impl Fn(&str) -> (i64, Option<&'static str>),
    mut interrupt: impl FnMut() -> Result<(), E>,
) -> Result<Output, Failure<E>> {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut status = 0;
    let mut index = 0usize;
    // Preserve the existing outcome/partial-output reporting for the old, non-expanding
    // syntax. Only the new field operators may synthesize unbounded padding from a
    // tiny operand; refuse that allocation before building it. The normal collector
    // still charges the resulting combined bytes exactly once.
    let mut remaining = Some(budget);
    let mut account = |bytes: usize, new_field: bool| {
        remaining = remaining.and_then(|n| n.checked_sub(bytes));
        if new_field && remaining.is_none() {
            return Err(Failure::OutputLimit);
        }
        Ok::<_, Failure<E>>(())
    };
    // Bound the interval between existing cooperative Stop/deadline checks; not an output cap.
    const STRIDE: usize = 16 * 1024;
    fn padded<E>(
        out: &mut Vec<u8>,
        byte: u8,
        mut n: usize,
        check: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<(), Failure<E>> {
        while n != 0 {
            check().map_err(Failure::Interrupted)?;
            let take = n.min(STRIDE);
            out.try_reserve(take).map_err(|_| Failure::OutputLimit)?;
            out.resize(out.len() + take, byte);
            n -= take;
        }
        Ok(())
    }
    loop {
        let pass = index;
        let mut chars = format.chars().peekable();
        let mut until_check = 0usize;
        while let Some(ch) = chars.next() {
            if until_check == 0 {
                interrupt().map_err(Failure::Interrupted)?;
                until_check = STRIDE;
            }
            until_check -= 1;
            if ch != '%' {
                let mut buf = [0; 4];
                let bytes: &[u8] = if ch == '\\' {
                    match chars.next() {
                        Some('a') => b"\x07",
                        Some('b') => b"\x08",
                        Some('e' | 'E') => b"\x1b",
                        Some('f') => b"\x0c",
                        Some('n') => b"\n",
                        Some('t') => b"\t",
                        Some('r') => b"\r",
                        Some('v') => b"\x0b",
                        Some('\\') | None => b"\\",
                        Some('0') => {
                            let mut n = 0u8;
                            for _ in 0..2 {
                                let Some(c @ '0'..='7') = chars.peek().copied() else {
                                    break;
                                };
                                chars.next();
                                n = n * 8 + (c as u8 - b'0');
                            }
                            buf[0] = n;
                            &buf[..1]
                        }
                        Some(c) => {
                            account(1, false)?;
                            stdout.push(b'\\');
                            c.encode_utf8(&mut buf).as_bytes()
                        }
                    }
                } else {
                    ch.encode_utf8(&mut buf).as_bytes()
                };
                account(bytes.len(), false)?;
                stdout.extend_from_slice(bytes);
                continue;
            }
            let Some(f) = field(&mut chars).map_err(Failure::Unsupported)? else {
                account(1, false)?;
                stdout.push(b'%');
                continue;
            };
            let arg = values.get(index);
            index += 1;
            let mut sign: &[u8] = b"";
            let mut number_zeros = 0usize;
            let number;
            let data: &[u8] = match f.verb {
                's' => {
                    let raw = arg.map_or(&[][..], |s| s.as_bytes());
                    &raw[..raw.len().min(f.precision.unwrap_or(usize::MAX))]
                }
                'c' => arg.and_then(|s| s.as_bytes().get(..1)).unwrap_or(b"\0"),
                'd' => {
                    let (n, error) = arg.map_or((0, None), |s| integer(s));
                    if let (Some(raw), Some(reason)) = (arg, error) {
                        for piece in [
                            &b"printf: "[..],
                            raw.as_bytes(),
                            b": ",
                            reason.as_bytes(),
                            b"\n",
                        ] {
                            account(piece.len(), false)?;
                            stderr.extend_from_slice(piece);
                        }
                        status = 1;
                    }
                    if n < 0 {
                        sign = b"-";
                    }
                    number = n.unsigned_abs().to_string();
                    let raw = if n == 0 && f.precision == Some(0) {
                        &[][..]
                    } else {
                        number.as_bytes()
                    };
                    number_zeros = f.precision.unwrap_or(0).saturating_sub(raw.len());
                    raw
                }
                _ => unreachable!(),
            };
            let parts = data
                .len()
                .checked_add(sign.len())
                .and_then(|n| n.checked_add(number_zeros))
                .ok_or(Failure::OutputLimit)?;
            let spaces = f.width.saturating_sub(parts);
            account(
                parts.max(f.width),
                f.width > 0 || f.precision.is_some() || f.left || f.zero,
            )?;
            let zpad = f.verb == 'd' && f.zero && !f.left && f.precision.is_none();
            if !f.left && !zpad {
                padded(&mut stdout, b' ', spaces, &mut interrupt)?;
            }
            stdout.extend_from_slice(sign);
            if zpad {
                padded(&mut stdout, b'0', spaces, &mut interrupt)?;
            }
            padded(&mut stdout, b'0', number_zeros, &mut interrupt)?;
            stdout.extend_from_slice(data);
            if f.left {
                padded(&mut stdout, b' ', spaces, &mut interrupt)?;
            }
        }
        if index == pass || index >= values.len() {
            break;
        }
    }
    Ok((stdout, stderr, status))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_budget_applies_across_fields_passes_and_diagnostics() {
        let nums = |_: &str| (0, Some("invalid number"));
        let ok = || Ok::<(), ()>(());
        assert_eq!(
            render("%4s", &["a".into(), "b".into()], 8, nums, ok)
                .unwrap()
                .0,
            b"   a   b"
        );
        for (fmt, values, limit) in [
            ("%99999999999999999999999999s", vec![], 8),
            ("%4s", vec!["a".into(), "b".into()], 7),
            ("%5d", vec!["oops".into()], 1),
            ("%.18446744073709551616d", vec![], 32),
        ] {
            assert!(matches!(
                render(fmt, &values, limit, nums, ok),
                Err(Failure::OutputLimit)
            ));
        }
    }
    #[test]
    fn expansion_checks_existing_stop_during_one_field() {
        let mut n = 0;
        let res = render(
            "%100000s",
            &[],
            100000,
            |_| (0, None),
            || {
                n += 1;
                if n == 3 {
                    Err("stop")
                } else {
                    Ok(())
                }
            },
        );
        assert!(matches!(res, Err(Failure::Interrupted("stop"))));
    }
}
