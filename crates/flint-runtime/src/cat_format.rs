//! Bounded native cat display options. State spans chunks and operands; file
//! authorization, diagnostics, cancellation and output ownership stay with the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Options {
    number: bool,
    visible: bool,
    all: bool,
}
impl Options {
    /// A literal is accepted in full, never by trimming a suffix or an '=value'.
    pub(super) fn accept(&mut self, arg: &str) -> bool {
        let mut next = *self;
        match arg {
            "--number" => next.number = true,
            "--show-nonprinting" => next.visible = true,
            "--show-all" => {
                next.all = true;
                next.visible = true;
            }
            short if short.starts_with('-') && short.len() > 1 => {
                for flag in short[1..].bytes() {
                    match flag {
                        b'n' => next.number = true,
                        b'v' => next.visible = true,
                        b'A' => {
                            next.all = true;
                            next.visible = true;
                        }
                        _ => return false,
                    }
                }
            }
            _ => return false,
        }
        *self = next;
        true
    }

    pub(super) fn plain(self) -> bool {
        self == Self::default()
    }
}

#[derive(Clone, Copy)]
pub(super) struct Formatter {
    options: Options,
    next_line: u64,
    at_start: bool,
}
impl Formatter {
    pub(super) fn new(options: Options) -> Self {
        Self {
            options,
            next_line: 1,
            at_start: true,
        }
    }

    pub(super) fn append(&mut self, input: &[u8], out: &mut Vec<u8>) {
        if self.options.plain() {
            out.extend_from_slice(input);
            return;
        }
        for &byte in input {
            if self.options.number && self.at_start {
                // GNU's minimum field width is six, not a maximum. Write into
                // the existing output buffer instead of allocating per line.
                use std::io::Write;
                write!(out, "{:>6}\t", self.next_line).expect("writing to Vec");
                self.next_line += 1;
            }
            self.at_start = byte == b'\n';
            match byte {
                b'\n' => {
                    if self.options.all {
                        out.push(b'$');
                    }
                    out.push(byte);
                }
                b'\t' if self.options.all => out.extend_from_slice(b"^I"),
                b'\t' => out.push(byte),
                _ if self.options.visible => {
                    let low = if byte & 0x80 != 0 {
                        out.extend_from_slice(b"M-");
                        byte & 0x7f
                    } else {
                        byte
                    };
                    match low {
                        0..=31 => out.extend_from_slice(&[b'^', low + 64]),
                        127 => out.extend_from_slice(b"^?"),
                        _ => out.push(low),
                    }
                }
                _ => out.push(byte),
            }
        }
    }
}
