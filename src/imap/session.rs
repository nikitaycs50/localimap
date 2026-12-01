//! One IMAP client connection.

use super::parser::{self, Cmd, SeqSet, StoreMode};
use super::Ctx;
use crate::mutf7;
use crate::net::Conn;
use crate::store::{self, Account, FlagOp, Mailbox, StoreError};
use crate::wire::quoted;
use base64::Engine;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast;

const MAX_LINE: usize = 64 * 1024;
const AUTOLOGOUT: Duration = Duration::from_secs(35 * 60);

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    NotAuth,
    Auth,
    Selected,
    Logout,
}

pub(crate) struct Selected {
    pub mb: Mailbox,
    pub readonly: bool,
    /// UIDs in sequence order (index + 1 = sequence number).
    pub uids: Vec<u32>,
    /// Highest modseq this session has reported to the client.
    pub modseq: u64,
    /// Expunges by other sessions not yet announced (deferred during
    /// FETCH/STORE/SEARCH as required by RFC 3501).
    pub pending_expunge: Vec<u32>,
}

impl Selected {
    pub fn seq_of(&self, uid: u32) -> Option<u32> {
        self.uids.binary_search(&uid).ok().map(|i| i as u32 + 1)
    }
}

pub struct Session {
    pub(crate) ctx: Arc<Ctx>,
    conn: Conn,
    id: u64,
    state: State,
    pub(crate) account: Option<Account>,
    pub(crate) sel: Option<Selected>,
    events: broadcast::Receiver<store::MailboxEvent>,
    pub(crate) out: Vec<u8>,
    auth_failures: u32,
    trace: bool,
}

pub(crate) enum Outcome {
    /// The tagged response was already written by the handler.
    Sent,
    Ok(String),
    No(String),
    Bad(String),
}

type CmdResult = anyhow::Result<Outcome>;

fn ok(s: impl Into<String>) -> CmdResult {
    Ok(Outcome::Ok(s.into()))
}
fn no(s: impl Into<String>) -> CmdResult {
    Ok(Outcome::No(s.into()))
}
fn bad(s: impl Into<String>) -> CmdResult {
    Ok(Outcome::Bad(s.into()))
}

fn store_err(e: StoreError) -> CmdResult {
    match e {
        StoreError::NotFound(m) => no(format!("[NONEXISTENT] {m}")),
        StoreError::AlreadyExists(m) => no(format!("[ALREADYEXISTS] {m}")),
        StoreError::HasChildren(m) => no(format!("[CANNOT] {m}")),
        StoreError::Invalid(m) => no(format!("[CANNOT] {m}")),
        StoreError::Other(e) => {
            tracing::error!("storage error: {e:#}");
            no(format!("[SERVERBUG] Internal error: {e}"))
        }
    }
}

/// Run a blocking storage operation without stalling the async runtime.
pub(crate) fn blocking<T>(f: impl FnOnce() -> T) -> T {
    tokio::task::block_in_place(f)
}

/// Compress a list of numbers into an IMAP sequence set (`1:3,7`).
pub fn compress_set(nums: &[u32]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < nums.len() {
        let start = nums[i];
        let mut end = start;
        while i + 1 < nums.len() && nums[i + 1] == end + 1 {
            i += 1;
            end = nums[i];
        }
        if !out.is_empty() {
            out.push(',');
        }
        if start == end {
            out.push_str(&start.to_string());
        } else {
            out.push_str(&format!("{start}:{end}"));
        }
        i += 1;
    }
    out
}

/// IMAP LIST wildcard matching: `*` matches anything, `%` anything but `/`.
pub fn wildcard_match(pattern: &[char], name: &[char]) -> bool {
    match pattern.first() {
        None => name.is_empty(),
        Some('*') => (0..=name.len()).any(|i| wildcard_match(&pattern[1..], &name[i..])),
        Some('%') => {
            let mut i = 0;
            loop {
                if wildcard_match(&pattern[1..], &name[i..]) {
                    return true;
                }
                if i >= name.len() || name[i] == '/' {
                    return false;
                }
                i += 1;
            }
        }
        Some(c) => name.first() == Some(c) && wildcard_match(&pattern[1..], &name[1..]),
    }
}

impl Session {
    pub fn new(ctx: Arc<Ctx>, conn: Conn, id: u64) -> Session {
        let events = ctx.store.subscribe();
        let trace = ctx.cfg.log.protocol_trace;
        Session {
            ctx,
            conn,
            id,
            state: State::NotAuth,
            account: None,
            sel: None,
            events,
            out: Vec::with_capacity(64 * 1024),
            auth_failures: 0,
            trace,
        }
    }

    fn capabilities(&self) -> String {
        let mut c = String::from(
            "IMAP4rev1 LITERAL+ SASL-IR ID ENABLE IDLE NAMESPACE UNSELECT UIDPLUS MOVE SPECIAL-USE CHILDREN",
        );
        c.push_str(&format!(" APPENDLIMIT={}", self.max_message()));
        if self.state == State::NotAuth {
            if self.ctx.tls.is_some() && !self.conn.tls {
                c.push_str(" STARTTLS");
            }
            c.push_str(" AUTH=PLAIN AUTH=LOGIN");
        }
        c
    }

    fn max_message(&self) -> usize {
        (self.ctx.cfg.limits.max_message_mb as usize).saturating_mul(1024 * 1024)
    }

    pub(crate) fn push(&mut self, s: &str) {
        self.out.extend_from_slice(s.as_bytes());
    }

    pub(crate) fn untagged(&mut self, s: &str) {
        self.out.extend_from_slice(b"* ");
        self.out.extend_from_slice(s.as_bytes());
        self.out.extend_from_slice(b"\r\n");
    }

    pub(crate) async fn flush(&mut self) -> std::io::Result<()> {
        if self.out.is_empty() {
            return Ok(());
        }
        if self.trace {
            let shown = String::from_utf8_lossy(&self.out[..self.out.len().min(2000)]);
            tracing::debug!("#{} S: {}", self.id, shown.trim_end());
        }
        let data = std::mem::take(&mut self.out);
        let r = self.conn.write_all(&data).await;
        self.out = data;
        self.out.clear();
        r
    }

    /// Flush if the buffer is getting large (used while streaming FETCH).
    pub(crate) async fn maybe_flush(&mut self) -> std::io::Result<()> {
        if self.out.len() > 256 * 1024 {
            self.flush().await?;
        }
        Ok(())
    }

    pub async fn run(&mut self) -> anyhow::Result<()> {
        let greeting = format!("OK [CAPABILITY {}] LocalIMAP ready", self.capabilities());
        self.untagged(&greeting);
        self.flush().await?;
        loop {
            let cmd = match tokio::time::timeout(AUTOLOGOUT, self.read_command()).await {
                Err(_) => {
                    self.untagged("BYE Autologout; idle for too long");
                    let _ = self.flush().await;
                    break;
                }
                Ok(Err(e)) => {
                    if e.kind() == std::io::ErrorKind::InvalidData {
                        self.untagged("BAD Command line too long");
                        let _ = self.flush().await;
                    }
                    break;
                }
                Ok(Ok(None)) => break,
                Ok(Ok(Some(c))) => c,
            };
            let Some(buf) = cmd else { continue };
            self.handle_line(buf).await?;
            if self.state == State::Logout {
                break;
            }
        }
        self.conn.shutdown().await;
        Ok(())
    }

    /// Read a full command including literals. `Ok(Some(None))` means a
    /// response was already sent (e.g. literal too large) and the caller
    /// should just continue.
    async fn read_command(&mut self) -> std::io::Result<Option<Option<Vec<u8>>>> {
        let mut buf = Vec::new();
        loop {
            let Some(line) = self.conn.read_line(MAX_LINE).await? else {
                return Ok(None);
            };
            if self.trace {
                let shown = redact(&line);
                tracing::debug!("#{} C: {}", self.id, shown.trim_end());
            }
            let literal = literal_suffix(&line);
            buf.extend_from_slice(&line);
            if let Some((n, nonsync)) = literal {
                if n > self.max_message() + 64 * 1024 {
                    let tag = parser::extract_tag(&buf);
                    if nonsync {
                        self.conn.skip_n(n).await?;
                        // consume the rest of the command line
                        let _ = self.conn.read_line(MAX_LINE).await?;
                    }
                    self.push(&format!("{tag} NO [TOOBIG] Message too large\r\n"));
                    self.flush().await?;
                    return Ok(Some(None));
                }
                if !nonsync {
                    self.push("+ Ready for literal data\r\n");
                    self.flush().await?;
                }
                let data = self.conn.read_exact_n(n).await?;
                buf.extend_from_slice(&data);
                continue;
            }
            if line.iter().all(|c| c.is_ascii_whitespace()) && buf.len() == line.len() {
                buf.clear();
                continue;
            }
            return Ok(Some(Some(buf)));
        }
    }

    async fn handle_line(&mut self, buf: Vec<u8>) -> anyhow::Result<()> {
        let (tag, cmd) = match parser::parse(&buf) {
            Ok(x) => x,
            Err((tag, e)) => {
                let msg = e.0;
                self.push(&format!("{tag} BAD {msg}\r\n"));
                self.flush().await?;
                return Ok(());
            }
        };
        let reg = self.ctx.registry.clone();
        reg.update(self.id, |c| {
            c.commands += 1;
            c.last_active = store::now();
        });
        let allow_expunge = !matches!(
            cmd,
            Cmd::Fetch { uid: false, .. } | Cmd::Store { uid: false, .. } | Cmd::Search { uid: false, .. }
        );
        let result = self.dispatch(&tag, cmd).await;
        let outcome = match result {
            Ok(o) => o,
            Err(e) => {
                tracing::error!("command failed: {e:#}");
                Outcome::No(format!("[SERVERBUG] {e}"))
            }
        };
        if let Outcome::Sent = outcome {
            self.flush().await?;
            return Ok(());
        }
        if self.state == State::Selected && self.sel.is_some() {
            self.sync(allow_expunge)?;
        }
        let line = match outcome {
            Outcome::Ok(s) => format!("{tag} OK {s}\r\n"),
            Outcome::No(s) => format!("{tag} NO {s}\r\n"),
            Outcome::Bad(s) => format!("{tag} BAD {s}\r\n"),
            Outcome::Sent => String::new(),
        };
        self.push(&line);
        self.flush().await?;
        Ok(())
    }

    async fn dispatch(&mut self, tag: &str, cmd: Cmd) -> CmdResult {
        // State checks.
        let needs_auth = !matches!(
            cmd,
            Cmd::Capability
                | Cmd::Noop
                | Cmd::Logout
                | Cmd::Id(_)
                | Cmd::StartTls
                | Cmd::Authenticate { .. }
                | Cmd::Login { .. }
        );
        let needs_selected = matches!(
            cmd,
            Cmd::Check
                | Cmd::Close
                | Cmd::Unselect
                | Cmd::Expunge { .. }
                | Cmd::Search { .. }
                | Cmd::Fetch { .. }
                | Cmd::Store { .. }
                | Cmd::Copy { .. }
                | Cmd::Move { .. }
        );
        if needs_auth && self.state == State::NotAuth {
            return bad("Please log in first");
        }
        if needs_selected && self.state != State::Selected {
            return bad("No mailbox selected");
        }
        if matches!(cmd, Cmd::Login { .. } | Cmd::Authenticate { .. } | Cmd::StartTls) && self.state != State::NotAuth {
            return bad("Already authenticated");
        }

        match cmd {
            Cmd::Capability => {
                let c = self.capabilities();
                self.untagged(&format!("CAPABILITY {c}"));
                ok("CAPABILITY completed")
            }
            Cmd::Noop => ok("NOOP completed"),
            Cmd::Check => ok("CHECK completed"),
            Cmd::Logout => {
                self.untagged("BYE LocalIMAP logging out");
                self.state = State::Logout;
                ok("LOGOUT completed")
            }
            Cmd::Id(params) => {
                let name = params.iter().find(|(k, _)| k.eq_ignore_ascii_case("name")).map(|(_, v)| v.clone());
                let ver = params.iter().find(|(k, _)| k.eq_ignore_ascii_case("version")).map(|(_, v)| v.clone());
                if let Some(n) = name {
                    let client = match ver {
                        Some(v) if !v.is_empty() => format!("{n} {v}"),
                        _ => n,
                    };
                    self.ctx.registry.update(self.id, |c| c.client = Some(client));
                }
                self.untagged(&format!(
                    "ID (\"name\" \"LocalIMAP\" \"version\" \"{}\" \"vendor\" \"LocalIMAP\" \"support-url\" \"https://github.com/nikitaycs50/localimap\")",
                    env!("CARGO_PKG_VERSION")
                ));
                ok("ID completed")
            }
            Cmd::StartTls => {
                let Some(acc) = self.ctx.tls.clone() else {
                    return bad("STARTTLS not available (enable TLS in LocalIMAP settings)");
                };
                if self.conn.tls {
                    return bad("Already using TLS");
                }
                self.push(&format!("{tag} OK Begin TLS negotiation now\r\n"));
                self.flush().await?;
                self.conn.start_tls(&acc).await?;
                self.ctx.registry.update(self.id, |c| c.tls = true);
                Ok(Outcome::Sent)
            }
            Cmd::Login { user, pass } => self.login(&user, &pass).await,
            Cmd::Authenticate { mechanism, initial } => self.authenticate(&mechanism, initial).await,
            Cmd::Enable(_) => {
                self.untagged("ENABLED");
                ok("ENABLE completed")
            }
            Cmd::Namespace => {
                self.untagged("NAMESPACE ((\"\" \"/\")) NIL NIL");
                ok("NAMESPACE completed")
            }
            Cmd::Select { mailbox, readonly } => self.select(&mailbox, readonly),
            Cmd::Create(name) => {
                let acct = self.acct();
                if name.eq_ignore_ascii_case("INBOX") {
                    return no("[ALREADYEXISTS] INBOX always exists");
                }
                let store = self.ctx.store.clone();
                match blocking(|| store.create_mailbox(acct, &name, None)) {
                    Ok(_) => ok("CREATE completed"),
                    Err(e) => store_err(e),
                }
            }
            Cmd::Delete(name) => {
                let acct = self.acct();
                let store = self.ctx.store.clone();
                let selected_here = self.sel.as_ref().map(|s| s.mb.name == name).unwrap_or(false);
                match blocking(|| store.delete_mailbox(acct, &name)) {
                    Ok(()) => {
                        if selected_here {
                            self.deselect();
                        }
                        ok("DELETE completed")
                    }
                    Err(e) => store_err(e),
                }
            }
            Cmd::Rename(a, b) => {
                let acct = self.acct();
                let store = self.ctx.store.clone();
                match blocking(|| store.rename_mailbox(acct, &a, &b)) {
                    Ok(()) => {
                        if let Some(sel) = self.sel.as_mut() {
                            if let Ok(Some(mb)) = self.ctx.store.mailbox_by_id(sel.mb.id) {
                                sel.mb.name = mb.name;
                                sel.mb.dir = mb.dir;
                            }
                        }
                        ok("RENAME completed")
                    }
                    Err(e) => store_err(e),
                }
            }
            Cmd::Subscribe(name) => match self.ctx.store.set_subscribed(self.acct(), &name, true) {
                Ok(()) => ok("SUBSCRIBE completed"),
                Err(e) => store_err(e),
            },
            Cmd::Unsubscribe(name) => match self.ctx.store.set_subscribed(self.acct(), &name, false) {
                Ok(()) => ok("UNSUBSCRIBE completed"),
                Err(e) => store_err(e),
            },
            Cmd::List { reference, patterns, subscribed_only, special_use_only, lsub } => {
                self.list(&reference, &patterns, subscribed_only, special_use_only, lsub)
            }
            Cmd::Status { mailbox, items } => self.status(&mailbox, &items),
            Cmd::Append { mailbox, flags, date, data } => {
                let acct = self.acct();
                let store = self.ctx.store.clone();
                let mb = match store.mailbox(acct, &mailbox)? {
                    Some(m) => m,
                    None => return no("[TRYCREATE] Mailbox doesn't exist"),
                };
                if data.len() > self.max_message() {
                    return no("[TOOBIG] Message too large");
                }
                match blocking(|| store.append(mb.id, data, &flags, date)) {
                    Ok((uv, uid)) => ok(format!("[APPENDUID {uv} {uid}] APPEND completed")),
                    Err(e) => store_err(e),
                }
            }
            Cmd::Idle => self.idle(tag).await,
            Cmd::Close => {
                let sel = self.sel.as_ref().unwrap();
                if !sel.readonly {
                    let id = sel.mb.id;
                    let store = self.ctx.store.clone();
                    if let Err(e) = blocking(|| store.expunge(id, None)) {
                        return store_err(e);
                    }
                }
                self.deselect();
                ok("CLOSE completed")
            }
            Cmd::Unselect => {
                self.deselect();
                ok("UNSELECT completed")
            }
            Cmd::Expunge { uids } => self.expunge(uids.as_ref()),
            Cmd::Search { uid, key } => self.search(uid, &key),
            Cmd::Fetch { uid, set, atts } => self.fetch(uid, &set, atts).await,
            Cmd::Store { uid, set, mode, silent, flags } => self.store(uid, &set, mode, silent, &flags),
            Cmd::Copy { uid, set, mailbox } => self.copy_move(uid, &set, &mailbox, false),
            Cmd::Move { uid, set, mailbox } => self.copy_move(uid, &set, &mailbox, true),
        }
    }

    fn acct(&self) -> i64 {
        self.account.as_ref().map(|a| a.id).unwrap_or(-1)
    }

    fn deselect(&mut self) {
        self.sel = None;
        self.state = State::Auth;
        self.ctx.registry.update(self.id, |c| c.mailbox = None);
    }

    // ---------------------------------------------------------------- auth

    async fn finish_login(&mut self, user: &str, pass: &str) -> CmdResult {
        let store = self.ctx.store.clone();
        let (u, p) = (user.to_string(), pass.to_string());
        let res = tokio::task::spawn_blocking(move || store.verify_login(&u, &p)).await??;
        match res {
            Some(acct) => {
                tracing::info!("IMAP login: {} (connection #{})", acct.username, self.id);
                let name = acct.username.clone();
                self.ctx.registry.update(self.id, |c| c.account = Some(name));
                self.account = Some(acct);
                self.state = State::Auth;
                ok(format!("[CAPABILITY {}] Logged in", self.capabilities()))
            }
            None => {
                self.auth_failures += 1;
                tracing::warn!("IMAP login failed for '{user}' (connection #{})", self.id);
                tokio::time::sleep(Duration::from_millis(800)).await;
                if self.auth_failures >= 5 {
                    self.untagged("BYE Too many failed logins");
                    self.state = State::Logout;
                }
                no("[AUTHENTICATIONFAILED] Invalid username or password")
            }
        }
    }

    async fn login(&mut self, user: &str, pass: &str) -> CmdResult {
        self.finish_login(user, pass).await
    }

    async fn read_auth_line(&mut self, prompt: &str) -> anyhow::Result<Option<String>> {
        self.push(&format!("+ {prompt}\r\n"));
        self.flush().await?;
        let Some(line) = self.conn.read_line(MAX_LINE).await? else {
            anyhow::bail!("connection closed");
        };
        let s = String::from_utf8_lossy(&line).trim().to_string();
        if s == "*" {
            return Ok(None);
        }
        Ok(Some(s))
    }

    async fn authenticate(&mut self, mech: &str, initial: Option<String>) -> CmdResult {
        let b64 = base64::engine::general_purpose::STANDARD;
        match mech {
            "PLAIN" => {
                let resp = match initial {
                    Some(s) => s,
                    None => match self.read_auth_line("").await? {
                        Some(s) => s,
                        None => return bad("Authentication cancelled"),
                    },
                };
                let raw = if resp == "=" { Vec::new() } else { b64.decode(resp.trim()).unwrap_or_default() };
                let parts: Vec<&[u8]> = raw.split(|&c| c == 0).collect();
                if parts.len() != 3 {
                    return bad("Invalid AUTHENTICATE PLAIN response");
                }
                let user = String::from_utf8_lossy(parts[1]).into_owned();
                let pass = String::from_utf8_lossy(parts[2]).into_owned();
                self.finish_login(&user, &pass).await
            }
            "LOGIN" => {
                let user = match initial {
                    Some(s) => s,
                    None => match self.read_auth_line("VXNlcm5hbWU6").await? {
                        Some(s) => s,
                        None => return bad("Authentication cancelled"),
                    },
                };
                let pass = match self.read_auth_line("UGFzc3dvcmQ6").await? {
                    Some(s) => s,
                    None => return bad("Authentication cancelled"),
                };
                let user = String::from_utf8_lossy(&b64.decode(user.trim()).unwrap_or_default()).into_owned();
                let pass = String::from_utf8_lossy(&b64.decode(pass.trim()).unwrap_or_default()).into_owned();
                self.finish_login(&user, &pass).await
            }
            _ => no("[CANNOT] Unsupported authentication mechanism"),
        }
    }

    // ----------------------------------------------------------- mailboxes

    fn select(&mut self, name: &str, readonly: bool) -> CmdResult {
        if self.sel.is_some() {
            self.deselect();
        }
        let acct = self.acct();
        let store = self.ctx.store.clone();
        let mb = match store.mailbox(acct, name)? {
            Some(m) => m,
            None => return no("[NONEXISTENT] Mailbox doesn't exist"),
        };
        let (uids, keywords, first_unseen, status) = blocking(|| -> anyhow::Result<_> {
            Ok((store.uids(mb.id)?, store.keywords(mb.id)?, store.first_unseen_uid(mb.id)?, store.status(mb.id)?))
        })?;
        let mut flags = String::from("\\Answered \\Flagged \\Deleted \\Seen \\Draft");
        for k in ["$Forwarded", "$MDNSent", "$Junk", "$NotJunk", "$Phishing"] {
            flags.push(' ');
            flags.push_str(k);
        }
        for k in &keywords {
            if !flags.split(' ').any(|f| f.eq_ignore_ascii_case(k)) {
                flags.push(' ');
                flags.push_str(k);
            }
        }
        self.untagged(&format!("FLAGS ({flags})"));
        self.untagged(&format!(
            "OK [PERMANENTFLAGS ({})] Flags permitted",
            if readonly { String::new() } else { format!("{flags} \\*") }
        ));
        self.untagged(&format!("{} EXISTS", uids.len()));
        self.untagged("0 RECENT");
        if let Some(u) = first_unseen {
            if let Ok(i) = uids.binary_search(&u) {
                self.untagged(&format!("OK [UNSEEN {}] First unseen", i + 1));
            }
        }
        self.untagged(&format!("OK [UIDVALIDITY {}] UIDs valid", status.uidvalidity));
        self.untagged(&format!("OK [UIDNEXT {}] Predicted next UID", status.uidnext));
        let mbname = mb.name.clone();
        self.sel = Some(Selected { mb, readonly, uids, modseq: status.highest_modseq, pending_expunge: Vec::new() });
        self.state = State::Selected;
        self.ctx.registry.update(self.id, |c| c.mailbox = Some(mbname));
        ok(format!(
            "[{}] {} completed",
            if readonly { "READ-ONLY" } else { "READ-WRITE" },
            if readonly { "EXAMINE" } else { "SELECT" }
        ))
    }

    fn list(
        &mut self,
        reference: &str,
        patterns: &[String],
        subscribed_only: bool,
        special_use_only: bool,
        lsub: bool,
    ) -> CmdResult {
        let verb = if lsub { "LSUB" } else { "LIST" };
        if patterns.len() == 1 && patterns[0].is_empty() {
            self.untagged(&format!("{verb} (\\Noselect) \"/\" \"\""));
            return ok(format!("{verb} completed"));
        }
        let mailboxes = self.ctx.store.list_mailboxes(self.acct())?;
        let names: std::collections::HashSet<&str> = mailboxes.iter().map(|m| m.name.as_str()).collect();
        let mut lines = Vec::new();
        for mb in &mailboxes {
            let has_children = mailboxes.iter().any(|o| {
                o.name.len() > mb.name.len() && o.name.starts_with(&mb.name) && o.name.as_bytes()[mb.name.len()] == b'/'
            });
            let matched = patterns.iter().any(|pat| {
                let mut full = format!("{reference}{pat}");
                // INBOX is case-insensitive.
                if full.is_char_boundary(5) && full.len() >= 5 && full[..5].eq_ignore_ascii_case("INBOX") {
                    full = format!("INBOX{}", &full[5..]);
                }
                let p: Vec<char> = full.chars().collect();
                let n: Vec<char> = mb.name.chars().collect();
                wildcard_match(&p, &n)
            });
            if !matched {
                continue;
            }
            if subscribed_only && !mb.subscribed {
                continue;
            }
            if special_use_only && mb.special_use.is_none() {
                continue;
            }
            let mut attrs = vec![if has_children { "\\HasChildren" } else { "\\HasNoChildren" }.to_string()];
            if let Some(su) = &mb.special_use {
                attrs.push(su.clone());
            }
            if subscribed_only && !lsub {
                attrs.push("\\Subscribed".into());
            }
            lines.push(format!("{verb} ({}) \"/\" {}", attrs.join(" "), quoted(&mutf7::encode(&mb.name))));
        }
        let _ = names;
        for l in lines {
            self.untagged(&l);
        }
        ok(format!("{verb} completed"))
    }

    fn status(&mut self, name: &str, items: &[String]) -> CmdResult {
        let store = self.ctx.store.clone();
        let mb = match store.mailbox(self.acct(), name)? {
            Some(m) => m,
            None => return no("[NONEXISTENT] Mailbox doesn't exist"),
        };
        let st = blocking(|| store.status(mb.id))?;
        let mut parts = Vec::new();
        for it in items {
            match it.as_str() {
                "MESSAGES" => parts.push(format!("MESSAGES {}", st.messages)),
                "RECENT" => parts.push("RECENT 0".into()),
                "UIDNEXT" => parts.push(format!("UIDNEXT {}", st.uidnext)),
                "UIDVALIDITY" => parts.push(format!("UIDVALIDITY {}", st.uidvalidity)),
                "UNSEEN" => parts.push(format!("UNSEEN {}", st.unseen)),
                "SIZE" => parts.push(format!("SIZE {}", st.size)),
                "HIGHESTMODSEQ" => parts.push(format!("HIGHESTMODSEQ {}", st.highest_modseq)),
                other => return bad(format!("Unknown STATUS item {other}")),
            }
        }
        self.untagged(&format!("STATUS {} ({})", quoted(&mutf7::encode(&mb.name)), parts.join(" ")));
        ok("STATUS completed")
    }

    // ------------------------------------------------------------ messages

    /// Resolve a sequence set to (seq, uid) pairs, sorted by sequence.
    pub(crate) fn resolve(&self, set: &SeqSet, uid_mode: bool) -> Result<Vec<(u32, u32)>, String> {
        let sel = self.sel.as_ref().ok_or("No mailbox selected")?;
        let uids = &sel.uids;
        let n = uids.len() as u32;
        let mut out: Vec<(u32, u32)> = Vec::new();
        if uid_mode {
            let star = uids.last().copied().unwrap_or(0);
            for (a, b) in &set.0 {
                let a = match a {
                    parser::SeqNum::Num(x) => *x,
                    parser::SeqNum::Star => star,
                };
                let b = match b {
                    parser::SeqNum::Num(x) => *x,
                    parser::SeqNum::Star => star,
                };
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                let start = uids.partition_point(|&u| u < lo);
                let end = uids.partition_point(|&u| u <= hi);
                for i in start..end {
                    out.push((i as u32 + 1, uids[i]));
                }
            }
        } else {
            // Explicit numbers beyond the mailbox are an error, but ranges
            // involving `*` (e.g. `1:*` on an empty mailbox) are clamped.
            let explicit_max = set
                .0
                .iter()
                .filter(|(a, b)| !matches!(a, parser::SeqNum::Star) && !matches!(b, parser::SeqNum::Star))
                .flat_map(|(a, b)| [a, b])
                .filter_map(|x| match x {
                    parser::SeqNum::Num(v) => Some(*v),
                    parser::SeqNum::Star => None,
                })
                .max()
                .unwrap_or(0);
            if explicit_max > n {
                return Err("Invalid message sequence number".into());
            }
            for (a, b) in &set.0 {
                let a = match a {
                    parser::SeqNum::Num(x) => *x,
                    parser::SeqNum::Star => n,
                };
                let b = match b {
                    parser::SeqNum::Num(x) => *x,
                    parser::SeqNum::Star => n,
                };
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                if lo == 0 {
                    continue;
                }
                for s in lo..=hi.min(n) {
                    out.push((s, uids[s as usize - 1]));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    fn expunge(&mut self, uids: Option<&SeqSet>) -> CmdResult {
        let sel = self.sel.as_ref().unwrap();
        if sel.readonly {
            return no("[READ-ONLY] Mailbox is read-only");
        }
        let id = sel.mb.id;
        let only: Option<Vec<u32>> = match uids {
            Some(set) => match self.resolve(set, true) {
                Ok(v) => Some(v.into_iter().map(|(_, u)| u).collect()),
                Err(e) => return bad(e),
            },
            None => None,
        };
        let store = self.ctx.store.clone();
        let removed = match blocking(|| store.expunge(id, only.as_deref())) {
            Ok(r) => r,
            Err(e) => return store_err(e),
        };
        self.announce_expunges(&removed);
        ok("EXPUNGE completed")
    }

    /// Remove uids from the session view, emitting `* n EXPUNGE`.
    pub(crate) fn announce_expunges(&mut self, uids: &[u32]) {
        let mut lines = Vec::new();
        if let Some(sel) = self.sel.as_mut() {
            let mut sorted: Vec<u32> = uids.to_vec();
            sorted.sort_unstable();
            for u in sorted.iter().rev() {
                if let Ok(i) = sel.uids.binary_search(u) {
                    sel.uids.remove(i);
                    lines.push(format!("{} EXPUNGE", i + 1));
                }
            }
        }
        for l in lines {
            self.untagged(&l);
        }
    }

    fn store(&mut self, uid_mode: bool, set: &SeqSet, mode: StoreMode, silent: bool, flags: &[String]) -> CmdResult {
        let sel = self.sel.as_ref().unwrap();
        if sel.readonly {
            return no("[READ-ONLY] Mailbox is read-only");
        }
        let id = sel.mb.id;
        let before = sel.modseq;
        let targets = match self.resolve(set, uid_mode) {
            Ok(t) => t,
            Err(e) => return bad(e),
        };
        let uids: Vec<u32> = targets.iter().map(|(_, u)| *u).collect();
        let op = match mode {
            StoreMode::Replace => FlagOp::Replace,
            StoreMode::Add => FlagOp::Add,
            StoreMode::Remove => FlagOp::Remove,
        };
        let flags: Vec<String> =
            flags.iter().filter(|f| *f != "\\*" && !f.eq_ignore_ascii_case("\\Recent")).cloned().collect();
        let store = self.ctx.store.clone();
        let result = match blocking(|| store.set_flags(id, &uids, op, &flags)) {
            Ok(r) => r,
            Err(e) => return store_err(e),
        };
        // If nobody else changed the mailbox meanwhile, our own change does
        // not need to be reported again by the next sync.
        if let Ok(Some(mb)) = self.ctx.store.mailbox_by_id(id) {
            if mb.highest_modseq <= before + 1 {
                if let Some(s) = self.sel.as_mut() {
                    s.modseq = mb.highest_modseq;
                }
            }
        }
        if !silent {
            let map: std::collections::HashMap<u32, u32> = targets.iter().map(|(s, u)| (*u, *s)).collect();
            let mut lines = Vec::new();
            for (u, f) in result {
                if let Some(seq) = map.get(&u) {
                    let uidpart = if uid_mode { format!(" UID {u}") } else { String::new() };
                    lines.push(format!("{seq} FETCH (FLAGS ({}){uidpart})", f.join(" ")));
                }
            }
            for l in lines {
                self.untagged(&l);
            }
        }
        ok("STORE completed")
    }

    fn copy_move(&mut self, uid_mode: bool, set: &SeqSet, dest: &str, is_move: bool) -> CmdResult {
        let sel = self.sel.as_ref().unwrap();
        if is_move && sel.readonly {
            return no("[READ-ONLY] Mailbox is read-only");
        }
        let src_id = sel.mb.id;
        let store = self.ctx.store.clone();
        let dst = match store.mailbox(self.acct(), dest)? {
            Some(m) => m,
            None => return no("[TRYCREATE] Destination mailbox doesn't exist"),
        };
        let targets = match self.resolve(set, uid_mode) {
            Ok(t) => t,
            Err(e) => return bad(e),
        };
        if targets.is_empty() {
            return ok(if is_move { "No messages moved" } else { "No messages copied" });
        }
        let uids: Vec<u32> = targets.iter().map(|(_, u)| *u).collect();
        let res = if is_move {
            blocking(|| store.move_messages(src_id, &uids, dst.id))
        } else {
            blocking(|| store.copy_messages(src_id, &uids, dst.id))
        };
        let (uv, map) = match res {
            Ok(r) => r,
            Err(e) => return store_err(e),
        };
        if map.is_empty() {
            return ok("Done");
        }
        let src: Vec<u32> = map.iter().map(|(s, _)| *s).collect();
        let dstu: Vec<u32> = map.iter().map(|(_, d)| *d).collect();
        let code = format!("COPYUID {uv} {} {}", compress_set(&src), compress_set(&dstu));
        if is_move {
            self.untagged(&format!("OK [{code}] Moved"));
            self.announce_expunges(&src);
            ok("MOVE completed")
        } else {
            ok(format!("[{code}] COPY completed"))
        }
    }

    // ---------------------------------------------------------------- sync

    /// Report changes made by other sessions (new messages, flag changes
    /// and – when allowed – expunges).
    pub(crate) fn sync(&mut self, allow_expunge: bool) -> anyhow::Result<()> {
        let Some(sel) = self.sel.as_ref() else { return Ok(()) };
        let id = sel.mb.id;
        let store = self.ctx.store.clone();
        let mb = match store.mailbox_by_id(id)? {
            Some(m) => m,
            None => {
                // Mailbox deleted underneath us.
                self.untagged("BYE Selected mailbox was deleted");
                self.state = State::Logout;
                return Ok(());
            }
        };
        let sel = self.sel.as_mut().unwrap();
        sel.mb.name = mb.name.clone();
        sel.mb.dir = mb.dir.clone();
        let mut lines: Vec<String> = Vec::new();
        if mb.highest_modseq != sel.modseq {
            let (expunged, changed) = blocking(|| store.changes_since(id, sel.modseq))?;
            sel.modseq = mb.highest_modseq;
            for u in expunged {
                if sel.uids.binary_search(&u).is_ok() && !sel.pending_expunge.contains(&u) {
                    sel.pending_expunge.push(u);
                }
            }
            let max_known = sel.uids.last().copied().unwrap_or(0);
            let mut new_count = 0;
            for (u, flags) in changed {
                if u > max_known {
                    sel.uids.push(u);
                    new_count += 1;
                } else if let Ok(i) = sel.uids.binary_search(&u) {
                    lines.push(format!("{} FETCH (UID {u} FLAGS ({}))", i + 1, flags.join(" ")));
                }
            }
            if new_count > 0 {
                sel.uids.sort_unstable();
                lines.insert(0, format!("{} EXISTS", sel.uids.len()));
            }
        }
        let pending = if allow_expunge { std::mem::take(&mut sel.pending_expunge) } else { Vec::new() };
        let exists_line = lines.first().filter(|l| l.ends_with("EXISTS")).cloned();
        if !pending.is_empty() {
            // Announce expunges first, then the remaining updates with
            // sequence numbers recomputed after the removal.
            self.announce_expunges(&pending);
            let sel = self.sel.as_ref().unwrap();
            let mut relines = Vec::new();
            if exists_line.is_some() {
                relines.push(format!("{} EXISTS", sel.uids.len()));
            }
            for l in lines.iter().filter(|l| l.contains(" FETCH ")) {
                // recompute seq from the UID in the line
                if let Some(u) =
                    l.split("UID ").nth(1).and_then(|r| r.split(' ').next()).and_then(|v| v.parse::<u32>().ok())
                {
                    if let Some(seq) = sel.seq_of(u) {
                        let rest = l.split_once(' ').map(|x| x.1).unwrap_or("");
                        relines.push(format!("{seq} {rest}"));
                    }
                }
            }
            lines = relines;
        }
        for l in lines {
            self.untagged(&l);
        }
        Ok(())
    }

    // ---------------------------------------------------------------- idle

    async fn idle(&mut self, tag: &str) -> CmdResult {
        if self.state == State::Selected {
            self.sync(true)?;
        }
        self.push("+ idling\r\n");
        self.flush().await?;
        self.ctx.registry.update(self.id, |c| c.idle = true);
        // Drain stale events.
        while self.events.try_recv().is_ok() {}
        let mut tick = tokio::time::interval(Duration::from_secs(20));
        tick.tick().await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30 * 60);
        let result = loop {
            tokio::select! {
                line = self.conn.read_line(MAX_LINE) => {
                    match line? {
                        None => anyhow::bail!("connection closed during IDLE"),
                        Some(l) => {
                            let s = String::from_utf8_lossy(&l).trim().to_ascii_uppercase();
                            if s == "DONE" {
                                break None;
                            }
                            break Some(format!("{tag} BAD Expected DONE\r\n"));
                        }
                    }
                }
                ev = self.events.recv() => {
                    let relevant = match ev {
                        Ok(e) => self.sel.as_ref().map(|s| s.mb.id == e.mailbox_id).unwrap_or(false),
                        Err(broadcast::error::RecvError::Lagged(_)) => true,
                        Err(broadcast::error::RecvError::Closed) => false,
                    };
                    if relevant && self.state == State::Selected {
                        self.sync(true)?;
                        self.flush().await?;
                    }
                }
                _ = tick.tick() => {
                    // Catch changes made by other processes (CLI, restore).
                    if self.state == State::Selected {
                        self.sync(true)?;
                        self.flush().await?;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {
                    self.untagged("BYE IDLE timeout");
                    self.state = State::Logout;
                    break Some(String::new());
                }
            }
            if self.state == State::Logout {
                break Some(String::new());
            }
        };
        self.ctx.registry.update(self.id, |c| c.idle = false);
        match result {
            None => {
                if self.state == State::Selected {
                    self.sync(true)?;
                }
                self.push(&format!("{tag} OK IDLE terminated\r\n"));
            }
            Some(s) => self.push(&s),
        }
        self.flush().await?;
        Ok(Outcome::Sent)
    }
}

/// Detect `{n}` / `{n+}` at the end of a line.
fn literal_suffix(line: &[u8]) -> Option<(usize, bool)> {
    let mut l = line;
    while let Some((&last, rest)) = l.split_last() {
        if last == b'\n' || last == b'\r' {
            l = rest;
        } else {
            break;
        }
    }
    if !l.ends_with(b"}") {
        return None;
    }
    let open = l.iter().rposition(|&c| c == b'{')?;
    let mut inner = &l[open + 1..l.len() - 1];
    let nonsync = inner.ends_with(b"+");
    if nonsync {
        inner = &inner[..inner.len() - 1];
    }
    if inner.is_empty() || !inner.iter().all(|c| c.is_ascii_digit()) || inner.len() > 12 {
        return None;
    }
    let n: usize = std::str::from_utf8(inner).ok()?.parse().ok()?;
    Some((n, nonsync))
}

fn redact(line: &[u8]) -> String {
    let s = String::from_utf8_lossy(line).to_string();
    let upper = s.to_ascii_uppercase();
    let mut words = upper.split_whitespace();
    let _tag = words.next();
    match words.next() {
        Some("LOGIN") | Some("AUTHENTICATE") => {
            let keep: Vec<&str> = s.split_whitespace().take(3).collect();
            format!("{} ***", keep.join(" "))
        }
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets() {
        assert_eq!(compress_set(&[1, 2, 3, 5, 7, 8]), "1:3,5,7:8");
        assert_eq!(compress_set(&[4]), "4");
    }

    #[test]
    fn wildcards() {
        let m = |p: &str, n: &str| wildcard_match(&p.chars().collect::<Vec<_>>(), &n.chars().collect::<Vec<_>>());
        assert!(m("*", "a/b/c"));
        assert!(m("%", "INBOX"));
        assert!(!m("%", "a/b"));
        assert!(m("a/%", "a/b"));
        assert!(!m("a/%", "a/b/c"));
        assert!(m("a*", "a/b/c"));
        assert!(m("INBOX", "INBOX"));
    }

    #[test]
    fn literal_detection() {
        assert_eq!(literal_suffix(b"a LOGIN {5}\r\n"), Some((5, false)));
        assert_eq!(literal_suffix(b"a APPEND x {123+}\r\n"), Some((123, true)));
        assert_eq!(literal_suffix(b"a NOOP\r\n"), None);
    }
}
