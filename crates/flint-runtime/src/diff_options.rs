//! Extra GNU diff modes. This module is pure: it only receives already-authorized bytes/names.
//! The caller supplies its original alignment algorithm and interruption check.
use std::{borrow::Cow, ops::Range};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Style {
    Normal,
    Unified,
    Brief,
    Context,
    Groups,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Flags {
    pub style: Style,
    pub width: usize,
    pub recursive: bool,
    pub strip_cr: bool,
    pub ignore_space: bool,
    pub version: bool,
    pub labels: Vec<String>,
    pub operands: Vec<String>,
    pub options: Vec<String>,
    excludes: Vec<String>,
    formats: [Option<String>; 4],
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BadArg {
    Unknown(String),
    LabelMissing,
    TooManyLabels,
    Invalid(String),
}

pub(crate) fn parse(args: &[String]) -> Result<Flags, BadArg> {
    use BadArg::*;
    let mut p = Flags {
        style: Style::Normal,
        width: 3,
        recursive: false,
        strip_cr: false,
        ignore_space: false,
        version: false,
        labels: vec![],
        operands: vec![],
        options: vec![],
        excludes: vec![],
        formats: Default::default(),
    };
    fn set_style(style: &mut Style, new: Style) -> Result<(), BadArg> {
        if *style != Style::Normal && *style != new {
            return Err(BadArg::Invalid(
                "diff: conflicting output style options".into(),
            ));
        }
        *style = new;
        Ok(())
    }
    let (mut brief, mut literal) = (false, false);
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        if literal || !a.starts_with('-') || a == "-" {
            p.operands.push(a.into());
            continue;
        }
        if a == "--" {
            literal = true;
            continue;
        }
        p.options.push(a.into());
        let mut value = |attached: Option<&str>| -> Result<String, BadArg> {
            if let Some(v) = attached {
                return Ok(v.into());
            }
            let v = it.next().ok_or_else(|| {
                if matches!(a, "--label" | "-L") {
                    LabelMissing
                } else {
                    Invalid(format!("diff: {a} requires a value"))
                }
            })?;
            p.options.push(v.into());
            Ok(v.into())
        };
        if a == "-v" || a == "--version" {
            p.version = true;
            continue;
        }
        if a == "--strip-trailing-cr" {
            p.strip_cr = true;
            continue;
        }
        if a == "--ignore-all-space" {
            p.ignore_space = true;
            continue;
        }
        if a == "--brief" {
            brief = true;
            continue;
        }
        if a == "--recursive" {
            p.recursive = true;
            continue;
        }
        if a == "--label" || a == "-L" || a.starts_with("--label=") {
            p.labels.push(value(a.strip_prefix("--label="))?);
            continue;
        }
        if a == "-x" || a == "--exclude" || a.starts_with("--exclude=") || a.starts_with("-x") {
            let pattern = value(
                a.strip_prefix("--exclude=")
                    .or_else(|| a.strip_prefix("-x").filter(|s| !s.is_empty())),
            )?;
            // These are *literal basename*, '*' and '?' patterns. Never pretend brackets or escapes are literal.
            if pattern.contains(['[', '\\']) {
                return Err(Invalid(
                    "diff: exclusion character classes and escapes are not supported".into(),
                ));
            }
            p.excludes.push(pattern);
            continue;
        }
        if let Some((i, fmt)) = [
            "--old-group-format=",
            "--new-group-format=",
            "--changed-group-format=",
            "--unchanged-group-format=",
        ]
        .iter()
        .enumerate()
        .find_map(|(i, k)| a.strip_prefix(k).map(|v| (i, v)))
        {
            if !valid_format(fmt) {
                return Err(Invalid(
                    "diff: group format supports literal text, %%, %<, %> and %= only".into(),
                ));
            }
            p.formats[i] = Some(fmt.into());
            set_style(&mut p.style, Style::Groups)?;
            continue;
        }
        if a == "--unified" || a == "--context" || a == "-c" {
            let selected = if a == "--unified" {
                Style::Unified
            } else {
                Style::Context
            };
            set_style(&mut p.style, selected)?;
            continue;
        }
        if a.starts_with("-U")
            || a.starts_with("-C")
            || a.starts_with("--unified=")
            || a.starts_with("--context=")
        {
            let (style, attached) = if let Some(x) = a.strip_prefix("-U") {
                (Style::Unified, (!x.is_empty()).then_some(x))
            } else if let Some(x) = a.strip_prefix("-C") {
                (Style::Context, (!x.is_empty()).then_some(x))
            } else if let Some(x) = a.strip_prefix("--unified=") {
                (Style::Unified, Some(x))
            } else {
                (Style::Context, a.strip_prefix("--context="))
            };
            let n = value(attached)?;
            p.width = n
                .parse::<usize>()
                .ok()
                .filter(|_| n.bytes().all(|b| b.is_ascii_digit()))
                .ok_or_else(|| Invalid(format!("diff: invalid context width {n:?}")))?;
            set_style(&mut p.style, style)?;
            continue;
        }
        if a.len() > 1 && a[1..].bytes().all(|b| b"uqwr".contains(&b)) {
            for b in a[1..].bytes() {
                match b {
                    b'q' => brief = true,
                    b'u' => set_style(&mut p.style, Style::Unified)?,
                    b'w' => p.ignore_space = true,
                    b'r' => p.recursive = true,
                    _ => unreachable!(),
                }
            }
            continue;
        }
        return Err(Unknown(a.into()));
    }
    if brief {
        p.style = Style::Brief
    }
    if p.labels.len() > 2 {
        return Err(TooManyLabels);
    }
    if p.version {
        p.operands.clear()
    }
    Ok(p)
}
fn valid_format(s: &str) -> bool {
    let mut b = s.bytes();
    while let Some(x) = b.next() {
        if x == b'%' && !matches!(b.next(), Some(b'%' | b'<' | b'>' | b'=')) {
            return false;
        }
    }
    true
}

fn glob(pat: &str, text: &str) -> bool {
    // Greedy '*' backtracking, with Unicode scalar (not byte) '?' and no quadratic table.
    let (mut p, mut t) = (pat, text);
    let mut star = None;
    loop {
        if let Some(rest) = p.strip_prefix('*') {
            p = rest;
            star = Some((rest, t));
            continue;
        }
        if t.is_empty() {
            return p.trim_matches('*').is_empty();
        }
        let c = t.chars().next().unwrap();
        if let Some(q) = p.chars().next() {
            if q == '?' || q == c {
                p = &p[q.len_utf8()..];
                t = &t[c.len_utf8()..];
                continue;
            }
        }
        let Some((saved, base)) = star else {
            return false;
        };
        let Some(c) = base.chars().next() else {
            return false;
        };
        let next = &base[c.len_utf8()..];
        p = saved;
        t = next;
        star = Some((saved, next));
    }
}
impl Flags {
    pub fn excludes(&self, name: &str) -> bool {
        self.excludes.iter().any(|p| glob(p, name))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op {
    Keep,
    Del,
    Add,
}
fn strip<'a, E>(
    b: &'a [u8],
    yes: bool,
    check: &impl Fn() -> Result<(), E>,
) -> Result<Cow<'a, [u8]>, E> {
    if !yes {
        return Ok(Cow::Borrowed(b));
    }
    let mut out = None;
    let mut begin = 0;
    for i in 0..b.len() {
        if i % 16384 == 0 {
            check()?
        }
        if b[i] == b'\r' && b.get(i + 1) == Some(&b'\n') {
            out.get_or_insert_with(Vec::new)
                .extend_from_slice(&b[begin..i]);
            begin = i + 1
        }
    }
    Ok(if let Some(mut v) = out {
        v.extend_from_slice(&b[begin..]);
        Cow::Owned(v)
    } else {
        Cow::Borrowed(b)
    })
}
// Poll at chunk boundaries as well as line boundaries: one physical line may be huge.
fn records<'a, E>(bytes: &'a [u8], check: &impl Fn() -> Result<(), E>) -> Result<Vec<&'a [u8]>, E> {
    let (mut rows, mut start, mut offset) = (Vec::new(), 0, 0);
    for chunk in bytes.chunks(16 * 1024) {
        check()?;
        for (i, &byte) in chunk.iter().enumerate() {
            if byte == b'\n' {
                let end = offset + i + 1;
                rows.push(&bytes[start..end]);
                start = end;
            }
        }
        offset += chunk.len();
    }
    if start < bytes.len() {
        rows.push(&bytes[start..])
    }
    Ok(rows)
}
fn keys<'a, E>(
    lines: &[&'a [u8]],
    check: &impl Fn() -> Result<(), E>,
) -> Result<Vec<Cow<'a, [u8]>>, E> {
    let mut out = Vec::with_capacity(lines.len());
    let white = |b: &u8| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 11 | 12);
    for &line in lines {
        check()?;
        // Borrow the common case (a single word plus its line ending). Copy only
        // if whitespace lies between two non-whitespace bytes.
        let (mut first, mut last, mut gap, mut interior) = (None, 0, false, false);
        for (block, chunk) in line.chunks(16 * 1024).enumerate() {
            check()?;
            for (i, b) in chunk.iter().enumerate() {
                if white(b) {
                    gap = first.is_some();
                    continue;
                }
                let pos = block * 16 * 1024 + i;
                first.get_or_insert(pos);
                last = pos + 1;
                interior |= gap;
                gap = false;
            }
        }
        let trimmed = &line[first.unwrap_or(last)..last];
        if interior {
            let mut bytes = Vec::with_capacity(trimmed.len());
            for chunk in trimmed.chunks(16 * 1024) {
                check()?;
                bytes.extend(chunk.iter().filter(|b| !white(b)).copied());
            }
            out.push(Cow::Owned(bytes));
        } else {
            out.push(Cow::Borrowed(trimmed));
        }
    }
    Ok(out)
}
// Charge the real remaining caller budget before copying a rendered body.
fn append<E>(
    out: &mut Vec<u8>,
    bytes: &[u8],
    limit: usize,
    exceeded: &impl Fn() -> E,
) -> Result<(), E> {
    if bytes.len() > limit.saturating_sub(out.len()) {
        return Err(exceeded());
    }
    out.extend_from_slice(bytes);
    Ok(())
}
fn prefixed<E>(
    out: &mut Vec<u8>,
    prefix: &[u8],
    row: &[u8],
    limit: usize,
    exceeded: &impl Fn() -> E,
) -> Result<(), E> {
    append(out, prefix, limit, exceeded)?;
    append(out, row, limit, exceeded)?;
    if !row.ends_with(b"\n") {
        append(out, b"\n\\ No newline at end of file\n", limit, exceeded)?;
    }
    Ok(())
}
fn normal_range(r: Range<usize>) -> String {
    match r.len() {
        0 => r.start.to_string(),
        1 => (r.start + 1).to_string(),
        _ => format!("{},{}", r.start + 1, r.end),
    }
}
fn unified_range(a: usize, b: usize) -> String {
    match b - a {
        0 => format!("{a},0"),
        1 => (a + 1).to_string(),
        n => format!("{},{n}", a + 1),
    }
}

pub(crate) fn render<E>(
    p: &Flags,
    left: &[u8],
    right: &[u8],
    lh: &str,
    rh: &str,
    output_budget: usize,
    exceeded: impl Fn() -> E,
    check: impl Fn() -> Result<(), E>,
    align: impl FnOnce(&[&[u8]], &[&[u8]]) -> Result<Vec<Op>, E>,
) -> Result<(bool, Vec<u8>), E> {
    check()?;
    if left.len() == right.len() && p.style != Style::Groups {
        let mut same = true;
        for (a, b) in left.chunks(16 * 1024).zip(right.chunks(16 * 1024)) {
            check()?;
            if a != b {
                same = false;
                break;
            }
        }
        if same {
            return Ok((false, Vec::new()));
        }
    }
    let left = strip(left, p.strip_cr, &check)?;
    let right = strip(right, p.strip_cr, &check)?;
    let l = records(&left, &check)?;
    let r = records(&right, &check)?;
    let (lk, rk);
    let (ln, rn);
    let (a, b) = if p.ignore_space {
        lk = keys(&l, &check)?;
        rk = keys(&r, &check)?;
        ln = lk.iter().map(AsRef::as_ref).collect::<Vec<_>>();
        rn = rk.iter().map(AsRef::as_ref).collect::<Vec<_>>();
        (&ln, &rn)
    } else {
        (&l, &r)
    };
    let mut changed = a.len() != b.len();
    if !changed {
        'rows: for (left, right) in a.iter().zip(b) {
            check()?;
            if left.len() != right.len() {
                changed = true;
                break;
            }
            for (x, y) in left.chunks(16 * 1024).zip(right.chunks(16 * 1024)) {
                check()?;
                if x != y {
                    changed = true;
                    break 'rows;
                }
            }
        }
    }
    if p.style == Style::Brief {
        return Ok((
            changed,
            if changed {
                format!("Files {lh} and {rh} differ\n").into_bytes()
            } else {
                vec![]
            },
        ));
    }
    if !changed && p.style != Style::Groups {
        return Ok((false, vec![]));
    }
    let ops = if changed {
        align(a, b)?
    } else {
        vec![Op::Keep; l.len()]
    };
    let mut out = vec![];
    let (mut i, mut j, mut n) = (0, 0, 0);
    if p.style == Style::Groups || p.style == Style::Normal {
        while n < ops.len() {
            check()?;
            let (i0, j0) = (i, j);
            let keep = ops[n] == Op::Keep;
            while n < ops.len() && (ops[n] == Op::Keep) == keep {
                check()?;
                match ops[n] {
                    Op::Keep => {
                        i += 1;
                        j += 1
                    }
                    Op::Del => i += 1,
                    Op::Add => j += 1,
                }
                n += 1
            }
            if p.style == Style::Normal {
                if keep {
                    continue;
                }
                let c = if i0 == i {
                    'a'
                } else if j0 == j {
                    'd'
                } else {
                    'c'
                };
                append(
                    &mut out,
                    format!("{}{c}{}\n", normal_range(i0..i), normal_range(j0..j)).as_bytes(),
                    output_budget,
                    &exceeded,
                )?;
                for line in &l[i0..i] {
                    check()?;
                    prefixed(&mut out, b"< ", line, output_budget, &exceeded)?;
                }
                if c == 'c' {
                    append(&mut out, b"---\n", output_budget, &exceeded)?;
                }
                for line in &r[j0..j] {
                    check()?;
                    prefixed(&mut out, b"> ", line, output_budget, &exceeded)?;
                }
            } else {
                let kind = if keep {
                    3
                } else if i0 == i {
                    1
                } else if j0 == j {
                    0
                } else {
                    2
                };
                let formats = &p.formats;
                let mut write_fmt = |fmt: &str| -> Result<(), E> {
                    let mut it = fmt.bytes();
                    while let Some(c) = it.next() {
                        check()?;
                        if c != b'%' {
                            if out.len() == output_budget {
                                return Err(exceeded());
                            }
                            out.push(c);
                            continue;
                        }
                        match it.next() {
                            Some(b'%') => {
                                if out.len() == output_budget {
                                    return Err(exceeded());
                                }
                                out.push(b'%')
                            }
                            Some(which) => {
                                let group = match which {
                                    b'=' | b'<' => &l[i0..i],
                                    b'>' => &r[j0..j],
                                    _ => unreachable!("validated group format"),
                                };
                                for line in group {
                                    check()?;
                                    let cost = line
                                        .len()
                                        .saturating_add(usize::from(!line.ends_with(b"\n")));
                                    if cost > output_budget.saturating_sub(out.len()) {
                                        return Err(exceeded());
                                    }
                                    out.extend_from_slice(line);
                                    if !line.ends_with(b"\n") {
                                        out.push(b'\n')
                                    }
                                }
                            }
                            None => unreachable!("validated group format"),
                        }
                    }
                    Ok(())
                };
                if kind == 2 && formats[2].is_none() {
                    write_fmt(formats[0].as_deref().unwrap_or("%<"))?;
                    write_fmt(formats[1].as_deref().unwrap_or("%>"))?
                } else {
                    write_fmt(
                        formats[kind]
                            .as_deref()
                            .unwrap_or(["%<", "%>", "%<%>", "%="][kind]),
                    )?
                }
            }
        }
        return Ok((changed, out));
    }
    let context = p.style == Style::Context;
    let (hl, hr) = if context {
        ("***", "---")
    } else {
        ("---", "+++")
    };
    for bytes in [hl, " ", lh, "\n", hr, " ", rh, "\n"] {
        append(&mut out, bytes.as_bytes(), output_budget, &exceeded)?;
    }
    let mut ranges: Vec<Range<usize>> = vec![];
    for (idx, op) in ops.iter().enumerate() {
        check()?;
        if *op == Op::Keep {
            continue;
        }
        let lo = idx.saturating_sub(p.width);
        let hi = idx.saturating_add(p.width).saturating_add(1).min(ops.len());
        match ranges.last_mut() {
            Some(range) if lo <= range.end => range.end = hi,
            _ => ranges.push(lo..hi),
        }
    }
    for h in ranges {
        while n < h.start {
            check()?;
            debug_assert_eq!(ops[n], Op::Keep);
            i += 1;
            j += 1;
            n += 1
        }
        let (i0, j0) = (i, j);
        let (mut removed, mut added) = (false, false);
        for op in &ops[h.clone()] {
            check()?;
            match op {
                Op::Keep => {
                    i += 1;
                    j += 1;
                }
                Op::Del => {
                    i += 1;
                    removed = true;
                }
                Op::Add => {
                    j += 1;
                    added = true;
                }
            }
        }
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Section {
            Unified,
            Old,
            New,
        }
        let emit_side = |out: &mut Vec<u8>, section: Section| -> Result<(), E> {
            let (mut x, mut y, mut k) = (i0, j0, h.start);
            // In context format emit only a section represented in the hunk;
            // avoid materializing three temporary copies of a wide hunk.
            while k < h.end {
                check()?;
                if ops[k] == Op::Keep {
                    let (prefix, line) = match section {
                        Section::Unified => (b" ".as_slice(), l[x]),
                        Section::Old => (b"  ".as_slice(), l[x]), // old half
                        Section::New => (b"  ".as_slice(), r[y]), // new half
                    };
                    prefixed(out, prefix, line, output_budget, &exceeded)?;
                    x += 1;
                    y += 1;
                    k += 1;
                    continue;
                }
                let (before_x, before_y) = (x, y);
                while k < h.end && ops[k] != Op::Keep {
                    check()?;
                    if ops[k] == Op::Del {
                        x += 1;
                    } else {
                        y += 1;
                    }
                    k += 1;
                }
                let both = x > before_x && y > before_y;
                if section == Section::Unified || section == Section::Old {
                    for &line in &l[before_x..x] {
                        check()?;
                        prefixed(
                            out,
                            if section == Section::Unified {
                                b"-"
                            } else if both {
                                b"! "
                            } else {
                                b"- "
                            },
                            line,
                            output_budget,
                            &exceeded,
                        )?;
                    }
                }
                if section != Section::Old {
                    for &line in &r[before_y..y] {
                        check()?;
                        prefixed(
                            out,
                            if section == Section::Unified {
                                b"+"
                            } else if both {
                                b"! "
                            } else {
                                b"+ "
                            },
                            line,
                            output_budget,
                            &exceeded,
                        )?;
                    }
                }
            }
            Ok(())
        };
        // Pass the buffer explicitly to avoid retaining one hunk solely for its header.
        if context {
            append(
                &mut out,
                format!("***************\n*** {} ****\n", normal_range(i0..i)).as_bytes(),
                output_budget,
                &exceeded,
            )?;
            if removed {
                emit_side(&mut out, Section::Old)?;
            }
            append(
                &mut out,
                format!("--- {} ----\n", normal_range(j0..j)).as_bytes(),
                output_budget,
                &exceeded,
            )?;
            if added {
                emit_side(&mut out, Section::New)?;
            }
        } else {
            append(
                &mut out,
                format!(
                    "@@ -{} +{} @@\n",
                    unified_range(i0, i),
                    unified_range(j0, j)
                )
                .as_bytes(),
                output_budget,
                &exceeded,
            )?;
            emit_side(&mut out, Section::Unified)?;
        }
        n = h.end;
    }
    Ok((changed, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn p210_group_expansion_must_fit_remaining_output_before_copying() {
        let opts = parse(&["--unchanged-group-format=%=%=".into()]).unwrap();
        let compare = |budget| {
            render(
                &opts,
                b"abcd",
                b"abcd",
                "",
                "",
                budget,
                || "output_limit",
                || Ok(()),
                |_, _| unreachable!(),
            )
        };
        assert_eq!(compare(9), Err("output_limit"));
        assert_eq!(compare(10), Ok((false, b"abcd\nabcd\n".to_vec())));
    }
    #[test]
    fn all_text_diff_body_styles_admit_exact_bytes_before_append() {
        for opts in [vec![], vec!["-u".into()], vec!["-C1".into()]] {
            let flags = parse(&opts).unwrap();
            let run = |budget| {
                render(
                    &flags,
                    b"kept\nold",
                    b"kept\nnew",
                    "left",
                    "right",
                    budget,
                    || "output_limit",
                    || Ok(()),
                    |_, _| Ok(vec![Op::Keep, Op::Del, Op::Add]),
                )
            };
            let (_, bytes) = run(usize::MAX).unwrap();
            assert_eq!(run(bytes.len()), Ok((true, bytes.clone())));
            assert_eq!(run(bytes.len() - 1), Err("output_limit"));
        }
    }
}
