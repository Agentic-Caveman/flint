/// Decode one ANSI-C quoted word fragment. The returned end is a character
/// index. Quoted bytes are data, never shell syntax or field separators.
pub fn ansi(chars: &[char], start: usize) -> Result<(String, usize), String> {
    let mut out = Vec::new();
    let mut i = start + 2;
    while i < chars.len() {
        let ch = chars[i];
        i += 1;
        if ch == '\'' {
            if let Some(nul) = out.iter().position(|c| *c == 0) {
                out.truncate(nul);
            }
            return String::from_utf8(out)
                .map(|s| (s, i))
                .map_err(|_| "ANSI-C quoted bytes do not form UTF-8 shell text".to_string());
        }
        if ch != '\\' {
            out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        }
        let Some(&esc) = chars.get(i) else { break };
        i += 1;
        match esc {
            'a' => out.push(7),
            'b' => out.push(8),
            'e' | 'E' => out.push(27),
            'f' => out.push(12),
            'n' => out.push(10),
            'r' => out.push(13),
            't' => out.push(9),
            'v' => out.push(11),
            '\\' | '\'' | '"' | '?' => out.push(esc as u8),
            'c' if i < chars.len() => {
                let c = chars[i];
                i += 1;
                out.push(if c == '?' { 127 } else { (c as u8) & 31 });
            }
            '0'..='7' | 'x' | 'u' | 'U' => {
                let (radix, max) = match esc {
                    'x' => (16, 2),
                    'u' => (16, 4),
                    'U' => (16, 8),
                    _ => {
                        i -= 1;
                        (8, 3)
                    }
                };
                let first = i;
                let mut n = 0;
                while i - first < max {
                    let Some(d) = chars.get(i).and_then(|c| c.to_digit(radix)) else {
                        break;
                    };
                    n = n * radix + d;
                    i += 1;
                }
                if first == i {
                    out.push(b'\\');
                    out.push(esc as u8);
                } else if matches!(esc, 'u' | 'U') {
                    out.extend_from_slice(
                        char::from_u32(n)
                            .ok_or("invalid Unicode escape")?
                            .encode_utf8(&mut [0; 4])
                            .as_bytes(),
                    );
                } else {
                    out.push(n as u8);
                }
            }
            _ => {
                out.push(b'\\');
                out.extend_from_slice(esc.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
    }
    Err("unterminated ANSI-C quote".into())
}
