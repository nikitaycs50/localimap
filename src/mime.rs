//! Minimal, robust MIME parser tailored to what an IMAP server needs:
//! byte offsets for every part, ENVELOPE / BODYSTRUCTURE generation and
//! text extraction for SEARCH.

use crate::wire::{push_nstring, push_string};
use base64::Engine;

const MAX_DEPTH: usize = 40;

#[derive(Debug, Clone)]
pub struct Part {
    /// Absolute offset of the first header byte.
    pub start: usize,
    /// Absolute offset of the first body byte (just past the blank line).
    pub body_start: usize,
    /// Absolute offset one past the last body byte.
    pub end: usize,
    pub headers: Vec<(String, Vec<u8>)>,
    pub ctype: String,
    pub subtype: String,
    pub params: Vec<(String, String)>,
    pub children: Vec<Part>,
    /// Encapsulated message for message/rfc822 parts.
    pub message: Option<Box<Part>>,
}

impl Part {
    pub fn header(&self, name: &str) -> Option<&[u8]> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_slice())
    }

    pub fn header_str(&self, name: &str) -> Option<String> {
        self.header(name).map(|v| String::from_utf8_lossy(v).into_owned())
    }

    pub fn is_multipart(&self) -> bool {
        self.ctype == "multipart"
    }

    pub fn is_message(&self) -> bool {
        self.ctype == "message" && (self.subtype == "rfc822" || self.subtype == "global")
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// Find a sub-part by IMAP part number path (e.g. `[1, 2]`).
    pub fn find(&self, path: &[u32]) -> Option<&Part> {
        let (&first, rest) = path.split_first()?;
        if first == 0 {
            return None;
        }
        let mut cur: &Part = if self.is_multipart() {
            self.children.get(first as usize - 1)?
        } else if first == 1 {
            self
        } else {
            return None;
        };
        for &n in rest {
            if n == 0 {
                return None;
            }
            if cur.is_multipart() {
                cur = cur.children.get(n as usize - 1)?;
            } else if let Some(m) = &cur.message {
                if m.is_multipart() {
                    cur = m.children.get(n as usize - 1)?;
                } else if n == 1 {
                    cur = m;
                } else {
                    return None;
                }
            } else {
                return None;
            }
        }
        Some(cur)
    }
}

/// Parse a complete RFC 5322 message.
pub fn parse(data: &[u8]) -> Part {
    parse_entity(data, 0, data.len(), false, 0)
}

fn parse_entity(data: &[u8], start: usize, end: usize, digest: bool, depth: usize) -> Part {
    let body_start = find_header_end(data, start, end);
    let headers = parse_headers(&data[start..body_start]);
    let (mut ctype, mut subtype, mut params) = if digest {
        ("message".to_string(), "rfc822".to_string(), Vec::new())
    } else {
        ("text".to_string(), "plain".to_string(), vec![("charset".to_string(), "us-ascii".to_string())])
    };
    if let Some((_, v)) = headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-type")) {
        if let Some((t, s, p)) = parse_content_type(v) {
            ctype = t;
            subtype = s;
            params = p;
        }
    }
    let mut part =
        Part { start, body_start, end, headers, ctype, subtype, params, children: Vec::new(), message: None };
    if depth >= MAX_DEPTH {
        return part;
    }
    if part.is_multipart() {
        if let Some(boundary) = part.param("boundary").map(|b| b.to_string()) {
            let child_digest = part.subtype == "digest";
            for (s, e) in split_multipart(data, body_start, end, boundary.as_bytes()) {
                part.children.push(parse_entity(data, s, e, child_digest, depth + 1));
            }
        }
        if part.children.is_empty() {
            // Malformed multipart: treat as a single empty text part.
            part.children.push(Part {
                start: body_start,
                body_start,
                end,
                headers: Vec::new(),
                ctype: "text".into(),
                subtype: "plain".into(),
                params: vec![("charset".into(), "us-ascii".into())],
                children: Vec::new(),
                message: None,
            });
        }
    } else if part.is_message() {
        part.message = Some(Box::new(parse_entity(data, body_start, end, false, depth + 1)));
    }
    part
}

/// Returns the offset just past the blank line ending the header block
/// (or `end` if there is no blank line).
pub fn find_header_end(data: &[u8], start: usize, end: usize) -> usize {
    let mut pos = start;
    while pos < end {
        if data[pos..end].starts_with(b"\r\n") {
            return pos + 2;
        }
        if data[pos] == b'\n' {
            return pos + 1;
        }
        match data[pos..end].iter().position(|&c| c == b'\n') {
            Some(i) => pos += i + 1,
            None => return end,
        }
    }
    end
}

/// Parse a header block into (name, unfolded value) pairs.
pub fn parse_headers(block: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    for raw_line in block.split(|&c| c == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            if let Some(last) = out.last_mut() {
                last.1.extend_from_slice(line);
            }
            continue;
        }
        if let Some(colon) = line.iter().position(|&c| c == b':') {
            let name = String::from_utf8_lossy(&line[..colon]).trim().to_string();
            let value = trim_bytes(&line[colon + 1..]).to_vec();
            out.push((name, value));
        }
    }
    for (_, v) in out.iter_mut() {
        let t = trim_bytes(v).to_vec();
        *v = t;
    }
    out
}

pub fn trim_bytes(b: &[u8]) -> &[u8] {
    let start = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(b.len());
    let end = b.iter().rposition(|c| !c.is_ascii_whitespace()).map(|p| p + 1).unwrap_or(start);
    &b[start..end.max(start)]
}

/// Parse `type/subtype; param=value; ...`.
pub fn parse_content_type(v: &[u8]) -> Option<(String, String, Vec<(String, String)>)> {
    let s = String::from_utf8_lossy(v);
    let mut segs = split_params(&s);
    let first = segs.remove(0);
    let (t, st) = first.split_once('/')?;
    let t = t.trim().to_ascii_lowercase();
    let st = st.trim().to_ascii_lowercase();
    if t.is_empty() || st.is_empty() {
        return None;
    }
    Some((t, st, parse_params(&segs)))
}

/// Parse `value; param=value` style headers such as Content-Disposition.
pub fn parse_value_params(v: &[u8]) -> (String, Vec<(String, String)>) {
    let s = String::from_utf8_lossy(v);
    let mut segs = split_params(&s);
    let first = segs.remove(0).trim().to_ascii_lowercase();
    (first, parse_params(&segs))
}

fn split_params(s: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut in_quote = false;
    let mut escape = false;
    let mut comment = 0;
    for ch in s.chars() {
        if escape {
            out.last_mut().unwrap().push(ch);
            escape = false;
            continue;
        }
        match ch {
            '\\' if in_quote => {
                out.last_mut().unwrap().push(ch);
                escape = true;
            }
            '"' if comment == 0 => {
                in_quote = !in_quote;
                out.last_mut().unwrap().push(ch);
            }
            '(' if !in_quote => comment += 1,
            ')' if !in_quote && comment > 0 => comment -= 1,
            ';' if !in_quote && comment == 0 => out.push(String::new()),
            _ if comment > 0 => {}
            _ => out.last_mut().unwrap().push(ch),
        }
    }
    out
}

fn parse_params(segs: &[String]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for seg in segs {
        let Some((k, v)) = seg.split_once('=') else { continue };
        let k = k.trim().to_ascii_lowercase();
        let mut v = v.trim().to_string();
        if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
            v = unquote(&v[1..v.len() - 1]);
        }
        if !k.is_empty() {
            out.push((k, v));
        }
    }
    out
}

fn unquote(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut esc = false;
    for c in s.chars() {
        if esc {
            out.push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else {
            out.push(c);
        }
    }
    out
}

/// Split a multipart body into (start, end) ranges of its parts.
fn split_multipart(data: &[u8], start: usize, end: usize, boundary: &[u8]) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let mut delim = Vec::with_capacity(boundary.len() + 2);
    delim.extend_from_slice(b"--");
    delim.extend_from_slice(boundary);

    let mut pos = start;
    let mut current_start: Option<usize> = None;
    while pos < end {
        let line_end = match data[pos..end].iter().position(|&c| c == b'\n') {
            Some(i) => pos + i + 1,
            None => end,
        };
        let line = &data[pos..line_end];
        if line.starts_with(&delim) {
            let rest = &line[delim.len()..];
            let is_close = rest.starts_with(b"--");
            let rest_ok = if is_close { true } else { rest.iter().all(|c| c.is_ascii_whitespace()) };
            if rest_ok {
                if let Some(cs) = current_start {
                    // The CRLF preceding the delimiter belongs to the delimiter.
                    let mut pe = pos;
                    if pe > cs && data[pe - 1] == b'\n' {
                        pe -= 1;
                        if pe > cs && data[pe - 1] == b'\r' {
                            pe -= 1;
                        }
                    }
                    parts.push((cs, pe.max(cs)));
                }
                if is_close {
                    return parts;
                }
                current_start = Some(line_end);
            }
        }
        pos = line_end;
    }
    if let Some(cs) = current_start {
        parts.push((cs, end));
    }
    parts
}

// ---------------------------------------------------------------------------
// Addresses
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Address {
    pub name: Option<Vec<u8>>,
    pub mailbox: Option<Vec<u8>>,
    pub host: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(Vec<u8>),
    Quoted(Vec<u8>),
    Comment(Vec<u8>),
    Lt,
    Gt,
    Colon,
    Semi,
    Comma,
    At,
}

fn tokenize(s: &[u8]) -> Vec<Tok> {
    let mut toks = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        match c {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            b'"' => {
                let mut v = Vec::new();
                i += 1;
                while i < s.len() && s[i] != b'"' {
                    if s[i] == b'\\' && i + 1 < s.len() {
                        i += 1;
                    }
                    v.push(s[i]);
                    i += 1;
                }
                i += 1;
                toks.push(Tok::Quoted(v));
            }
            b'(' => {
                let mut depth = 1;
                let mut v = Vec::new();
                i += 1;
                while i < s.len() && depth > 0 {
                    match s[i] {
                        b'\\' if i + 1 < s.len() => {
                            i += 1;
                            v.push(s[i]);
                        }
                        b'(' => {
                            depth += 1;
                            v.push(b'(');
                        }
                        b')' => {
                            depth -= 1;
                            if depth > 0 {
                                v.push(b')');
                            }
                        }
                        ch => v.push(ch),
                    }
                    i += 1;
                }
                toks.push(Tok::Comment(v));
            }
            b'<' => {
                toks.push(Tok::Lt);
                i += 1;
            }
            b'>' => {
                toks.push(Tok::Gt);
                i += 1;
            }
            b':' => {
                toks.push(Tok::Colon);
                i += 1;
            }
            b';' => {
                toks.push(Tok::Semi);
                i += 1;
            }
            b',' => {
                toks.push(Tok::Comma);
                i += 1;
            }
            b'@' => {
                toks.push(Tok::At);
                i += 1;
            }
            _ => {
                let st = i;
                while i < s.len() && !b" \t\r\n\"(),:;<>@".contains(&s[i]) {
                    i += 1;
                }
                toks.push(Tok::Word(s[st..i].to_vec()));
            }
        }
    }
    toks
}

fn phrase(toks: &[Tok]) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    for t in toks {
        match t {
            Tok::Word(w) | Tok::Quoted(w) => {
                if !out.is_empty() {
                    out.push(b' ');
                }
                out.extend_from_slice(w);
            }
            Tok::At => out.push(b'@'),
            _ => {}
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn addr_spec(toks: &[Tok]) -> (Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>) {
    // returns (local, domain, comment)
    let mut local = Vec::new();
    let mut domain = Vec::new();
    let mut comment = None;
    let mut seen_at = false;
    for t in toks {
        match t {
            Tok::Word(w) | Tok::Quoted(w) => {
                if seen_at {
                    domain.extend_from_slice(w);
                } else {
                    local.extend_from_slice(w);
                }
            }
            Tok::At => seen_at = true,
            Tok::Comment(c) => {
                if !c.is_empty() {
                    comment = Some(c.clone());
                }
            }
            Tok::Colon => {
                // source route "@a,@b:" - drop what we collected
                local.clear();
                domain.clear();
                seen_at = false;
            }
            _ => {}
        }
    }
    (if local.is_empty() { None } else { Some(local) }, if domain.is_empty() { None } else { Some(domain) }, comment)
}

/// Parse an address-list header value into IMAP address structures,
/// including group start/end markers.
pub fn parse_addresses(v: &[u8]) -> Vec<Address> {
    let toks = tokenize(v);
    let mut out = Vec::new();
    let mut i = 0;
    let n = toks.len();
    while i < n {
        match toks[i] {
            Tok::Comma => {
                i += 1;
                continue;
            }
            Tok::Semi => {
                out.push(Address { name: None, mailbox: None, host: None });
                i += 1;
                continue;
            }
            _ => {}
        }
        let mut j = i;
        while j < n && !matches!(toks[j], Tok::Lt | Tok::Colon | Tok::Comma | Tok::Semi) {
            j += 1;
        }
        if j < n && toks[j] == Tok::Colon {
            out.push(Address { name: None, mailbox: phrase(&toks[i..j]), host: None });
            i = j + 1;
            continue;
        }
        if j < n && toks[j] == Tok::Lt {
            let name = phrase(&toks[i..j]);
            let mut k = j + 1;
            while k < n && toks[k] != Tok::Gt {
                k += 1;
            }
            let (local, domain, _) = addr_spec(&toks[j + 1..k.min(n)]);
            if local.is_some() || domain.is_some() {
                out.push(Address { name, mailbox: local, host: Some(domain.unwrap_or_default()) });
            }
            i = (k + 1).min(n);
            // skip trailing comments
            while i < n && matches!(toks[i], Tok::Comment(_)) {
                i += 1;
            }
            continue;
        }
        let (local, domain, comment) = addr_spec(&toks[i..j]);
        if local.is_some() || domain.is_some() {
            out.push(Address { name: comment, mailbox: local, host: Some(domain.unwrap_or_default()) });
        }
        i = j;
    }
    out
}

fn push_addresses(out: &mut Vec<u8>, v: Option<&[u8]>) {
    let addrs = v.map(parse_addresses).unwrap_or_default();
    if addrs.is_empty() {
        out.extend_from_slice(b"NIL");
        return;
    }
    out.push(b'(');
    for a in &addrs {
        out.push(b'(');
        push_nstring(out, a.name.as_deref());
        out.extend_from_slice(b" NIL ");
        push_nstring(out, a.mailbox.as_deref());
        out.push(b' ');
        push_nstring(out, a.host.as_deref());
        out.push(b')');
    }
    out.push(b')');
}

/// Build the IMAP ENVELOPE structure for a message part.
pub fn envelope(p: &Part) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    let h = |n: &str| p.header(n).filter(|v| !v.is_empty());
    out.push(b'(');
    push_nstring(&mut out, h("date"));
    out.push(b' ');
    push_nstring(&mut out, h("subject"));
    out.push(b' ');
    let from = h("from");
    push_addresses(&mut out, from);
    out.push(b' ');
    push_addresses(&mut out, h("sender").or(from));
    out.push(b' ');
    push_addresses(&mut out, h("reply-to").or(from));
    out.push(b' ');
    push_addresses(&mut out, h("to"));
    out.push(b' ');
    push_addresses(&mut out, h("cc"));
    out.push(b' ');
    push_addresses(&mut out, h("bcc"));
    out.push(b' ');
    push_nstring(&mut out, h("in-reply-to"));
    out.push(b' ');
    push_nstring(&mut out, h("message-id"));
    out.push(b')');
    out
}

fn push_params(out: &mut Vec<u8>, params: &[(String, String)]) {
    if params.is_empty() {
        out.extend_from_slice(b"NIL");
        return;
    }
    out.push(b'(');
    for (i, (k, v)) in params.iter().enumerate() {
        if i > 0 {
            out.push(b' ');
        }
        push_string(out, k.to_ascii_uppercase().as_bytes());
        out.push(b' ');
        push_string(out, v.as_bytes());
    }
    out.push(b')');
}

fn count_lines(b: &[u8]) -> usize {
    let n = b.iter().filter(|&&c| c == b'\n').count();
    if !b.is_empty() && *b.last().unwrap() != b'\n' {
        n + 1
    } else {
        n
    }
}

/// Build BODYSTRUCTURE (`extended == true`) or BODY.
pub fn body_structure(p: &Part, data: &[u8], extended: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    write_body(&mut out, p, data, extended);
    out
}

fn write_body(out: &mut Vec<u8>, p: &Part, data: &[u8], ext: bool) {
    out.push(b'(');
    if p.is_multipart() {
        for c in &p.children {
            write_body(out, c, data, ext);
        }
        out.push(b' ');
        push_string(out, p.subtype.to_ascii_uppercase().as_bytes());
        if ext {
            out.push(b' ');
            push_params(out, &p.params);
            out.push(b' ');
            push_disposition(out, p);
            out.push(b' ');
            push_nstring(out, p.header("content-language"));
            out.push(b' ');
            push_nstring(out, p.header("content-location"));
        }
        out.push(b')');
        return;
    }
    let body = &data[p.body_start.min(p.end)..p.end];
    push_string(out, p.ctype.to_ascii_uppercase().as_bytes());
    out.push(b' ');
    push_string(out, p.subtype.to_ascii_uppercase().as_bytes());
    out.push(b' ');
    push_params(out, &p.params);
    out.push(b' ');
    push_nstring(out, p.header("content-id"));
    out.push(b' ');
    push_nstring(out, p.header("content-description"));
    out.push(b' ');
    let enc = p
        .header("content-transfer-encoding")
        .map(|v| String::from_utf8_lossy(v).trim().to_ascii_uppercase())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "7BIT".to_string());
    push_string(out, enc.as_bytes());
    out.extend_from_slice(format!(" {}", body.len()).as_bytes());
    if p.is_message() {
        if let Some(m) = &p.message {
            out.push(b' ');
            out.extend_from_slice(&envelope(m));
            out.push(b' ');
            write_body(out, m, data, ext);
        }
        out.extend_from_slice(format!(" {}", count_lines(body)).as_bytes());
    } else if p.ctype == "text" {
        out.extend_from_slice(format!(" {}", count_lines(body)).as_bytes());
    }
    if ext {
        out.push(b' ');
        push_nstring(out, p.header("content-md5"));
        out.push(b' ');
        push_disposition(out, p);
        out.push(b' ');
        push_nstring(out, p.header("content-language"));
        out.push(b' ');
        push_nstring(out, p.header("content-location"));
    }
    out.push(b')');
}

fn push_disposition(out: &mut Vec<u8>, p: &Part) {
    match p.header("content-disposition") {
        Some(v) if !v.is_empty() => {
            let (d, params) = parse_value_params(v);
            out.push(b'(');
            push_string(out, d.to_ascii_uppercase().as_bytes());
            out.push(b' ');
            push_params(out, &params);
            out.push(b')');
        }
        _ => out.extend_from_slice(b"NIL"),
    }
}

// ---------------------------------------------------------------------------
// Decoding helpers (used by SEARCH)
// ---------------------------------------------------------------------------

/// Decode RFC 2047 encoded-words inside a header value.
pub fn decode_header(v: &[u8]) -> String {
    let s = decode_charset(v, "utf-8");
    if !s.contains("=?") {
        return s;
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s.as_str();
    let mut last_was_word = false;
    while let Some(start) = rest.find("=?") {
        let before = &rest[..start];
        let after = &rest[start + 2..];
        let decoded = (|| {
            let (charset, r) = after.split_once('?')?;
            let (enc, r) = r.split_once('?')?;
            let (text, r) = r.split_once("?=")?;
            let bytes = match enc.to_ascii_lowercase().as_str() {
                "b" => base64_lenient(text.as_bytes()),
                "q" => qp_decode(text.replace('_', " ").as_bytes()),
                _ => return None,
            };
            let charset = charset.split('*').next().unwrap_or(charset);
            Some((decode_charset(&bytes, charset), r))
        })();
        match decoded {
            Some((d, r)) => {
                if !(last_was_word && before.trim().is_empty()) {
                    out.push_str(before);
                }
                out.push_str(&d);
                rest = r;
                last_was_word = true;
            }
            None => {
                out.push_str(before);
                out.push_str("=?");
                rest = after;
                last_was_word = false;
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn decode_charset(bytes: &[u8], charset: &str) -> String {
    match encoding_rs::Encoding::for_label(charset.trim().as_bytes()) {
        Some(enc) => enc.decode(bytes).0.into_owned(),
        None => String::from_utf8_lossy(bytes).into_owned(),
    }
}

pub fn base64_lenient(b: &[u8]) -> Vec<u8> {
    let clean: Vec<u8> = b.iter().copied().filter(|c| c.is_ascii_alphanumeric() || *c == b'+' || *c == b'/').collect();
    let engine = base64::engine::general_purpose::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::general_purpose::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let mut clean = clean;
    // Drop a dangling sextet that cannot form a byte.
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    engine.decode(&clean).unwrap_or_default()
}

pub fn qp_decode(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'=' {
            if i + 3 <= b.len() {
                let h = &b[i + 1..i + 3];
                if let Some(v) = std::str::from_utf8(h).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
            // soft line break
            if b[i + 1..].starts_with(b"\r\n") {
                i += 3;
                continue;
            }
            if b[i + 1..].starts_with(b"\n") {
                i += 2;
                continue;
            }
            out.push(b'=');
            i += 1;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// Concatenate the decoded text of all text/* leaf parts.
pub fn extract_text(p: &Part, data: &[u8], out: &mut String) {
    if p.is_multipart() {
        for c in &p.children {
            extract_text(c, data, out);
        }
        return;
    }
    if let Some(m) = &p.message {
        extract_text(m, data, out);
        return;
    }
    if p.ctype != "text" {
        return;
    }
    let raw = &data[p.body_start.min(p.end)..p.end];
    let enc = p
        .header("content-transfer-encoding")
        .map(|v| String::from_utf8_lossy(v).trim().to_ascii_lowercase())
        .unwrap_or_default();
    let bytes = match enc.as_str() {
        "base64" => base64_lenient(raw),
        "quoted-printable" => qp_decode(raw),
        _ => raw.to_vec(),
    };
    let charset = p.param("charset").unwrap_or("utf-8");
    out.push_str(&decode_charset(&bytes, charset));
    out.push('\n');
}

/// Convert bare LF line endings into CRLF (IMAP requires CRLF).
pub fn normalize_crlf(data: Vec<u8>) -> Vec<u8> {
    let needs = data.iter().enumerate().any(|(i, &c)| c == b'\n' && (i == 0 || data[i - 1] != b'\r'));
    if !needs {
        return data;
    }
    let mut out = Vec::with_capacity(data.len() + data.len() / 40);
    for (i, &c) in data.iter().enumerate() {
        if c == b'\n' && (i == 0 || data[i - 1] != b'\r') {
            out.push(b'\r');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MSG: &[u8] = b"From: \"Doe, John\" <john@example.com>\r\n\
To: alice@example.org, Bob <bob@b.example>\r\n\
Subject: Hello\r\n\x20world\r\n\
Message-ID: <abc@example.com>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"XX\"\r\n\
\r\n\
preamble\r\n\
--XX\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Hi there\r\n\
--XX\r\n\
Content-Type: message/rfc822\r\n\
\r\n\
Subject: inner\r\n\
\r\n\
inner body\r\n\
--XX--\r\n";

    #[test]
    fn parses_structure() {
        let p = parse(MSG);
        assert!(p.is_multipart());
        assert_eq!(p.children.len(), 2);
        let c1 = &p.children[0];
        assert_eq!(&MSG[c1.body_start..c1.end], b"Hi there");
        let c2 = &p.children[1];
        assert!(c2.is_message());
        let m = c2.message.as_ref().unwrap();
        assert_eq!(m.header_str("subject").as_deref(), Some("inner"));
        assert_eq!(&MSG[m.body_start..m.end], b"inner body");
        assert_eq!(p.header_str("subject").as_deref(), Some("Hello world"));
        assert!(std::ptr::eq(p.find(&[2, 1]).unwrap(), &**m));
        assert!(std::ptr::eq(p.find(&[1]).unwrap(), c1));
        assert!(p.find(&[3]).is_none());
        let single = parse(b"Subject: s\r\n\r\nbody");
        assert!(std::ptr::eq(single.find(&[1]).unwrap(), &single));
    }

    #[test]
    fn envelope_addresses() {
        let p = parse(MSG);
        let env = String::from_utf8(envelope(&p)).unwrap();
        assert!(env.contains("((\"Doe, John\" NIL \"john\" \"example.com\"))"), "{env}");
        assert!(env.contains("((NIL NIL \"alice\" \"example.org\")(\"Bob\" NIL \"bob\" \"b.example\"))"), "{env}");
    }

    #[test]
    fn groups() {
        let a = parse_addresses(b"undisclosed-recipients:;");
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].mailbox.as_deref(), Some(&b"undisclosed-recipients"[..]));
        assert!(a[0].host.is_none());
        assert!(a[1].mailbox.is_none());
    }

    #[test]
    fn bodystructure_text() {
        let m = b"Subject: x\r\n\r\nline1\r\nline2\r\n";
        let p = parse(m);
        let bs = String::from_utf8(body_structure(&p, m, true)).unwrap();
        assert_eq!(bs, "(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"us-ascii\") NIL NIL \"7BIT\" 14 2 NIL NIL NIL NIL)");
    }

    #[test]
    fn rfc2047() {
        assert_eq!(decode_header(b"=?utf-8?B?SGVsbG8=?= =?utf-8?Q?_W=C3=B6rld?="), "Hello Wörld");
        assert_eq!(decode_header(b"plain"), "plain");
    }

    #[test]
    fn crlf() {
        assert_eq!(normalize_crlf(b"a\nb\r\nc\n".to_vec()), b"a\r\nb\r\nc\r\n");
    }
}
