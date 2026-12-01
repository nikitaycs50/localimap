//! IMAP command parser (RFC 3501 + the extensions LocalIMAP advertises).
//!
//! The connection layer assembles a complete command – including any
//! literals, kept inline as `{n}\r\n<bytes>` – and hands it to [`parse`].

use chrono::NaiveDate;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SeqNum {
    Num(u32),
    Star,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeqSet(pub Vec<(SeqNum, SeqNum)>);

impl SeqSet {
    /// Resolve against a sorted list of values (sequence numbers 1..=n or
    /// UIDs). `star` is the value `*` stands for.
    pub fn contains(&self, v: u32, star: u32) -> bool {
        self.0.iter().any(|(a, b)| {
            let a = match a {
                SeqNum::Num(n) => *n,
                SeqNum::Star => star,
            };
            let b = match b {
                SeqNum::Num(n) => *n,
                SeqNum::Star => star,
            };
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            v >= lo && v <= hi
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SectionSpec {
    Full,
    Header,
    HeaderFields(Vec<String>),
    HeaderFieldsNot(Vec<String>),
    Text,
    Mime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub part: Vec<u32>,
    pub spec: SectionSpec,
}

impl Section {
    /// Canonical text of the section for the response, e.g. `1.HEADER`.
    pub fn render(&self) -> String {
        let mut s = self.part.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(".");
        let spec = match &self.spec {
            SectionSpec::Full => String::new(),
            SectionSpec::Header => "HEADER".into(),
            SectionSpec::Text => "TEXT".into(),
            SectionSpec::Mime => "MIME".into(),
            SectionSpec::HeaderFields(f) => format!("HEADER.FIELDS ({})", f.join(" ")),
            SectionSpec::HeaderFieldsNot(f) => format!("HEADER.FIELDS.NOT ({})", f.join(" ")),
        };
        if !spec.is_empty() {
            if !s.is_empty() {
                s.push('.');
            }
            s.push_str(&spec);
        }
        s
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FetchAtt {
    Flags,
    InternalDate,
    Rfc822Size,
    Envelope,
    BodyStructure,
    Body,
    Uid,
    Rfc822,
    Rfc822Header,
    Rfc822Text,
    Section { peek: bool, section: Section, partial: Option<(u32, u32)> },
}

#[derive(Debug, Clone, PartialEq)]
pub enum SearchKey {
    All,
    And(Vec<SearchKey>),
    Or(Box<SearchKey>, Box<SearchKey>),
    Not(Box<SearchKey>),
    Seq(SeqSet),
    Uid(SeqSet),
    Flag(&'static str, bool),
    Keyword(String, bool),
    New,
    Old,
    Recent,
    Header(String, String),
    Body(String),
    Text(String),
    Before(NaiveDate),
    On(NaiveDate),
    Since(NaiveDate),
    SentBefore(NaiveDate),
    SentOn(NaiveDate),
    SentSince(NaiveDate),
    Larger(u64),
    Smaller(u64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StoreMode {
    Replace,
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Capability,
    Noop,
    Logout,
    Id(Vec<(String, String)>),
    StartTls,
    Authenticate { mechanism: String, initial: Option<String> },
    Login { user: String, pass: String },
    Enable(Vec<String>),
    Select { mailbox: String, readonly: bool },
    Create(String),
    Delete(String),
    Rename(String, String),
    Subscribe(String),
    Unsubscribe(String),
    List { reference: String, patterns: Vec<String>, subscribed_only: bool, special_use_only: bool, lsub: bool },
    Namespace,
    Status { mailbox: String, items: Vec<String> },
    Append { mailbox: String, flags: Vec<String>, date: Option<i64>, data: Vec<u8> },
    Idle,
    Check,
    Close,
    Unselect,
    Expunge { uids: Option<SeqSet> },
    Search { uid: bool, key: SearchKey },
    Fetch { uid: bool, set: SeqSet, atts: Vec<FetchAtt> },
    Store { uid: bool, set: SeqSet, mode: StoreMode, silent: bool, flags: Vec<String> },
    Copy { uid: bool, set: SeqSet, mailbox: String },
    Move { uid: bool, set: SeqSet, mailbox: String },
}

#[derive(Debug)]
pub struct ParseError(pub String);

type PResult<T> = Result<T, ParseError>;

fn err<T>(msg: impl Into<String>) -> PResult<T> {
    Err(ParseError(msg.into()))
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

fn is_atom_char(c: u8) -> bool {
    !(c <= 0x20 || c == 0x7f || b"(){%*\"\\]".contains(&c))
}

fn is_astring_char(c: u8) -> bool {
    is_atom_char(c) || c == b']'
}

fn is_list_char(c: u8) -> bool {
    is_atom_char(c) || c == b'%' || c == b'*' || c == b']'
}

impl<'a> P<'a> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn at_end(&self) -> bool {
        self.i >= self.b.len()
    }

    fn sp(&mut self) -> PResult<()> {
        if self.peek() == Some(b' ') {
            while self.peek() == Some(b' ') {
                self.i += 1;
            }
            Ok(())
        } else {
            err("Expected space")
        }
    }

    fn maybe_sp(&mut self) -> bool {
        if self.peek() == Some(b' ') {
            while self.peek() == Some(b' ') {
                self.i += 1;
            }
            true
        } else {
            false
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: u8) -> PResult<()> {
        if self.eat(c) {
            Ok(())
        } else {
            err(format!("Expected '{}'", c as char))
        }
    }

    fn take_while(&mut self, f: impl Fn(u8) -> bool) -> &'a [u8] {
        let st = self.i;
        while self.i < self.b.len() && f(self.b[self.i]) {
            self.i += 1;
        }
        &self.b[st..self.i]
    }

    fn atom(&mut self) -> PResult<String> {
        let a = self.take_while(is_atom_char);
        if a.is_empty() {
            return err("Expected atom");
        }
        Ok(String::from_utf8_lossy(a).into_owned())
    }

    fn number(&mut self) -> PResult<u32> {
        let d = self.take_while(|c| c.is_ascii_digit());
        std::str::from_utf8(d).ok().and_then(|s| s.parse().ok()).ok_or_else(|| ParseError("Expected number".into()))
    }

    fn number64(&mut self) -> PResult<u64> {
        let d = self.take_while(|c| c.is_ascii_digit());
        std::str::from_utf8(d).ok().and_then(|s| s.parse().ok()).ok_or_else(|| ParseError("Expected number".into()))
    }

    fn quoted(&mut self) -> PResult<Vec<u8>> {
        self.expect(b'"')?;
        let mut out = Vec::new();
        loop {
            match self.peek() {
                None => return err("Unterminated quoted string"),
                Some(b'"') => {
                    self.i += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.i += 1;
                    match self.peek() {
                        Some(c) => {
                            out.push(c);
                            self.i += 1;
                        }
                        None => return err("Bad escape"),
                    }
                }
                Some(b'\r') | Some(b'\n') => return err("Newline in quoted string"),
                Some(c) => {
                    out.push(c);
                    self.i += 1;
                }
            }
        }
    }

    fn literal(&mut self) -> PResult<Vec<u8>> {
        // also accepts literal8 (~{n})
        self.eat(b'~');
        self.expect(b'{')?;
        let n = self.number()? as usize;
        self.eat(b'+');
        self.expect(b'}')?;
        if !self.b[self.i..].starts_with(b"\r\n") {
            return err("Expected CRLF after literal");
        }
        self.i += 2;
        if self.i + n > self.b.len() {
            return err("Literal too short");
        }
        let v = self.b[self.i..self.i + n].to_vec();
        self.i += n;
        Ok(v)
    }

    fn string(&mut self) -> PResult<Vec<u8>> {
        match self.peek() {
            Some(b'"') => self.quoted(),
            Some(b'{') | Some(b'~') => self.literal(),
            _ => err("Expected string"),
        }
    }

    fn astring(&mut self) -> PResult<Vec<u8>> {
        match self.peek() {
            Some(b'"') | Some(b'{') => self.string(),
            _ => {
                let a = self.take_while(is_astring_char);
                if a.is_empty() {
                    return err("Expected string");
                }
                Ok(a.to_vec())
            }
        }
    }

    fn astring_s(&mut self) -> PResult<String> {
        Ok(String::from_utf8_lossy(&self.astring()?).into_owned())
    }

    fn nstring(&mut self) -> PResult<Option<Vec<u8>>> {
        if self.b[self.i..].len() >= 3 && self.b[self.i..self.i + 3].eq_ignore_ascii_case(b"NIL") {
            let next = self.b.get(self.i + 3).copied();
            if next.map(|c| !is_atom_char(c)).unwrap_or(true) {
                self.i += 3;
                return Ok(None);
            }
        }
        Ok(Some(self.string()?))
    }

    fn mailbox(&mut self) -> PResult<String> {
        let raw = self.astring_s()?;
        Ok(crate::store::normalize_mailbox_name(&crate::mutf7::decode(&raw)))
    }

    fn list_mailbox(&mut self) -> PResult<String> {
        match self.peek() {
            Some(b'"') | Some(b'{') => Ok(String::from_utf8_lossy(&self.string()?).into_owned()),
            _ => {
                let a = self.take_while(is_list_char);
                if a.is_empty() {
                    return err("Expected mailbox pattern");
                }
                Ok(String::from_utf8_lossy(a).into_owned())
            }
        }
    }

    fn seq_num(&mut self) -> PResult<SeqNum> {
        if self.eat(b'*') {
            Ok(SeqNum::Star)
        } else {
            let n = self.number()?;
            if n == 0 {
                return err("Invalid sequence number 0");
            }
            Ok(SeqNum::Num(n))
        }
    }

    fn seq_set(&mut self) -> PResult<SeqSet> {
        let mut v = Vec::new();
        loop {
            let a = self.seq_num()?;
            let b = if self.eat(b':') { self.seq_num()? } else { a };
            v.push((a, b));
            if !self.eat(b',') {
                break;
            }
        }
        Ok(SeqSet(v))
    }

    fn flag_list(&mut self) -> PResult<Vec<String>> {
        let mut flags = Vec::new();
        if self.eat(b'(') {
            loop {
                if self.eat(b')') {
                    break;
                }
                self.maybe_sp();
                if self.eat(b')') {
                    break;
                }
                flags.push(self.flag()?);
            }
        } else {
            // STORE also allows a bare list of flags
            flags.push(self.flag()?);
            while self.peek() == Some(b' ') {
                self.sp()?;
                flags.push(self.flag()?);
            }
        }
        Ok(flags)
    }

    fn flag(&mut self) -> PResult<String> {
        let bs = self.eat(b'\\');
        if bs && self.eat(b'*') {
            return Ok("\\*".into());
        }
        let a = self.atom()?;
        Ok(if bs { format!("\\{a}") } else { a })
    }

    fn date(&mut self) -> PResult<NaiveDate> {
        let s = if self.peek() == Some(b'"') {
            String::from_utf8_lossy(&self.quoted()?).into_owned()
        } else {
            self.atom()?
        };
        crate::dates::parse_imap_date(&s).ok_or_else(|| ParseError(format!("Invalid date: {s}")))
    }

    fn header_list(&mut self) -> PResult<Vec<String>> {
        self.expect(b'(')?;
        let mut v = Vec::new();
        loop {
            self.maybe_sp();
            if self.eat(b')') {
                break;
            }
            v.push(self.astring_s()?.to_ascii_uppercase());
        }
        Ok(v)
    }

    fn section(&mut self) -> PResult<Section> {
        self.expect(b'[')?;
        let mut part = Vec::new();
        let mut spec = SectionSpec::Full;
        if self.eat(b']') {
            return Ok(Section { part, spec });
        }
        loop {
            if self.peek().map(|c| c.is_ascii_digit()).unwrap_or(false) {
                part.push(self.number()?);
                if self.eat(b'.') {
                    continue;
                }
                break;
            }
            let word = self.take_while(|c| c.is_ascii_alphanumeric() || c == b'.');
            let word = String::from_utf8_lossy(word).to_ascii_uppercase();
            spec = match word.as_str() {
                "HEADER" => SectionSpec::Header,
                "TEXT" => SectionSpec::Text,
                "MIME" if !part.is_empty() => SectionSpec::Mime,
                "HEADER.FIELDS" => {
                    self.sp()?;
                    SectionSpec::HeaderFields(self.header_list()?)
                }
                "HEADER.FIELDS.NOT" => {
                    self.sp()?;
                    SectionSpec::HeaderFieldsNot(self.header_list()?)
                }
                _ => return err(format!("Invalid section: {word}")),
            };
            break;
        }
        self.expect(b']')?;
        Ok(Section { part, spec })
    }

    fn fetch_att(&mut self, out: &mut Vec<FetchAtt>) -> PResult<()> {
        let name = self.take_while(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'8');
        let name = String::from_utf8_lossy(name).to_ascii_uppercase();
        match name.as_str() {
            "ALL" => out.extend([FetchAtt::Flags, FetchAtt::InternalDate, FetchAtt::Rfc822Size, FetchAtt::Envelope]),
            "FAST" => out.extend([FetchAtt::Flags, FetchAtt::InternalDate, FetchAtt::Rfc822Size]),
            "FULL" => out.extend([
                FetchAtt::Flags,
                FetchAtt::InternalDate,
                FetchAtt::Rfc822Size,
                FetchAtt::Envelope,
                FetchAtt::Body,
            ]),
            "FLAGS" => out.push(FetchAtt::Flags),
            "INTERNALDATE" => out.push(FetchAtt::InternalDate),
            "RFC822.SIZE" => out.push(FetchAtt::Rfc822Size),
            "ENVELOPE" => out.push(FetchAtt::Envelope),
            "BODYSTRUCTURE" => out.push(FetchAtt::BodyStructure),
            "UID" => out.push(FetchAtt::Uid),
            "RFC822" => out.push(FetchAtt::Rfc822),
            "RFC822.HEADER" => out.push(FetchAtt::Rfc822Header),
            "RFC822.TEXT" => out.push(FetchAtt::Rfc822Text),
            // MODSEQ is harmless to ignore; X-GM-* etc. are not supported.
            "MODSEQ" => {}
            "BODY" | "BODY.PEEK" | "BINARY" | "BINARY.PEEK" => {
                if self.peek() != Some(b'[') {
                    if name == "BODY" {
                        out.push(FetchAtt::Body);
                        return Ok(());
                    }
                    return err("Expected section");
                }
                let section = self.section()?;
                let mut partial = None;
                if self.eat(b'<') {
                    let a = self.number()?;
                    self.expect(b'.')?;
                    let b = self.number()?;
                    self.expect(b'>')?;
                    partial = Some((a, b));
                }
                out.push(FetchAtt::Section { peek: name.ends_with(".PEEK"), section, partial });
            }
            _ => return err(format!("Unknown fetch attribute: {name}")),
        }
        Ok(())
    }

    fn search_key(&mut self) -> PResult<SearchKey> {
        if self.eat(b'(') {
            let mut keys = Vec::new();
            loop {
                self.maybe_sp();
                if self.eat(b')') {
                    break;
                }
                keys.push(self.search_key()?);
            }
            return Ok(SearchKey::And(keys));
        }
        if self.peek().map(|c| c.is_ascii_digit() || c == b'*').unwrap_or(false) {
            return Ok(SearchKey::Seq(self.seq_set()?));
        }
        let word = self.atom()?.to_ascii_uppercase();
        let str_arg = |p: &mut P| -> PResult<String> {
            p.sp()?;
            Ok(String::from_utf8_lossy(&p.astring()?).into_owned())
        };
        let date_arg = |p: &mut P| -> PResult<NaiveDate> {
            p.sp()?;
            p.date()
        };
        Ok(match word.as_str() {
            "ALL" => SearchKey::All,
            "ANSWERED" => SearchKey::Flag("\\Answered", true),
            "DELETED" => SearchKey::Flag("\\Deleted", true),
            "DRAFT" => SearchKey::Flag("\\Draft", true),
            "FLAGGED" => SearchKey::Flag("\\Flagged", true),
            "SEEN" => SearchKey::Flag("\\Seen", true),
            "UNANSWERED" => SearchKey::Flag("\\Answered", false),
            "UNDELETED" => SearchKey::Flag("\\Deleted", false),
            "UNDRAFT" => SearchKey::Flag("\\Draft", false),
            "UNFLAGGED" => SearchKey::Flag("\\Flagged", false),
            "UNSEEN" => SearchKey::Flag("\\Seen", false),
            "NEW" => SearchKey::New,
            "OLD" => SearchKey::Old,
            "RECENT" => SearchKey::Recent,
            "KEYWORD" => {
                self.sp()?;
                SearchKey::Keyword(self.flag()?, true)
            }
            "UNKEYWORD" => {
                self.sp()?;
                SearchKey::Keyword(self.flag()?, false)
            }
            "BCC" | "CC" | "FROM" | "SUBJECT" | "TO" => SearchKey::Header(word.clone(), str_arg(self)?),
            "HEADER" => {
                let f = str_arg(self)?;
                let v = str_arg(self)?;
                SearchKey::Header(f.to_ascii_uppercase(), v)
            }
            "BODY" => SearchKey::Body(str_arg(self)?),
            "TEXT" => SearchKey::Text(str_arg(self)?),
            "BEFORE" => SearchKey::Before(date_arg(self)?),
            "ON" => SearchKey::On(date_arg(self)?),
            "SINCE" => SearchKey::Since(date_arg(self)?),
            "SENTBEFORE" => SearchKey::SentBefore(date_arg(self)?),
            "SENTON" => SearchKey::SentOn(date_arg(self)?),
            "SENTSINCE" => SearchKey::SentSince(date_arg(self)?),
            "LARGER" => {
                self.sp()?;
                SearchKey::Larger(self.number64()?)
            }
            "SMALLER" => {
                self.sp()?;
                SearchKey::Smaller(self.number64()?)
            }
            "UID" => {
                self.sp()?;
                SearchKey::Uid(self.seq_set()?)
            }
            "NOT" => {
                self.sp()?;
                SearchKey::Not(Box::new(self.search_key()?))
            }
            "OR" => {
                self.sp()?;
                let a = self.search_key()?;
                self.sp()?;
                let b = self.search_key()?;
                SearchKey::Or(Box::new(a), Box::new(b))
            }
            _ => return err(format!("Unknown search key: {word}")),
        })
    }
}

/// Extract just the tag from a (possibly malformed) command line.
pub fn extract_tag(line: &[u8]) -> String {
    let t: Vec<u8> = line.iter().take_while(|&&c| c > 0x20 && c != b'(' && c != b')').copied().collect();
    if t.is_empty() {
        "*".to_string()
    } else {
        String::from_utf8_lossy(&t).into_owned()
    }
}

pub fn parse(buf: &[u8]) -> Result<(String, Cmd), (String, ParseError)> {
    let tag = extract_tag(buf);
    let mut p = P { b: buf, i: 0 };
    match parse_inner(&mut p) {
        Ok((t, c)) => Ok((t, c)),
        Err(e) => Err((tag, e)),
    }
}

fn parse_inner(p: &mut P) -> PResult<(String, Cmd)> {
    // Strip exactly one trailing line terminator (literals may end in CRLF).
    let mut end = p.b.len();
    if end > 0 && p.b[end - 1] == b'\n' {
        end -= 1;
        if end > 0 && p.b[end - 1] == b'\r' {
            end -= 1;
        }
    }
    p.b = &p.b[..end];

    let tag = p.take_while(|c| c > 0x20 && !b"(){%*\"\\+".contains(&c));
    if tag.is_empty() {
        return err("Missing tag");
    }
    let tag = String::from_utf8_lossy(tag).into_owned();
    p.sp()?;
    let mut name = p.atom()?.to_ascii_uppercase();
    let mut uid = false;
    if name == "UID" {
        uid = true;
        p.sp()?;
        name = p.atom()?.to_ascii_uppercase();
    }
    let cmd = match name.as_str() {
        "CAPABILITY" if !uid => Cmd::Capability,
        "NOOP" if !uid => Cmd::Noop,
        "LOGOUT" if !uid => Cmd::Logout,
        "STARTTLS" if !uid => Cmd::StartTls,
        "ID" if !uid => {
            p.sp()?;
            let mut params = Vec::new();
            if p.eat(b'(') {
                loop {
                    p.maybe_sp();
                    if p.eat(b')') {
                        break;
                    }
                    let k = p.nstring()?.map(|v| String::from_utf8_lossy(&v).into_owned()).unwrap_or_default();
                    p.sp()?;
                    let v = p.nstring()?.map(|v| String::from_utf8_lossy(&v).into_owned()).unwrap_or_default();
                    params.push((k, v));
                }
            } else {
                p.atom()?; // NIL
            }
            Cmd::Id(params)
        }
        "AUTHENTICATE" if !uid => {
            p.sp()?;
            let mechanism = p.atom()?.to_ascii_uppercase();
            let initial = if p.maybe_sp() {
                Some(String::from_utf8_lossy(p.take_while(|c| c > 0x20)).into_owned())
            } else {
                None
            };
            Cmd::Authenticate { mechanism, initial }
        }
        "LOGIN" if !uid => {
            p.sp()?;
            let user = p.astring_s()?;
            p.sp()?;
            let pass = p.astring_s()?;
            Cmd::Login { user, pass }
        }
        "ENABLE" if !uid => {
            let mut caps = Vec::new();
            while p.maybe_sp() {
                if p.at_end() {
                    break;
                }
                caps.push(p.atom()?.to_ascii_uppercase());
            }
            Cmd::Enable(caps)
        }
        "SELECT" | "EXAMINE" if !uid => {
            p.sp()?;
            let mailbox = p.mailbox()?;
            // Ignore select parameters such as (CONDSTORE).
            Cmd::Select { mailbox, readonly: name == "EXAMINE" }
        }
        "CREATE" if !uid => {
            p.sp()?;
            Cmd::Create(p.mailbox()?)
        }
        "DELETE" if !uid => {
            p.sp()?;
            Cmd::Delete(p.mailbox()?)
        }
        "RENAME" if !uid => {
            p.sp()?;
            let a = p.mailbox()?;
            p.sp()?;
            let b = p.mailbox()?;
            Cmd::Rename(a, b)
        }
        "SUBSCRIBE" if !uid => {
            p.sp()?;
            Cmd::Subscribe(p.mailbox()?)
        }
        "UNSUBSCRIBE" if !uid => {
            p.sp()?;
            Cmd::Unsubscribe(p.mailbox()?)
        }
        "LIST" | "LSUB" if !uid => {
            p.sp()?;
            let mut subscribed_only = name == "LSUB";
            let mut special_use_only = false;
            if p.eat(b'(') {
                loop {
                    p.maybe_sp();
                    if p.eat(b')') {
                        break;
                    }
                    match p.atom()?.to_ascii_uppercase().as_str() {
                        "SUBSCRIBED" => subscribed_only = true,
                        "SPECIAL-USE" => special_use_only = true,
                        _ => {}
                    }
                }
                p.sp()?;
            }
            let reference = crate::mutf7::decode(&String::from_utf8_lossy(&p.astring().or_else(|_| {
                // allow "" as empty astring
                Ok::<Vec<u8>, ParseError>(Vec::new())
            })?));
            p.sp()?;
            let mut patterns = Vec::new();
            if p.eat(b'(') {
                loop {
                    p.maybe_sp();
                    if p.eat(b')') {
                        break;
                    }
                    patterns.push(crate::mutf7::decode(&p.list_mailbox()?));
                }
            } else {
                patterns.push(crate::mutf7::decode(&p.list_mailbox()?));
            }
            // RETURN (...) options are accepted and ignored; we always
            // return CHILDREN and SPECIAL-USE information.
            Cmd::List { reference, patterns, subscribed_only, special_use_only, lsub: name == "LSUB" }
        }
        "NAMESPACE" if !uid => Cmd::Namespace,
        "STATUS" if !uid => {
            p.sp()?;
            let mailbox = p.mailbox()?;
            p.sp()?;
            p.expect(b'(')?;
            let mut items = Vec::new();
            loop {
                p.maybe_sp();
                if p.eat(b')') {
                    break;
                }
                items.push(p.atom()?.to_ascii_uppercase());
            }
            Cmd::Status { mailbox, items }
        }
        "APPEND" if !uid => {
            p.sp()?;
            let mailbox = p.mailbox()?;
            p.sp()?;
            let mut flags = Vec::new();
            let mut date = None;
            if p.peek() == Some(b'(') {
                flags = p.flag_list()?;
                p.sp()?;
            }
            if p.peek() == Some(b'"') {
                let s = String::from_utf8_lossy(&p.quoted()?).into_owned();
                date = Some(
                    crate::dates::parse_imap_datetime(&s)
                        .ok_or_else(|| ParseError(format!("Invalid date-time: {s}")))?,
                );
                p.sp()?;
            }
            let data = p.literal()?;
            Cmd::Append { mailbox, flags, date, data }
        }
        "IDLE" if !uid => Cmd::Idle,
        "CHECK" if !uid => Cmd::Check,
        "CLOSE" if !uid => Cmd::Close,
        "UNSELECT" if !uid => Cmd::Unselect,
        "EXPUNGE" => {
            let uids = if uid {
                p.sp()?;
                Some(p.seq_set()?)
            } else {
                None
            };
            Cmd::Expunge { uids }
        }
        "SEARCH" => {
            p.sp()?;
            // Optional RETURN () (ESEARCH) is not advertised; reject politely.
            let mut keys = Vec::new();
            loop {
                if p.at_end() {
                    break;
                }
                let save = p.i;
                if let Ok(w) = p.atom() {
                    if w.eq_ignore_ascii_case("CHARSET") {
                        p.sp()?;
                        let cs = p.astring_s()?;
                        if !["UTF-8", "US-ASCII"].contains(&cs.to_ascii_uppercase().as_str()) {
                            return err("[BADCHARSET (UTF-8 US-ASCII)] Unsupported charset");
                        }
                        p.maybe_sp();
                        continue;
                    }
                }
                p.i = save;
                keys.push(p.search_key()?);
                p.maybe_sp();
            }
            if keys.is_empty() {
                return err("Missing search criteria");
            }
            let key = if keys.len() == 1 { keys.pop().unwrap() } else { SearchKey::And(keys) };
            Cmd::Search { uid, key }
        }
        "FETCH" => {
            p.sp()?;
            let set = p.seq_set()?;
            p.sp()?;
            let mut atts = Vec::new();
            if p.eat(b'(') {
                loop {
                    p.maybe_sp();
                    if p.eat(b')') {
                        break;
                    }
                    p.fetch_att(&mut atts)?;
                }
            } else {
                p.fetch_att(&mut atts)?;
            }
            // Ignore modifiers like (CHANGEDSINCE n).
            Cmd::Fetch { uid, set, atts }
        }
        "STORE" => {
            p.sp()?;
            let set = p.seq_set()?;
            p.sp()?;
            // Skip (UNCHANGEDSINCE n) modifier if present.
            if p.peek() == Some(b'(') {
                while !p.at_end() && !p.eat(b')') {
                    p.i += 1;
                }
                p.sp()?;
            }
            let item = p.atom()?.to_ascii_uppercase();
            let (mode, rest) = if let Some(r) = item.strip_prefix('+') {
                (StoreMode::Add, r.to_string())
            } else if let Some(r) = item.strip_prefix('-') {
                (StoreMode::Remove, r.to_string())
            } else {
                (StoreMode::Replace, item.clone())
            };
            let silent = match rest.as_str() {
                "FLAGS" => false,
                "FLAGS.SILENT" => true,
                _ => return err("Expected FLAGS"),
            };
            p.sp()?;
            let flags = if p.peek() == Some(b'(') || !p.at_end() { p.flag_list()? } else { Vec::new() };
            Cmd::Store { uid, set, mode, silent, flags }
        }
        "COPY" | "MOVE" => {
            p.sp()?;
            let set = p.seq_set()?;
            p.sp()?;
            let mailbox = p.mailbox()?;
            if name == "COPY" {
                Cmd::Copy { uid, set, mailbox }
            } else {
                Cmd::Move { uid, set, mailbox }
            }
        }
        _ => return err(format!("Unknown command: {}{name}", if uid { "UID " } else { "" })),
    };
    Ok((tag, cmd))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: &str) -> Cmd {
        parse(s.as_bytes()).map(|(_, c)| c).unwrap_or_else(|(_, e)| panic!("{s}: {}", e.0))
    }

    #[test]
    fn basics() {
        assert_eq!(ok("a1 CAPABILITY"), Cmd::Capability);
        assert_eq!(ok("a2 LOGIN \"user\" {4}\r\npass"), Cmd::Login { user: "user".into(), pass: "pass".into() });
        assert_eq!(ok("a3 select inbox"), Cmd::Select { mailbox: "INBOX".into(), readonly: false });
        assert_eq!(ok("a4 SELECT \"Entw&APw-rfe\""), Cmd::Select { mailbox: "Entwürfe".into(), readonly: false });
    }

    #[test]
    fn fetch() {
        match ok("a UID FETCH 1:* (FLAGS BODY.PEEK[HEADER.FIELDS (From Subject)]<0.100> BODYSTRUCTURE)") {
            Cmd::Fetch { uid, set, atts } => {
                assert!(uid);
                assert_eq!(set.0, vec![(SeqNum::Num(1), SeqNum::Star)]);
                assert_eq!(atts.len(), 3);
                match &atts[1] {
                    FetchAtt::Section { peek, section, partial } => {
                        assert!(*peek);
                        assert_eq!(section.render(), "HEADER.FIELDS (FROM SUBJECT)");
                        assert_eq!(*partial, Some((0, 100)));
                    }
                    _ => panic!(),
                }
            }
            _ => panic!(),
        }
        match ok("a FETCH 2 (BODY[1.2.MIME] BODY[] RFC822.SIZE)") {
            Cmd::Fetch { atts, .. } => {
                if let FetchAtt::Section { section, .. } = &atts[0] {
                    assert_eq!(section.part, vec![1, 2]);
                    assert_eq!(section.spec, SectionSpec::Mime);
                } else {
                    panic!()
                }
            }
            _ => panic!(),
        }
    }

    #[test]
    fn store_search_append() {
        assert_eq!(
            ok("a UID STORE 1,3:5 +FLAGS.SILENT (\\Seen $Junk)"),
            Cmd::Store {
                uid: true,
                set: SeqSet(vec![(SeqNum::Num(1), SeqNum::Num(1)), (SeqNum::Num(3), SeqNum::Num(5))]),
                mode: StoreMode::Add,
                silent: true,
                flags: vec!["\\Seen".into(), "$Junk".into()]
            }
        );
        match ok("a UID SEARCH CHARSET UTF-8 OR FROM \"bob\" NOT SEEN SINCE 1-Jan-2020") {
            Cmd::Search { key: SearchKey::And(k), .. } => assert_eq!(k.len(), 2),
            c => panic!("{c:?}"),
        }
        match ok("a APPEND Sent (\\Seen) \" 7-Feb-1994 21:52:25 -0800\" {5+}\r\nhello") {
            Cmd::Append { mailbox, flags, date, data } => {
                assert_eq!(mailbox, "Sent");
                assert_eq!(flags, vec!["\\Seen".to_string()]);
                assert!(date.is_some());
                assert_eq!(data, b"hello");
            }
            _ => panic!(),
        }
    }

    #[test]
    fn list() {
        match ok("a LIST \"\" \"*\"") {
            Cmd::List { reference, patterns, .. } => {
                assert_eq!(reference, "");
                assert_eq!(patterns, vec!["*".to_string()]);
            }
            _ => panic!(),
        }
        match ok("a LIST (SPECIAL-USE) \"\" * RETURN (SPECIAL-USE)") {
            Cmd::List { special_use_only, .. } => assert!(special_use_only),
            _ => panic!(),
        }
        assert!(parse(b"a BOGUS").is_err());
    }
}
