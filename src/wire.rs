//! Low-level helpers for producing IMAP wire-format strings.

/// Append an IMAP `string` (quoted when safe, literal otherwise).
pub fn push_string(out: &mut Vec<u8>, s: &[u8]) {
    let quotable = s.len() < 1024 && s.iter().all(|&c| (0x20..0x7f).contains(&c) || c == b'\t');
    if quotable {
        out.push(b'"');
        for &c in s {
            if c == b'"' || c == b'\\' {
                out.push(b'\\');
            }
            out.push(c);
        }
        out.push(b'"');
    } else {
        out.extend_from_slice(format!("{{{}}}\r\n", s.len()).as_bytes());
        out.extend_from_slice(s);
    }
}

/// Append an IMAP `nstring` (NIL when `None`).
pub fn push_nstring(out: &mut Vec<u8>, s: Option<&[u8]>) {
    match s {
        Some(s) => push_string(out, s),
        None => out.extend_from_slice(b"NIL"),
    }
}

/// Append a literal (always `{n}\r\n...`).
pub fn push_literal(out: &mut Vec<u8>, s: &[u8]) {
    out.extend_from_slice(format!("{{{}}}\r\n", s.len()).as_bytes());
    out.extend_from_slice(s);
}

/// Quote a plain text string (for mailbox names etc.).
pub fn quoted(s: &str) -> String {
    let mut out = Vec::new();
    push_string(&mut out, s.as_bytes());
    String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        let mut v = Vec::new();
        push_string(&mut v, b"a \"b\" \\c");
        assert_eq!(v, b"\"a \\\"b\\\" \\\\c\"");
        let mut v = Vec::new();
        push_string(&mut v, "é".as_bytes());
        assert_eq!(v, b"{2}\r\n\xc3\xa9");
    }
}
