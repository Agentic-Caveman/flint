// Byte-oriented sort keys for Flint's C-locale native sort. This module never
// opens an operand or launches a process: callers retain IO and Stop ownership.
use std::cmp::Ordering;
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Bytes,
    Decimal,
    Human,
    Version,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct Options {
    pub(crate) mode: Mode,
    pub(crate) reverse: bool,
    pub(crate) unique: bool,
    pub(crate) field: Option<usize>,
    pub(crate) separator: Option<u8>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Bytes,
            reverse: false,
            unique: false,
            field: None,
            separator: None,
        }
    }
}
fn field_arg(s: &str) -> Option<usize> {
    if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse::<usize>().ok().filter(|i| *i > 0)
}
impl Options {
    fn set_mode(&mut self, mode: Mode) -> Result<(), String> {
        if self.mode != Mode::Bytes && self.mode != mode {
            return Err("incompatible sort modes".into());
        }
        self.mode = mode;
        Ok(())
    }
    fn set_arg(&mut self, opt: u8, s: &str) -> Result<(), String> {
        match opt {
            b't' => {
                if s.len() != 1 {
                    return Err("sort field separator needs one byte".into());
                }
                let sep = s.as_bytes()[0];
                if self.separator.is_some_and(|p| p != sep) {
                    return Err("conflicting sort field separators".into());
                }
                self.separator = Some(sep);
            }
            b'k' => {
                if self.field.is_some() {
                    return Err("multiple sort keys".into());
                }
                self.field =
                    Some(field_arg(s).ok_or("sort key must be a single positive start field")?);
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    pub(crate) fn parse(args: &[String]) -> Result<(Self, Vec<String>), String> {
        let mut s = Self::default();
        let mut files = Vec::new();
        let mut iter = args.iter();
        let mut options = true;
        while let Some(a) = iter.next() {
            if !options || a == "-" || !a.starts_with('-') {
                files.push(a.clone());
                continue;
            }
            if a == "--" {
                options = false;
                continue;
            }
            if let Some(long) = a.strip_prefix("--") {
                let (key, value) = long
                    .split_once('=')
                    .map_or((long, None), |(k, v)| (k, Some(v)));
                match (key, value) {
                    ("reverse", None) => s.reverse = true,
                    ("unique", None) => s.unique = true,
                    ("numeric-sort", None) => s.set_mode(Mode::Decimal)?,
                    ("human-numeric-sort", None) => s.set_mode(Mode::Human)?,
                    ("version-sort", None) => s.set_mode(Mode::Version)?,
                    ("key" | "field-separator", v) => {
                        let v = v
                            .or_else(|| iter.next().map(String::as_str))
                            .ok_or("missing sort option value")?;
                        s.set_arg(if key == "key" { b'k' } else { b't' }, v)?;
                    }
                    _ => return Err(format!("sort flag {a}")),
                }
            } else {
                for (i, c) in a[1..].char_indices() {
                    match c {
                        'r' => s.reverse = true,
                        'u' => s.unique = true,
                        'n' => s.set_mode(Mode::Decimal)?,
                        'h' => s.set_mode(Mode::Human)?,
                        'V' => s.set_mode(Mode::Version)?,
                        'k' | 't' => {
                            let rest = &a[i + 2..];
                            let v = if rest.is_empty() {
                                iter.next()
                                    .map(String::as_str)
                                    .ok_or("missing sort option value")?
                            } else {
                                rest
                            };
                            s.set_arg(c as u8, v)?;
                            break;
                        }
                        _ => return Err(format!("sort flag {a}")),
                    }
                }
            }
        }
        Ok((s, files))
    }
    fn field_start(&self, line: &[u8], n: usize) -> usize {
        let mut p = 0;
        for _ in 1..n {
            if p == line.len() {
                break;
            }
            if let Some(sep) = self.separator {
                p = line[p..]
                    .iter()
                    .position(|b| *b == sep)
                    .map_or(line.len(), |i| p + i + 1);
            } else {
                while p < line.len() && blank(line[p]) {
                    p += 1;
                }
                while p < line.len() && !blank(line[p]) {
                    p += 1;
                }
            }
        }
        p
    }
    fn key_bytes<'a>(&self, line: &'a [u8]) -> &'a [u8] {
        let start = self.field.map_or(0, |field| self.field_start(line, field));
        &line[start..]
    }
    pub(crate) fn record<'a>(&self, line: &'a [u8]) -> Row<'a> {
        let key = self.key_bytes(line);
        let number = if matches!(self.mode, Mode::Human | Mode::Decimal) {
            Number::parse(key)
        } else {
            Number::default()
        };
        Row { line, key, number }
    }
    pub(crate) fn value_cmp(&self, a: &Row<'_>, b: &Row<'_>) -> Ordering {
        match self.mode {
            Mode::Bytes => a.key.cmp(b.key),
            Mode::Version => version(a.key, b.key),
            Mode::Decimal => a.number.cmp(b.number),
            Mode::Human => a
                .number
                .unit
                .cmp(&b.number.unit)
                .then_with(|| a.number.cmp(b.number)),
        }
    }
    pub(crate) fn cmp(&self, a: &Row<'_>, b: &Row<'_>) -> Ordering {
        let key = self.value_cmp(a, b);
        let o = if self.unique {
            key
        } else {
            key.then_with(|| a.line.cmp(b.line))
        };
        if self.reverse {
            o.reverse()
        } else {
            o
        }
    }
}
fn blank(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}
#[derive(Clone, Copy)]
pub(crate) struct Row<'a> {
    pub(crate) line: &'a [u8],
    key: &'a [u8],
    number: Number<'a>,
}
// Decimal magnitudes use slices (never floating-point or fixed-width integers).
#[derive(Default, Copy, Clone)]
struct Number<'a> {
    negative: bool,
    integer: &'a [u8],
    fraction: &'a [u8],
    unit: i8,
}
impl<'a> Number<'a> {
    fn parse(s: &'a [u8]) -> Self {
        let mut i = 0;
        while i < s.len() && blank(s[i]) {
            i += 1;
        }
        let neg = s.get(i) == Some(&b'-');
        if neg {
            i += 1;
        }
        let start = i;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
        let mut integer = &s[start..i];
        while integer.first() == Some(&b'0') {
            integer = &integer[1..];
        }
        let mut fraction = &s[0..0];
        if s.get(i) == Some(&b'.') {
            i += 1;
            let start = i;
            while i < s.len() && s[i].is_ascii_digit() {
                i += 1;
            }
            fraction = &s[start..i];
            while fraction.last() == Some(&b'0') {
                fraction = &fraction[..fraction.len() - 1];
            }
        }
        let nonzero = !(integer.is_empty() && fraction.is_empty());
        let unit = if !nonzero {
            0
        } else {
            match s.get(i) {
                Some(b'k' | b'K') => 1,
                Some(b'M') => 2,
                Some(b'G') => 3,
                Some(b'T') => 4,
                Some(b'P') => 5,
                Some(b'E') => 6,
                Some(b'Z') => 7,
                Some(b'Y') => 8,
                _ => 0,
            }
        };
        Self {
            negative: neg && nonzero,
            integer,
            fraction,
            unit: if neg { -unit } else { unit },
        }
    }
    fn cmp(self, b: Self) -> Ordering {
        if self.negative != b.negative {
            return b.negative.cmp(&self.negative);
        }
        let mag = self
            .integer
            .len()
            .cmp(&b.integer.len())
            .then_with(|| self.integer.cmp(b.integer))
            .then_with(|| self.fraction.cmp(b.fraction));
        if self.negative {
            mag.reverse()
        } else {
            mag
        }
    }
}
fn rank(c: Option<u8>) -> i32 {
    match c {
        Some(b'~') => -1,
        None => 0,
        Some(c) if c.is_ascii_digit() => 0,
        Some(c) if c.is_ascii_alphabetic() => i32::from(c),
        Some(c) => 256 + i32::from(c),
    }
}
fn vp(mut a: &[u8], mut b: &[u8]) -> Ordering {
    while !a.is_empty() || !b.is_empty() {
        while a.first().is_some_and(|c| !c.is_ascii_digit())
            || b.first().is_some_and(|c| !c.is_ascii_digit())
        {
            let d = rank(a.first().copied()).cmp(&rank(b.first().copied()));
            if d != Ordering::Equal {
                return d;
            }
            a = &a[1..];
            b = &b[1..];
        }
        while a.first() == Some(&b'0') {
            a = &a[1..];
        }
        while b.first() == Some(&b'0') {
            b = &b[1..];
        }
        let n = a.iter().take_while(|c| c.is_ascii_digit()).count();
        let m = b.iter().take_while(|c| c.is_ascii_digit()).count();
        let d = n.cmp(&m).then_with(|| a[..n].cmp(&b[..m]));
        if d != Ordering::Equal {
            return d;
        }
        a = &a[n..];
        b = &b[m..];
    }
    Ordering::Equal
}
// The pinned GNU sort 8.32 reference recognizes extension groups and a
// terminal dot. Hidden names compare their tails, not their leading dot.
fn stem(s: &[u8]) -> &[u8] {
    let mut extension = None;
    let mut first_extension_byte = false;
    for (pos, &c) in s.iter().enumerate() {
        if first_extension_byte {
            first_extension_byte = false;
            if !c.is_ascii_alphabetic() && c != b'~' {
                extension = None;
            }
        } else if c == b'.' {
            first_extension_byte = true;
            extension.get_or_insert(pos);
        } else if !c.is_ascii_alphanumeric() && c != b'~' {
            extension = None;
        }
    }
    &s[..extension.unwrap_or(s.len())]
}
fn version(a: &[u8], b: &[u8]) -> Ordering {
    let trim = |s: &[u8]| s.iter().position(|c| *c == 0).unwrap_or(s.len());
    let (a, b) = (&a[..trim(a)], &b[..trim(b)]);
    let group = |s: &[u8]| match s {
        b"" => 0,
        b"." => 1,
        b".." => 2,
        [b'.', ..] => 3,
        _ => 4,
    };
    group(a).cmp(&group(b)).then_with(|| {
        let (left, right) = if group(a) == 3 {
            (&a[1..], &b[1..])
        } else {
            (a, b)
        };
        let (left_stem, right_stem) = (stem(left), stem(right));
        // Reconsider the suffix only when the stems are byte-identical.
        // Numeric equivalence alone isn't enough (e.g. v09 vs v9).
        let revisions = if left_stem == right_stem {
            vp(left, right)
        } else {
            vp(left_stem, right_stem)
        };
        revisions.then_with(|| a.cmp(b))
    })
}
