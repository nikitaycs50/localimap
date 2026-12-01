//! Mail storage: Maildir files on disk + a SQLite index.
//!
//! Layout (relative to the mail directory):
//!
//! ```text
//! <account>/INBOX/{cur,new,tmp}
//! <account>/Work/{cur,new,tmp}
//! <account>/Work/Projects/{cur,new,tmp}
//! ```
//!
//! Every message is a plain RFC 5322 file in `cur/` named
//! `<unique>:2,<flags>` (standard Maildir), so the mail directory remains
//! a perfectly usable backup even without LocalIMAP. The SQLite database
//! keeps IMAP UIDs, keywords and cached ENVELOPE/BODYSTRUCTURE data.

use crate::mime;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

pub const DELIM: char = '/';

pub const SYSTEM_FLAGS: [&str; 5] = ["\\Answered", "\\Flagged", "\\Deleted", "\\Seen", "\\Draft"];

pub const DEFAULT_MAILBOXES: [(&str, Option<&str>); 6] = [
    ("INBOX", None),
    ("Drafts", Some("\\Drafts")),
    ("Sent", Some("\\Sent")),
    ("Archive", Some("\\Archive")),
    ("Junk", Some("\\Junk")),
    ("Trash", Some("\\Trash")),
];

#[derive(Debug)]
pub enum StoreError {
    NotFound(String),
    AlreadyExists(String),
    HasChildren(String),
    Invalid(String),
    Other(anyhow::Error),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound(s) => write!(f, "{s}"),
            StoreError::AlreadyExists(s) => write!(f, "{s}"),
            StoreError::HasChildren(s) => write!(f, "{s}"),
            StoreError::Invalid(s) => write!(f, "{s}"),
            StoreError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Other(e.into())
    }
}
impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Other(e.into())
    }
}
impl From<anyhow::Error> for StoreError {
    fn from(e: anyhow::Error) -> Self {
        StoreError::Other(e)
    }
}

pub type SResult<T> = Result<T, StoreError>;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Account {
    pub id: i64,
    pub username: String,
    pub dir: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct AccountStats {
    pub mailboxes: u64,
    pub messages: u64,
    pub unseen: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
pub struct Mailbox {
    pub id: i64,
    #[allow(dead_code)]
    pub account_id: i64,
    pub name: String,
    pub dir: String,
    pub uidvalidity: u32,
    pub uidnext: u32,
    pub highest_modseq: u64,
    pub subscribed: bool,
    pub special_use: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MailboxStatus {
    pub messages: u32,
    pub unseen: u32,
    pub uidnext: u32,
    pub uidvalidity: u32,
    pub size: u64,
    pub highest_modseq: u64,
}

#[derive(Debug, Clone)]
pub struct MsgRow {
    pub uid: u32,
    pub flags: Vec<String>,
    pub internal_date: i64,
    pub size: u64,
    pub file: String,
    pub modseq: u64,
    pub sent_day: i64,
    pub envelope: Option<Vec<u8>>,
    pub bodystructure: Option<Vec<u8>>,
    pub body: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FlagOp {
    Replace,
    Add,
    Remove,
}

#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct ReindexReport {
    pub mailboxes_added: u64,
    pub messages_imported: u64,
    pub messages_removed: u64,
}

/// Change notification: the given mailbox changed.
#[derive(Debug, Clone, Copy)]
pub struct MailboxEvent {
    pub mailbox_id: i64,
}

pub struct Store {
    conn: Mutex<Connection>,
    mail_root: PathBuf,
    events: broadcast::Sender<MailboxEvent>,
    counter: AtomicU64,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS accounts(
    id INTEGER PRIMARY KEY,
    username TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    dir TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS mailboxes(
    id INTEGER PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    dir TEXT NOT NULL,
    uidvalidity INTEGER NOT NULL,
    uidnext INTEGER NOT NULL DEFAULT 1,
    highest_modseq INTEGER NOT NULL DEFAULT 1,
    subscribed INTEGER NOT NULL DEFAULT 1,
    special_use TEXT,
    created_at INTEGER NOT NULL,
    UNIQUE(account_id, name)
);
CREATE TABLE IF NOT EXISTS messages(
    id INTEGER PRIMARY KEY,
    mailbox_id INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    uid INTEGER NOT NULL,
    file TEXT NOT NULL,
    flags TEXT NOT NULL DEFAULT '',
    internal_date INTEGER NOT NULL,
    size INTEGER NOT NULL,
    modseq INTEGER NOT NULL,
    message_id TEXT,
    sent_day INTEGER NOT NULL DEFAULT 0,
    envelope BLOB,
    bodystructure BLOB,
    body BLOB,
    UNIQUE(mailbox_id, uid)
);
CREATE INDEX IF NOT EXISTS messages_modseq ON messages(mailbox_id, modseq);
CREATE INDEX IF NOT EXISTS messages_msgid ON messages(message_id);
CREATE TABLE IF NOT EXISTS expunged(
    mailbox_id INTEGER NOT NULL,
    uid INTEGER NOT NULL,
    modseq INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS expunged_mb ON expunged(mailbox_id, modseq);
"#;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Canonicalise a flag. System flags get their canonical casing, `\Recent`
/// and unknown system flags are dropped, keywords are kept verbatim.
pub fn normalize_flag(f: &str) -> Option<String> {
    if f.starts_with('\\') {
        SYSTEM_FLAGS.iter().find(|s| s.eq_ignore_ascii_case(f)).map(|s| s.to_string())
    } else if f.is_empty() || f.chars().any(|c| c.is_whitespace() || c.is_control() || "(){%*\"\\]".contains(c)) {
        None
    } else {
        Some(f.to_string())
    }
}

pub fn has_flag(flags: &[String], f: &str) -> bool {
    flags.iter().any(|x| x.eq_ignore_ascii_case(f))
}

fn flags_to_text(flags: &[String]) -> String {
    flags.join(" ")
}

fn text_to_flags(t: &str) -> Vec<String> {
    t.split_whitespace().map(|s| s.to_string()).collect()
}

fn canonical_flags(flags: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in flags {
        if let Some(n) = normalize_flag(f) {
            if !has_flag(&out, &n) {
                out.push(n);
            }
        }
    }
    out
}

/// Maildir info letters (`:2,<letters>`) for a flag set.
fn maildir_letters(flags: &[String]) -> String {
    let mut l = Vec::new();
    if has_flag(flags, "\\Draft") {
        l.push('D');
    }
    if has_flag(flags, "\\Flagged") {
        l.push('F');
    }
    if has_flag(flags, "$Forwarded") {
        l.push('P');
    }
    if has_flag(flags, "\\Answered") {
        l.push('R');
    }
    if has_flag(flags, "\\Seen") {
        l.push('S');
    }
    if has_flag(flags, "\\Deleted") {
        l.push('T');
    }
    l.into_iter().collect()
}

fn flags_from_maildir_name(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some((_, info)) = name.rsplit_once(":2,") {
        for c in info.chars() {
            let f = match c {
                'D' => "\\Draft",
                'F' => "\\Flagged",
                'P' => "$Forwarded",
                'R' => "\\Answered",
                'S' => "\\Seen",
                'T' => "\\Deleted",
                _ => continue,
            };
            out.push(f.to_string());
        }
    }
    out
}

fn base_name(file: &str) -> &str {
    file.rsplit_once(":2,").map(|(b, _)| b).unwrap_or(file)
}

fn file_with_flags(file: &str, flags: &[String]) -> String {
    format!("{}:2,{}", base_name(file), maildir_letters(flags))
}

/// Escape one mailbox-name component into a safe directory name.
pub fn escape_component(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for (i, ch) in name.chars().enumerate() {
        let bad = matches!(ch, '%' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '/')
            || ch.is_control()
            || (i == 0 && ch == '.');
        if bad {
            let mut buf = [0u8; 4];
            for b in ch.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(ch);
        }
    }
    if ["cur", "new", "tmp"].contains(&out.to_ascii_lowercase().as_str()) {
        out = format!("%{:02X}{}", out.as_bytes()[0], &out[1..]);
    }
    out
}

pub fn unescape_component(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Normalise a mailbox name: `inbox` → `INBOX`, trims a trailing delimiter.
pub fn normalize_mailbox_name(name: &str) -> String {
    let name = name.strip_suffix(DELIM).unwrap_or(name);
    let mut parts: Vec<&str> = name.split(DELIM).collect();
    if parts.first().map(|p| p.eq_ignore_ascii_case("INBOX")).unwrap_or(false) {
        parts[0] = "INBOX";
    }
    parts.join("/")
}

pub fn validate_mailbox_name(name: &str) -> SResult<()> {
    if name.is_empty() || name.len() > 1000 {
        return Err(StoreError::Invalid("Invalid mailbox name".into()));
    }
    for comp in name.split(DELIM) {
        if comp.is_empty() || comp.chars().any(|c| c.is_control()) || comp == "." || comp == ".." {
            return Err(StoreError::Invalid(format!("Invalid mailbox name: {name}")));
        }
    }
    Ok(())
}

pub fn validate_username(u: &str) -> SResult<()> {
    if u.is_empty() || u.len() > 64 {
        return Err(StoreError::Invalid("Username must be 1-64 characters".into()));
    }
    if !u.chars().all(|c| c.is_ascii_alphanumeric() || "._@+-".contains(c)) {
        return Err(StoreError::Invalid("Username may only contain letters, digits and . _ @ + -".into()));
    }
    Ok(())
}

pub fn hash_password(pw: &str) -> anyhow::Result<String> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    use rand::RngCore;
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let salt = SaltString::encode_b64(&salt).map_err(|e| anyhow::anyhow!("{e}"))?;
    let h = argon2::Argon2::default().hash_password(pw.as_bytes(), &salt).map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(h.to_string())
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    match PasswordHash::new(hash) {
        Ok(h) => argon2::Argon2::default().verify_password(pw.as_bytes(), &h).is_ok(),
        Err(_) => false,
    }
}

/// Information extracted from a message at ingest time.
struct Ingest {
    envelope: Vec<u8>,
    bodystructure: Vec<u8>,
    body: Vec<u8>,
    message_id: Option<String>,
    sent_day: i64,
}

fn analyze(data: &[u8]) -> Ingest {
    let p = mime::parse(data);
    let message_id = p.header_str("message-id").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let sent_day = p
        .header_str("date")
        .and_then(|d| crate::dates::parse_rfc2822(&d))
        .map(|dt| crate::dates::day_number(dt.date_naive()))
        .unwrap_or(0);
    Ingest {
        envelope: mime::envelope(&p),
        bodystructure: mime::body_structure(&p, data, true),
        body: mime::body_structure(&p, data, false),
        message_id,
        sent_day,
    }
}

impl Store {
    pub fn open(db_path: &Path, mail_root: &Path) -> anyhow::Result<Arc<Store>> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::create_dir_all(mail_root)?;
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(std::time::Duration::from_secs(30))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA)?;
        let (tx, _) = broadcast::channel(1024);
        Ok(Arc::new(Store {
            conn: Mutex::new(conn),
            mail_root: mail_root.to_path_buf(),
            events: tx,
            counter: AtomicU64::new(0),
        }))
    }

    #[allow(dead_code)]
    pub fn mail_root(&self) -> &Path {
        &self.mail_root
    }

    pub fn subscribe(&self) -> broadcast::Receiver<MailboxEvent> {
        self.events.subscribe()
    }

    fn notify(&self, mailbox_id: i64) {
        let _ = self.events.send(MailboxEvent { mailbox_id });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn tmp_dir(&self) -> PathBuf {
        self.mail_root.join(".localimap-tmp")
    }

    fn unique_name(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let r: u32 = rand::random();
        format!("{}.M{}P{}Q{}R{:08x}.localimap", t.as_secs(), t.subsec_micros(), std::process::id(), n, r)
    }

    pub fn mailbox_path(&self, mb: &Mailbox) -> PathBuf {
        self.mail_root.join(&mb.dir)
    }

    pub fn message_path(&self, mb: &Mailbox, file: &str) -> PathBuf {
        self.mail_root.join(&mb.dir).join("cur").join(file)
    }

    fn next_uidvalidity(conn: &Connection) -> SResult<u32> {
        let last: Option<String> =
            conn.query_row("SELECT value FROM meta WHERE key='last_uidvalidity'", [], |r| r.get(0)).optional()?;
        let last: u32 = last.and_then(|s| s.parse().ok()).unwrap_or(0);
        let now = (now() as u64 & 0xffff_ffff) as u32;
        let v = if now > last { now } else { last.wrapping_add(1).max(1) };
        conn.execute(
            "INSERT INTO meta(key,value) VALUES('last_uidvalidity',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![v.to_string()],
        )?;
        Ok(v)
    }

    // ---------------------------------------------------------------- accounts

    fn row_account(r: &rusqlite::Row) -> rusqlite::Result<Account> {
        Ok(Account { id: r.get(0)?, username: r.get(1)?, dir: r.get(2)?, created_at: r.get(3)? })
    }

    pub fn create_account(&self, username: &str, password: &str) -> SResult<Account> {
        let hash = hash_password(password)?;
        self.create_account_with_hash(username, &hash)
    }

    pub fn create_account_with_hash(&self, username: &str, hash: &str) -> SResult<Account> {
        validate_username(username)?;
        let acct = {
            let mut conn = self.lock();
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let exists: Option<i64> = tx
                .query_row("SELECT id FROM accounts WHERE username=?1", params![username], |r| r.get(0))
                .optional()?;
            if exists.is_some() {
                return Err(StoreError::AlreadyExists(format!("Account '{username}' already exists")));
            }
            // Pick a directory that is not in use (case-insensitively).
            let base = escape_component(&username.to_ascii_lowercase());
            let mut dir = base.clone();
            let mut n = 2;
            loop {
                let taken: Option<i64> = tx
                    .query_row("SELECT id FROM accounts WHERE dir=?1 COLLATE NOCASE", params![dir], |r| r.get(0))
                    .optional()?;
                if taken.is_none() && !self.mail_root.join(&dir).exists() {
                    break;
                }
                dir = format!("{base}~{n}");
                n += 1;
            }
            tx.execute(
                "INSERT INTO accounts(username,password_hash,dir,created_at) VALUES(?1,?2,?3,?4)",
                params![username, hash, dir, now()],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            Account { id, username: username.to_string(), dir, created_at: now() }
        };
        std::fs::create_dir_all(self.mail_root.join(&acct.dir))?;
        for (name, special) in DEFAULT_MAILBOXES {
            match self.create_mailbox(acct.id, name, special) {
                Ok(_) | Err(StoreError::AlreadyExists(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(acct)
    }

    pub fn list_accounts(&self) -> SResult<Vec<Account>> {
        let conn = self.lock();
        let mut st = conn.prepare("SELECT id,username,dir,created_at FROM accounts ORDER BY username")?;
        let rows = st.query_map([], Self::row_account)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn account(&self, username: &str) -> SResult<Option<Account>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT id,username,dir,created_at FROM accounts WHERE username=?1",
                params![username],
                Self::row_account,
            )
            .optional()?)
    }

    pub fn account_password_hash(&self, username: &str) -> SResult<Option<String>> {
        let conn = self.lock();
        Ok(conn
            .query_row("SELECT password_hash FROM accounts WHERE username=?1", params![username], |r| r.get(0))
            .optional()?)
    }

    /// Check credentials. Runs the (deliberately slow) hash outside the lock.
    pub fn verify_login(&self, username: &str, password: &str) -> SResult<Option<Account>> {
        let row: Option<(Account, String)> = {
            let conn = self.lock();
            conn.query_row(
                "SELECT id,username,dir,created_at,password_hash FROM accounts WHERE username=?1",
                params![username],
                |r| Ok((Self::row_account(r)?, r.get(4)?)),
            )
            .optional()?
        };
        match row {
            Some((acct, hash)) if verify_password(password, &hash) => Ok(Some(acct)),
            _ => Ok(None),
        }
    }

    pub fn set_password(&self, username: &str, password: &str) -> SResult<()> {
        let hash = hash_password(password)?;
        let conn = self.lock();
        let n = conn.execute("UPDATE accounts SET password_hash=?1 WHERE username=?2", params![hash, username])?;
        if n == 0 {
            return Err(StoreError::NotFound(format!("No account '{username}'")));
        }
        Ok(())
    }

    pub fn delete_account(&self, username: &str, remove_files: bool) -> SResult<()> {
        let acct = self.account(username)?.ok_or_else(|| StoreError::NotFound(format!("No account '{username}'")))?;
        let ids: Vec<i64> = {
            let conn = self.lock();
            let mut st = conn.prepare("SELECT id FROM mailboxes WHERE account_id=?1")?;
            let ids = st.query_map(params![acct.id], |r| r.get(0))?.collect::<Result<Vec<i64>, _>>()?;
            drop(st);
            conn.execute("DELETE FROM accounts WHERE id=?1", params![acct.id])?;
            for id in &ids {
                conn.execute("DELETE FROM expunged WHERE mailbox_id=?1", params![id])?;
            }
            ids
        };
        for id in ids {
            self.notify(id);
        }
        if remove_files {
            let p = self.mail_root.join(&acct.dir);
            if p.exists() {
                std::fs::remove_dir_all(p)?;
            }
        }
        Ok(())
    }

    pub fn account_stats(&self, account_id: i64) -> SResult<AccountStats> {
        let conn = self.lock();
        let mailboxes: i64 =
            conn.query_row("SELECT COUNT(*) FROM mailboxes WHERE account_id=?1", params![account_id], |r| r.get(0))?;
        let (messages, bytes, unseen): (i64, i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(m.size),0),
                    COALESCE(SUM(CASE WHEN instr(m.flags,'\\Seen')=0 THEN 1 ELSE 0 END),0)
             FROM messages m JOIN mailboxes b ON m.mailbox_id=b.id WHERE b.account_id=?1",
            params![account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok(AccountStats {
            mailboxes: mailboxes as u64,
            messages: messages as u64,
            unseen: unseen as u64,
            bytes: bytes as u64,
        })
    }

    // --------------------------------------------------------------- mailboxes

    fn row_mailbox(r: &rusqlite::Row) -> rusqlite::Result<Mailbox> {
        Ok(Mailbox {
            id: r.get(0)?,
            account_id: r.get(1)?,
            name: r.get(2)?,
            dir: r.get(3)?,
            uidvalidity: r.get::<_, i64>(4)? as u32,
            uidnext: r.get::<_, i64>(5)? as u32,
            highest_modseq: r.get::<_, i64>(6)? as u64,
            subscribed: r.get::<_, i64>(7)? != 0,
            special_use: r.get(8)?,
        })
    }

    const MB_COLS: &'static str = "id,account_id,name,dir,uidvalidity,uidnext,highest_modseq,subscribed,special_use";

    pub fn list_mailboxes(&self, account_id: i64) -> SResult<Vec<Mailbox>> {
        let conn = self.lock();
        let mut st = conn.prepare_cached(&format!(
            "SELECT {} FROM mailboxes WHERE account_id=?1 ORDER BY CASE WHEN name='INBOX' THEN 0 ELSE 1 END, name",
            Self::MB_COLS
        ))?;
        let rows = st.query_map(params![account_id], Self::row_mailbox)?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    fn mailbox_locked(conn: &Connection, account_id: i64, name: &str) -> SResult<Option<Mailbox>> {
        Ok(conn
            .query_row(
                &format!("SELECT {} FROM mailboxes WHERE account_id=?1 AND name=?2", Self::MB_COLS),
                params![account_id, name],
                Self::row_mailbox,
            )
            .optional()?)
    }

    pub fn mailbox(&self, account_id: i64, name: &str) -> SResult<Option<Mailbox>> {
        let name = normalize_mailbox_name(name);
        let conn = self.lock();
        Self::mailbox_locked(&conn, account_id, &name)
    }

    pub fn mailbox_by_id(&self, id: i64) -> SResult<Option<Mailbox>> {
        let conn = self.lock();
        Ok(conn
            .query_row(&format!("SELECT {} FROM mailboxes WHERE id=?1", Self::MB_COLS), params![id], Self::row_mailbox)
            .optional()?)
    }

    pub fn special_mailbox(&self, account_id: i64, special: &str) -> SResult<Option<Mailbox>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                &format!(
                    "SELECT {} FROM mailboxes WHERE account_id=?1 AND special_use=?2 ORDER BY id LIMIT 1",
                    Self::MB_COLS
                ),
                params![account_id, special],
                Self::row_mailbox,
            )
            .optional()?)
    }

    /// Pick a directory for a new mailbox under `parent_dir`.
    fn pick_dir(&self, conn: &Connection, account_id: i64, parent_dir: &str, leaf: &str) -> SResult<String> {
        let base = format!("{}/{}", parent_dir, escape_component(leaf));
        let mut dir = base.clone();
        let mut n = 2;
        loop {
            let taken: Option<i64> = conn
                .query_row(
                    "SELECT id FROM mailboxes WHERE account_id=?1 AND dir=?2 COLLATE NOCASE",
                    params![account_id, dir],
                    |r| r.get(0),
                )
                .optional()?;
            if taken.is_none() && !self.mail_root.join(&dir).join("cur").exists() {
                return Ok(dir);
            }
            dir = format!("{base}~{n}");
            n += 1;
        }
    }

    fn account_dir(conn: &Connection, account_id: i64) -> SResult<String> {
        conn.query_row("SELECT dir FROM accounts WHERE id=?1", params![account_id], |r| r.get(0))
            .optional()?
            .ok_or_else(|| StoreError::NotFound("No such account".into()))
    }

    fn make_maildir(path: &Path) -> std::io::Result<()> {
        for sub in ["cur", "new", "tmp"] {
            std::fs::create_dir_all(path.join(sub))?;
        }
        Ok(())
    }

    /// Create a mailbox (and any missing parents).
    pub fn create_mailbox(&self, account_id: i64, name: &str, special_use: Option<&str>) -> SResult<Mailbox> {
        let name = normalize_mailbox_name(name);
        validate_mailbox_name(&name)?;
        let mut created = None;
        {
            let mut conn = self.lock();
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if Self::mailbox_locked(&tx, account_id, &name)?.is_some() {
                return Err(StoreError::AlreadyExists(format!("Mailbox already exists: {name}")));
            }
            let acct_dir = Self::account_dir(&tx, account_id)?;
            let comps: Vec<&str> = name.split(DELIM).collect();
            let mut parent_dir = acct_dir;
            for i in 0..comps.len() {
                let path_name = comps[..=i].join("/");
                if let Some(mb) = Self::mailbox_locked(&tx, account_id, &path_name)? {
                    parent_dir = mb.dir;
                    continue;
                }
                let dir = self.pick_dir(&tx, account_id, &parent_dir, comps[i])?;
                Self::make_maildir(&self.mail_root.join(&dir))?;
                let uv = Self::next_uidvalidity(&tx)?;
                let su = if i == comps.len() - 1 { special_use } else { None };
                tx.execute(
                    "INSERT INTO mailboxes(account_id,name,dir,uidvalidity,uidnext,highest_modseq,subscribed,special_use,created_at)
                     VALUES(?1,?2,?3,?4,1,1,1,?5,?6)",
                    params![account_id, path_name, dir, uv as i64, su, now()],
                )?;
                parent_dir = dir;
            }
            tx.commit()?;
            if let Some(mb) = Self::mailbox_locked(&conn, account_id, &name)? {
                created = Some(mb);
            }
        }
        created.ok_or_else(|| StoreError::Other(anyhow::anyhow!("mailbox creation failed")))
    }

    pub fn has_children(&self, account_id: i64, name: &str) -> SResult<bool> {
        let conn = self.lock();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM mailboxes WHERE account_id=?1 AND substr(name,1,?2)=?3",
            params![account_id, name.len() as i64 + 1, format!("{name}/")],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn delete_mailbox(&self, account_id: i64, name: &str) -> SResult<()> {
        let name = normalize_mailbox_name(name);
        if name == "INBOX" {
            return Err(StoreError::Invalid("INBOX cannot be deleted".into()));
        }
        if self.has_children(account_id, &name)? {
            return Err(StoreError::HasChildren("Mailbox has subfolders; delete them first".into()));
        }
        let mb = {
            let conn = self.lock();
            let mb = Self::mailbox_locked(&conn, account_id, &name)?
                .ok_or_else(|| StoreError::NotFound(format!("Mailbox doesn't exist: {name}")))?;
            conn.execute("DELETE FROM mailboxes WHERE id=?1", params![mb.id])?;
            conn.execute("DELETE FROM expunged WHERE mailbox_id=?1", params![mb.id])?;
            mb
        };
        let path = self.mailbox_path(&mb);
        if path.exists() {
            std::fs::remove_dir_all(&path)?;
        }
        self.notify(mb.id);
        Ok(())
    }

    pub fn rename_mailbox(&self, account_id: i64, old: &str, new: &str) -> SResult<()> {
        let old = normalize_mailbox_name(old);
        let new = normalize_mailbox_name(new);
        validate_mailbox_name(&new)?;
        if self.mailbox(account_id, &new)?.is_some() {
            return Err(StoreError::AlreadyExists(format!("Mailbox already exists: {new}")));
        }
        if new == "INBOX" {
            return Err(StoreError::Invalid("Cannot rename to INBOX".into()));
        }
        if new.starts_with(&format!("{old}/")) {
            return Err(StoreError::Invalid("Cannot move a mailbox into itself".into()));
        }
        let src = self
            .mailbox(account_id, &old)?
            .ok_or_else(|| StoreError::NotFound(format!("Mailbox doesn't exist: {old}")))?;

        if old == "INBOX" {
            // RFC 3501: renaming INBOX moves its messages to the new mailbox
            // and leaves INBOX empty.
            let dst = self.create_mailbox(account_id, &new, None)?;
            let uids = self.uids(src.id)?;
            if !uids.is_empty() {
                self.move_messages(src.id, &uids, dst.id)?;
            }
            return Ok(());
        }

        // Make sure the new parent exists.
        let parent_dir = match new.rsplit_once(DELIM) {
            Some((parent, _)) => match self.mailbox(account_id, parent)? {
                Some(p) => p.dir,
                None => self.create_mailbox(account_id, parent, None)?.dir,
            },
            None => {
                let conn = self.lock();
                Self::account_dir(&conn, account_id)?
            }
        };
        let leaf = new.rsplit(DELIM).next().unwrap_or(&new);
        let mut conn = self.lock();
        let new_dir = self.pick_dir(&conn, account_id, &parent_dir, leaf)?;
        let from = self.mail_root.join(&src.dir);
        let to = self.mail_root.join(&new_dir);
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::rename(&from, &to)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut st =
            tx.prepare("SELECT id,name,dir FROM mailboxes WHERE account_id=?1 AND (name=?2 OR substr(name,1,?3)=?4)")?;
        let rows: Vec<(i64, String, String)> = st
            .query_map(params![account_id, old, old.len() as i64 + 1, format!("{old}/")], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<Result<_, _>>()?;
        drop(st);
        for (id, name, dir) in &rows {
            let nn = format!("{}{}", new, &name[old.len()..]);
            let nd =
                if dir.starts_with(&src.dir) { format!("{}{}", new_dir, &dir[src.dir.len()..]) } else { dir.clone() };
            tx.execute("UPDATE mailboxes SET name=?1, dir=?2 WHERE id=?3", params![nn, nd, id])?;
        }
        tx.commit()?;
        drop(conn);
        for (id, _, _) in rows {
            self.notify(id);
        }
        Ok(())
    }

    pub fn set_subscribed(&self, account_id: i64, name: &str, sub: bool) -> SResult<()> {
        let name = normalize_mailbox_name(name);
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE mailboxes SET subscribed=?1 WHERE account_id=?2 AND name=?3",
            params![sub as i64, account_id, name],
        )?;
        if n == 0 && sub {
            return Err(StoreError::NotFound(format!("Mailbox doesn't exist: {name}")));
        }
        Ok(())
    }

    pub fn status(&self, mailbox_id: i64) -> SResult<MailboxStatus> {
        let conn = self.lock();
        let (uidnext, uidvalidity, hms): (i64, i64, i64) = conn.query_row(
            "SELECT uidnext,uidvalidity,highest_modseq FROM mailboxes WHERE id=?1",
            params![mailbox_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let (messages, unseen, size): (i64, i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(CASE WHEN instr(flags,'\\Seen')=0 THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(size),0)
             FROM messages WHERE mailbox_id=?1",
            params![mailbox_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok(MailboxStatus {
            messages: messages as u32,
            unseen: unseen as u32,
            uidnext: uidnext as u32,
            uidvalidity: uidvalidity as u32,
            size: size as u64,
            highest_modseq: hms as u64,
        })
    }

    /// All keywords currently used in a mailbox (for the FLAGS response).
    pub fn keywords(&self, mailbox_id: i64) -> SResult<Vec<String>> {
        let conn = self.lock();
        let mut st = conn.prepare_cached("SELECT DISTINCT flags FROM messages WHERE mailbox_id=?1 AND flags<>''")?;
        let mut set: Vec<String> = Vec::new();
        let rows = st.query_map(params![mailbox_id], |r| r.get::<_, String>(0))?;
        for r in rows {
            for f in text_to_flags(&r?) {
                if !f.starts_with('\\') && !set.contains(&f) {
                    set.push(f);
                }
            }
        }
        set.sort();
        Ok(set)
    }

    // ---------------------------------------------------------------- messages

    pub fn uids(&self, mailbox_id: i64) -> SResult<Vec<u32>> {
        let conn = self.lock();
        let mut st = conn.prepare_cached("SELECT uid FROM messages WHERE mailbox_id=?1 ORDER BY uid")?;
        let v =
            st.query_map(params![mailbox_id], |r| Ok(r.get::<_, i64>(0)? as u32))?.collect::<Result<Vec<_>, _>>()?;
        Ok(v)
    }

    pub fn first_unseen_uid(&self, mailbox_id: i64) -> SResult<Option<u32>> {
        let conn = self.lock();
        Ok(conn
            .query_row(
                "SELECT MIN(uid) FROM messages WHERE mailbox_id=?1 AND instr(flags,'\\Seen')=0",
                params![mailbox_id],
                |r| r.get::<_, Option<i64>>(0),
            )?
            .map(|u| u as u32))
    }

    /// Changes after `modseq`: (expunged uids, (uid, flags) of new/changed).
    pub fn changes_since(&self, mailbox_id: i64, modseq: u64) -> SResult<(Vec<u32>, Vec<(u32, Vec<String>)>)> {
        let conn = self.lock();
        let mut st = conn.prepare_cached("SELECT uid FROM expunged WHERE mailbox_id=?1 AND modseq>?2 ORDER BY uid")?;
        let exp = st
            .query_map(params![mailbox_id, modseq as i64], |r| Ok(r.get::<_, i64>(0)? as u32))?
            .collect::<Result<Vec<_>, _>>()?;
        let mut st =
            conn.prepare_cached("SELECT uid,flags FROM messages WHERE mailbox_id=?1 AND modseq>?2 ORDER BY uid")?;
        let ch = st
            .query_map(params![mailbox_id, modseq as i64], |r| {
                Ok((r.get::<_, i64>(0)? as u32, text_to_flags(&r.get::<_, String>(1)?)))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok((exp, ch))
    }

    /// Load index rows for the given (sorted) uids.
    pub fn fetch_rows(&self, mailbox_id: i64, uids: &[u32], with_struct: bool) -> SResult<Vec<MsgRow>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let want: HashSet<u32> = uids.iter().copied().collect();
        let min = *uids.iter().min().unwrap();
        let max = *uids.iter().max().unwrap();
        let cols = if with_struct {
            "uid,flags,internal_date,size,file,modseq,sent_day,envelope,bodystructure,body"
        } else {
            "uid,flags,internal_date,size,file,modseq,sent_day,NULL,NULL,NULL"
        };
        let conn = self.lock();
        let mut st = conn.prepare_cached(&format!(
            "SELECT {cols} FROM messages WHERE mailbox_id=?1 AND uid BETWEEN ?2 AND ?3 ORDER BY uid"
        ))?;
        let mut out = Vec::with_capacity(uids.len());
        let rows = st.query_map(params![mailbox_id, min as i64, max as i64], |r| {
            Ok(MsgRow {
                uid: r.get::<_, i64>(0)? as u32,
                flags: text_to_flags(&r.get::<_, String>(1)?),
                internal_date: r.get(2)?,
                size: r.get::<_, i64>(3)? as u64,
                file: r.get(4)?,
                modseq: r.get::<_, i64>(5)? as u64,
                sent_day: r.get(6)?,
                envelope: r.get(7)?,
                bodystructure: r.get(8)?,
                body: r.get(9)?,
            })
        })?;
        for r in rows {
            let r = r?;
            if want.contains(&r.uid) {
                out.push(r);
            }
        }
        Ok(out)
    }

    pub fn read_message(&self, mb: &Mailbox, file: &str) -> SResult<Vec<u8>> {
        let p = self.message_path(mb, file);
        match std::fs::read(&p) {
            Ok(d) => Ok(d),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // The file may have been renamed by a flag change in another
                // process; look it up by its base name.
                let base = base_name(file);
                let cur = self.mailbox_path(mb).join("cur");
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        let n = e.file_name().to_string_lossy().to_string();
                        if base_name(&n) == base {
                            return Ok(std::fs::read(e.path())?);
                        }
                    }
                }
                Err(StoreError::NotFound("Message file is missing".into()))
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Write data to a temp file in the mail root (same filesystem).
    fn write_temp(&self, data: &[u8]) -> SResult<PathBuf> {
        let dir = self.tmp_dir();
        std::fs::create_dir_all(&dir)?;
        let p = dir.join(self.unique_name());
        std::fs::write(&p, data)?;
        Ok(p)
    }

    /// Append a message. Returns (uidvalidity, uid).
    pub fn append(
        &self,
        mailbox_id: i64,
        data: Vec<u8>,
        flags: &[String],
        internal_date: Option<i64>,
    ) -> SResult<(u32, u32)> {
        let data = mime::normalize_crlf(data);
        let info = analyze(&data);
        let flags = canonical_flags(flags);
        let tmp = self.write_temp(&data)?;
        let res = self.commit_new_message(mailbox_id, &tmp, &data, &info, &flags, internal_date.unwrap_or_else(now));
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        let r = res?;
        self.notify(mailbox_id);
        Ok(r)
    }

    fn commit_new_message(
        &self,
        mailbox_id: i64,
        tmp: &Path,
        data: &[u8],
        info: &Ingest,
        flags: &[String],
        internal_date: i64,
    ) -> SResult<(u32, u32)> {
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mb = tx
            .query_row(
                &format!("SELECT {} FROM mailboxes WHERE id=?1", Self::MB_COLS),
                params![mailbox_id],
                Self::row_mailbox,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("Mailbox doesn't exist".into()))?;
        let file = format!("{}:2,{}", tmp.file_name().unwrap().to_string_lossy(), maildir_letters(flags));
        let dest = self.message_path(&mb, &file);
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::rename(tmp, &dest)?;
        let modseq = mb.highest_modseq + 1;
        let uid = mb.uidnext;
        let r = (|| -> rusqlite::Result<()> {
            tx.execute(
                "UPDATE mailboxes SET uidnext=?1, highest_modseq=?2 WHERE id=?3",
                params![uid as i64 + 1, modseq as i64, mailbox_id],
            )?;
            tx.execute(
                "INSERT INTO messages(mailbox_id,uid,file,flags,internal_date,size,modseq,message_id,sent_day,envelope,bodystructure,body)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![
                    mailbox_id,
                    uid as i64,
                    file,
                    flags_to_text(flags),
                    internal_date,
                    data.len() as i64,
                    modseq as i64,
                    info.message_id,
                    info.sent_day,
                    info.envelope,
                    info.bodystructure,
                    info.body
                ],
            )?;
            Ok(())
        })();
        match r.and_then(|_| tx.commit()) {
            Ok(()) => Ok((mb.uidvalidity, uid)),
            Err(e) => {
                let _ = std::fs::remove_file(&dest);
                Err(e.into())
            }
        }
    }

    /// Change flags. Returns (uid, new flags) for every targeted message.
    pub fn set_flags(
        &self,
        mailbox_id: i64,
        uids: &[u32],
        op: FlagOp,
        flags: &[String],
    ) -> SResult<Vec<(u32, Vec<String>)>> {
        let flags = canonical_flags(flags);
        let rows = self.fetch_rows(mailbox_id, uids, false)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(rows.len());
        let mut changed = false;
        {
            let mut conn = self.lock();
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mb = tx
                .query_row(
                    &format!("SELECT {} FROM mailboxes WHERE id=?1", Self::MB_COLS),
                    params![mailbox_id],
                    Self::row_mailbox,
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound("Mailbox doesn't exist".into()))?;
            let modseq = mb.highest_modseq + 1;
            {
                let mut upd = tx.prepare_cached(
                    "UPDATE messages SET flags=?1, file=?2, modseq=?3 WHERE mailbox_id=?4 AND uid=?5",
                )?;
                for row in rows {
                    let mut nf: Vec<String> = match op {
                        FlagOp::Replace => flags.clone(),
                        FlagOp::Add => {
                            let mut v = row.flags.clone();
                            for f in &flags {
                                if !has_flag(&v, f) {
                                    v.push(f.clone());
                                }
                            }
                            v
                        }
                        FlagOp::Remove => row.flags.iter().filter(|f| !has_flag(&flags, f)).cloned().collect(),
                    };
                    nf = canonical_flags(&nf);
                    let same = nf.len() == row.flags.len() && nf.iter().all(|f| has_flag(&row.flags, f));
                    if !same {
                        let new_file = file_with_flags(&row.file, &nf);
                        if new_file != row.file {
                            let from = self.message_path(&mb, &row.file);
                            let to = self.message_path(&mb, &new_file);
                            if let Err(e) = std::fs::rename(&from, &to) {
                                if e.kind() != std::io::ErrorKind::NotFound {
                                    return Err(e.into());
                                }
                            }
                        }
                        upd.execute(params![flags_to_text(&nf), new_file, modseq as i64, mailbox_id, row.uid as i64])?;
                        changed = true;
                    }
                    out.push((row.uid, nf));
                }
            }
            if changed {
                tx.execute("UPDATE mailboxes SET highest_modseq=?1 WHERE id=?2", params![modseq as i64, mailbox_id])?;
            }
            tx.commit()?;
        }
        if changed {
            self.notify(mailbox_id);
        }
        Ok(out)
    }

    /// Copy messages. Returns (dest uidvalidity, [(src uid, dest uid)]).
    pub fn copy_messages(&self, src_id: i64, uids: &[u32], dst_id: i64) -> SResult<(u32, Vec<(u32, u32)>)> {
        let src = self.mailbox_by_id(src_id)?.ok_or_else(|| StoreError::NotFound("Mailbox doesn't exist".into()))?;
        let rows = self.fetch_rows(src_id, uids, true)?;
        // Phase 1: copy files (APFS clones them instantly) without holding the lock.
        let mut staged = Vec::with_capacity(rows.len());
        for row in &rows {
            let from = self.message_path(&src, &row.file);
            let tmp = self.tmp_dir().join(self.unique_name());
            std::fs::create_dir_all(self.tmp_dir())?;
            match std::fs::copy(&from, &tmp) {
                Ok(_) => staged.push((row, tmp)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // fall back to a lookup by base name
                    let data = self.read_message(&src, &row.file)?;
                    std::fs::write(&tmp, data)?;
                    staged.push((row, tmp));
                }
                Err(e) => return Err(e.into()),
            }
        }
        // Phase 2: move into place and index.
        let result = {
            let mut conn = self.lock();
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let dst = tx
                .query_row(
                    &format!("SELECT {} FROM mailboxes WHERE id=?1", Self::MB_COLS),
                    params![dst_id],
                    Self::row_mailbox,
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound("Mailbox doesn't exist".into()))?;
            let modseq = dst.highest_modseq + 1;
            let mut uid = dst.uidnext;
            let mut map = Vec::with_capacity(staged.len());
            {
                let mut ins = tx.prepare_cached(
                    "INSERT INTO messages(mailbox_id,uid,file,flags,internal_date,size,modseq,message_id,sent_day,envelope,bodystructure,body)
                     SELECT ?1,?2,?3,flags,internal_date,size,?4,message_id,sent_day,envelope,bodystructure,body
                     FROM messages WHERE mailbox_id=?5 AND uid=?6",
                )?;
                for (row, tmp) in &staged {
                    let file =
                        format!("{}:2,{}", tmp.file_name().unwrap().to_string_lossy(), maildir_letters(&row.flags));
                    let dest = self.message_path(&dst, &file);
                    std::fs::rename(tmp, &dest)?;
                    ins.execute(params![dst_id, uid as i64, file, modseq as i64, src_id, row.uid as i64])?;
                    map.push((row.uid, uid));
                    uid += 1;
                }
            }
            tx.execute(
                "UPDATE mailboxes SET uidnext=?1, highest_modseq=?2 WHERE id=?3",
                params![uid as i64, modseq as i64, dst_id],
            )?;
            tx.commit()?;
            (dst.uidvalidity, map)
        };
        for (_, tmp) in &staged {
            let _ = std::fs::remove_file(tmp);
        }
        self.notify(dst_id);
        Ok(result)
    }

    /// Move messages (atomic rename on disk).
    pub fn move_messages(&self, src_id: i64, uids: &[u32], dst_id: i64) -> SResult<(u32, Vec<(u32, u32)>)> {
        let rows = self.fetch_rows(src_id, uids, false)?;
        let result = {
            let mut conn = self.lock();
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let get = |id: i64| -> SResult<Mailbox> {
                tx.query_row(
                    &format!("SELECT {} FROM mailboxes WHERE id=?1", Self::MB_COLS),
                    params![id],
                    Self::row_mailbox,
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound("Mailbox doesn't exist".into()))
            };
            let src = get(src_id)?;
            let dst = get(dst_id)?;
            let dst_modseq = dst.highest_modseq + 1;
            let src_modseq = if src_id == dst_id { dst_modseq } else { src.highest_modseq + 1 };
            let mut uid = dst.uidnext;
            let mut map = Vec::with_capacity(rows.len());
            {
                let mut upd = tx.prepare_cached(
                    "UPDATE messages SET mailbox_id=?1, uid=?2, modseq=?3 WHERE mailbox_id=?4 AND uid=?5",
                )?;
                let mut exp = tx.prepare_cached("INSERT INTO expunged(mailbox_id,uid,modseq) VALUES(?1,?2,?3)")?;
                for row in &rows {
                    let from = self.message_path(&src, &row.file);
                    let to = self.message_path(&dst, &row.file);
                    if src.dir != dst.dir {
                        match std::fs::rename(&from, &to) {
                            Ok(()) => {}
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                            Err(e) => return Err(e.into()),
                        }
                    }
                    upd.execute(params![dst_id, uid as i64, dst_modseq as i64, src_id, row.uid as i64])?;
                    exp.execute(params![src_id, row.uid as i64, src_modseq as i64])?;
                    map.push((row.uid, uid));
                    uid += 1;
                }
            }
            tx.execute(
                "UPDATE mailboxes SET uidnext=?1, highest_modseq=?2 WHERE id=?3",
                params![uid as i64, dst_modseq as i64, dst_id],
            )?;
            if src_id != dst_id {
                tx.execute("UPDATE mailboxes SET highest_modseq=?1 WHERE id=?2", params![src_modseq as i64, src_id])?;
            }
            tx.commit()?;
            (dst.uidvalidity, map)
        };
        self.notify(src_id);
        self.notify(dst_id);
        Ok(result)
    }

    /// Permanently remove messages flagged \Deleted (optionally limited to
    /// `only` uids). Returns the expunged uids in ascending order.
    pub fn expunge(&self, mailbox_id: i64, only: Option<&[u32]>) -> SResult<Vec<u32>> {
        let only: Option<HashSet<u32>> = only.map(|o| o.iter().copied().collect());
        let removed = {
            let mut conn = self.lock();
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mb = tx
                .query_row(
                    &format!("SELECT {} FROM mailboxes WHERE id=?1", Self::MB_COLS),
                    params![mailbox_id],
                    Self::row_mailbox,
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound("Mailbox doesn't exist".into()))?;
            let mut st = tx.prepare_cached(
                "SELECT uid,file FROM messages WHERE mailbox_id=?1 AND instr(flags,'\\Deleted')>0 ORDER BY uid",
            )?;
            let victims: Vec<(u32, String)> = st
                .query_map(params![mailbox_id], |r| Ok((r.get::<_, i64>(0)? as u32, r.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .filter(|(u, _)| only.as_ref().map(|o| o.contains(u)).unwrap_or(true))
                .collect();
            drop(st);
            if victims.is_empty() {
                return Ok(Vec::new());
            }
            let modseq = mb.highest_modseq + 1;
            {
                let mut del = tx.prepare_cached("DELETE FROM messages WHERE mailbox_id=?1 AND uid=?2")?;
                let mut exp = tx.prepare_cached("INSERT INTO expunged(mailbox_id,uid,modseq) VALUES(?1,?2,?3)")?;
                for (uid, _) in &victims {
                    del.execute(params![mailbox_id, *uid as i64])?;
                    exp.execute(params![mailbox_id, *uid as i64, modseq as i64])?;
                }
            }
            tx.execute("UPDATE mailboxes SET highest_modseq=?1 WHERE id=?2", params![modseq as i64, mailbox_id])?;
            tx.commit()?;
            for (_, file) in &victims {
                let _ = std::fs::remove_file(self.message_path(&mb, file));
            }
            victims.into_iter().map(|(u, _)| u).collect::<Vec<_>>()
        };
        self.notify(mailbox_id);
        Ok(removed)
    }

    pub fn has_message_id(&self, account_id: i64, message_id: &str) -> SResult<bool> {
        let conn = self.lock();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM messages m JOIN mailboxes b ON m.mailbox_id=b.id
             WHERE m.message_id=?1 AND b.account_id=?2",
            params![message_id, account_id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn mailbox_message_ids(&self, mailbox_id: i64) -> SResult<HashSet<String>> {
        let conn = self.lock();
        let mut st = conn.prepare("SELECT message_id FROM messages WHERE mailbox_id=?1 AND message_id IS NOT NULL")?;
        let v = st.query_map(params![mailbox_id], |r| r.get::<_, String>(0))?.collect::<Result<HashSet<_>, _>>()?;
        Ok(v)
    }

    /// Drop old expunge records (call when no sessions are active).
    pub fn prune_expunged(&self) -> SResult<()> {
        let conn = self.lock();
        conn.execute("DELETE FROM expunged", [])?;
        Ok(())
    }

    // ----------------------------------------------------------------- reindex

    /// Reconcile the index with the files on disk: imports messages and
    /// folders that were copied into the mail directory by hand, and drops
    /// index entries whose files disappeared.
    pub fn reindex(&self, account_id: i64) -> SResult<ReindexReport> {
        let mut report = ReindexReport::default();
        let acct_dir = {
            let conn = self.lock();
            Self::account_dir(&conn, account_id)?
        };
        // 1. Discover maildir folders that are not registered yet.
        let known: HashMap<String, Mailbox> =
            self.list_mailboxes(account_id)?.into_iter().map(|m| (m.dir.clone(), m)).collect();
        let root = self.mail_root.join(&acct_dir);
        let mut found = Vec::new();
        Self::walk_maildirs(&root, &root, &mut found);
        found.sort();
        for rel in found {
            let dir = format!("{acct_dir}/{rel}");
            if known.contains_key(&dir) {
                continue;
            }
            let name = rel
                .split('/')
                .map(|c| {
                    let c = match c.rsplit_once('~') {
                        Some((b, n)) if n.chars().all(|d| d.is_ascii_digit()) && !n.is_empty() => b,
                        _ => c,
                    };
                    unescape_component(c)
                })
                .collect::<Vec<_>>()
                .join("/");
            let name = normalize_mailbox_name(&name);
            if validate_mailbox_name(&name).is_err() {
                continue;
            }
            if self.register_existing_dir(account_id, &name, &dir)? {
                report.mailboxes_added += 1;
            }
        }
        // 2. Reconcile messages in every mailbox.
        for mb in self.list_mailboxes(account_id)? {
            let (imp, rem) = self.reindex_mailbox(&mb)?;
            report.messages_imported += imp;
            report.messages_removed += rem;
        }
        Ok(report)
    }

    fn walk_maildirs(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let n = e.file_name().to_string_lossy().to_string();
            if n.starts_with('.') || ["cur", "new", "tmp"].contains(&n.as_str()) {
                continue;
            }
            if p.join("cur").is_dir() {
                if let Ok(rel) = p.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
            Self::walk_maildirs(root, &p, out);
        }
    }

    fn register_existing_dir(&self, account_id: i64, name: &str, dir: &str) -> SResult<bool> {
        // Ensure parents exist first (their dirs are the parent directories).
        if let Some((parent, _)) = name.rsplit_once(DELIM) {
            if self.mailbox(account_id, parent)?.is_none() {
                if let Some((pdir, _)) = dir.rsplit_once('/') {
                    self.register_existing_dir(account_id, parent, pdir)?;
                }
            }
        }
        let mut conn = self.lock();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut final_name = name.to_string();
        let mut n = 2;
        while Self::mailbox_locked(&tx, account_id, &final_name)?.is_some() {
            final_name = format!("{name} ({n})");
            n += 1;
        }
        Self::make_maildir(&self.mail_root.join(dir))?;
        let uv = Self::next_uidvalidity(&tx)?;
        tx.execute(
            "INSERT INTO mailboxes(account_id,name,dir,uidvalidity,uidnext,highest_modseq,subscribed,special_use,created_at)
             VALUES(?1,?2,?3,?4,1,1,1,NULL,?5)",
            params![account_id, final_name, dir, uv as i64, now()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    fn reindex_mailbox(&self, mb: &Mailbox) -> SResult<(u64, u64)> {
        let path = self.mailbox_path(mb);
        Self::make_maildir(&path)?;
        // Move deliveries from new/ to cur/.
        if let Ok(rd) = std::fs::read_dir(path.join("new")) {
            for e in rd.flatten() {
                if !e.path().is_file() {
                    continue;
                }
                let n = e.file_name().to_string_lossy().to_string();
                if n.starts_with('.') {
                    continue;
                }
                let target = if n.contains(":2,") { n.clone() } else { format!("{n}:2,") };
                let _ = std::fs::rename(e.path(), path.join("cur").join(target));
            }
        }
        let indexed: HashMap<String, u32> = {
            let conn = self.lock();
            let mut st = conn.prepare("SELECT file,uid FROM messages WHERE mailbox_id=?1")?;
            let v = st
                .query_map(params![mb.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u32)))?
                .collect::<Result<HashMap<_, _>, _>>()?;
            v
        };
        let indexed_bases: HashMap<String, (String, u32)> =
            indexed.iter().map(|(f, u)| (base_name(f).to_string(), (f.clone(), *u))).collect();
        let mut on_disk: HashSet<String> = HashSet::new();
        let mut imported = 0u64;
        let mut entries: Vec<_> = std::fs::read_dir(path.join("cur"))?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let mut n = e.file_name().to_string_lossy().to_string();
            if n.starts_with('.') {
                continue;
            }
            if let Some((file, _)) = indexed_bases.get(base_name(&n)) {
                on_disk.insert(file.clone());
                if file != &n {
                    // Renamed outside LocalIMAP (e.g. flag change by another tool) - restore our name.
                    let _ = std::fs::rename(&p, path.join("cur").join(file));
                }
                continue;
            }
            // Unknown file: import it.
            let mut data = match std::fs::read(&p) {
                Ok(d) => d,
                Err(_) => continue,
            };
            let normalized = mime::normalize_crlf(data.clone());
            if normalized.len() != data.len() {
                std::fs::write(&p, &normalized)?;
                data = normalized;
            }
            if !n.contains(":2,") {
                let nn = format!("{n}:2,");
                std::fs::rename(&p, path.join("cur").join(&nn))?;
                n = nn;
            }
            let flags = flags_from_maildir_name(&n);
            let mtime = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or_else(now);
            let info = analyze(&data);
            {
                let mut conn = self.lock();
                let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let (uidnext, hms): (i64, i64) =
                    tx.query_row("SELECT uidnext,highest_modseq FROM mailboxes WHERE id=?1", params![mb.id], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?;
                tx.execute(
                    "INSERT INTO messages(mailbox_id,uid,file,flags,internal_date,size,modseq,message_id,sent_day,envelope,bodystructure,body)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                    params![
                        mb.id,
                        uidnext,
                        n,
                        flags_to_text(&flags),
                        mtime,
                        data.len() as i64,
                        hms + 1,
                        info.message_id,
                        info.sent_day,
                        info.envelope,
                        info.bodystructure,
                        info.body
                    ],
                )?;
                tx.execute(
                    "UPDATE mailboxes SET uidnext=?1, highest_modseq=?2 WHERE id=?3",
                    params![uidnext + 1, hms + 1, mb.id],
                )?;
                tx.commit()?;
            }
            on_disk.insert(n);
            imported += 1;
        }
        // Remove index rows whose file vanished.
        let missing: Vec<u32> = indexed.iter().filter(|(f, _)| !on_disk.contains(*f)).map(|(_, u)| *u).collect();
        if !missing.is_empty() {
            let mut conn = self.lock();
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let hms: i64 =
                tx.query_row("SELECT highest_modseq FROM mailboxes WHERE id=?1", params![mb.id], |r| r.get(0))?;
            for u in &missing {
                tx.execute("DELETE FROM messages WHERE mailbox_id=?1 AND uid=?2", params![mb.id, *u as i64])?;
                tx.execute(
                    "INSERT INTO expunged(mailbox_id,uid,modseq) VALUES(?1,?2,?3)",
                    params![mb.id, *u as i64, hms + 1],
                )?;
            }
            tx.execute("UPDATE mailboxes SET highest_modseq=?1 WHERE id=?2", params![hms + 1, mb.id])?;
            tx.commit()?;
        }
        if imported > 0 || !missing.is_empty() {
            self.notify(mb.id);
        }
        Ok((imported, missing.len() as u64))
    }

    /// Clean leftovers in the temp directory.
    pub fn clean_tmp(&self) {
        let _ = std::fs::remove_dir_all(self.tmp_dir());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Arc<Store>) {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(&d.path().join("db.sqlite"), &d.path().join("mail")).unwrap();
        (d, s)
    }

    #[test]
    fn escape_roundtrip() {
        for n in ["cur", "Work", ".hidden", "a:b", "100%", "Entwürfe"] {
            let e = escape_component(n);
            assert_ne!(e.to_ascii_lowercase(), "cur");
            assert!(!e.starts_with('.'));
            assert_eq!(unescape_component(&e), n);
        }
    }

    #[test]
    fn account_and_mailboxes() {
        let (_d, s) = store();
        let a = s.create_account("alice", "pw").unwrap();
        assert!(s.verify_login("alice", "pw").unwrap().is_some());
        assert!(s.verify_login("alice", "nope").unwrap().is_none());
        let names: Vec<_> = s.list_mailboxes(a.id).unwrap().into_iter().map(|m| m.name).collect();
        assert_eq!(names[0], "INBOX");
        assert!(names.contains(&"Sent".to_string()));
        s.create_mailbox(a.id, "Work/Projects/2024", None).unwrap();
        assert!(s.mailbox(a.id, "Work").unwrap().is_some());
        assert!(matches!(s.delete_mailbox(a.id, "Work"), Err(StoreError::HasChildren(_))));
        s.rename_mailbox(a.id, "Work", "Office").unwrap();
        let mb = s.mailbox(a.id, "Office/Projects/2024").unwrap().unwrap();
        assert!(s.mailbox_path(&mb).join("cur").is_dir());
        assert!(s.mailbox(a.id, "Work").unwrap().is_none());
    }

    #[test]
    fn message_lifecycle() {
        let (_d, s) = store();
        let a = s.create_account("bob", "pw").unwrap();
        let inbox = s.mailbox(a.id, "INBOX").unwrap().unwrap();
        let (_, uid) = s
            .append(inbox.id, b"Subject: hi\nMessage-ID: <x@y>\n\nhello\n".to_vec(), &["\\Seen".into()], None)
            .unwrap();
        assert_eq!(uid, 1);
        let rows = s.fetch_rows(inbox.id, &[1], true).unwrap();
        assert!(rows[0].file.ends_with(":2,S"));
        let data = s.read_message(&inbox, &rows[0].file).unwrap();
        assert!(data.starts_with(b"Subject: hi\r\n"));
        s.set_flags(inbox.id, &[1], FlagOp::Add, &["\\Flagged".into(), "$Label1".into()]).unwrap();
        let rows = s.fetch_rows(inbox.id, &[1], false).unwrap();
        assert!(rows[0].file.ends_with(":2,FS"));
        assert!(has_flag(&rows[0].flags, "$Label1"));
        let archive = s.mailbox(a.id, "Archive").unwrap().unwrap();
        let (_, map) = s.copy_messages(inbox.id, &[1], archive.id).unwrap();
        assert_eq!(map, vec![(1, 1)]);
        let trash = s.mailbox(a.id, "Trash").unwrap().unwrap();
        let (_, map) = s.move_messages(inbox.id, &[1], trash.id).unwrap();
        assert_eq!(map, vec![(1, 1)]);
        assert!(s.uids(inbox.id).unwrap().is_empty());
        let (exp, _) = s.changes_since(inbox.id, 0).unwrap();
        assert_eq!(exp, vec![1]);
        s.set_flags(trash.id, &[1], FlagOp::Add, &["\\Deleted".into()]).unwrap();
        assert_eq!(s.expunge(trash.id, None).unwrap(), vec![1]);
        assert!(s.has_message_id(a.id, "<x@y>").unwrap());
    }

    #[test]
    fn reindex_imports_files() {
        let (_d, s) = store();
        let a = s.create_account("carol", "pw").unwrap();
        let dir = s.mail_root().join(&a.dir).join("Imported").join("new");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.parent().unwrap().join("cur")).unwrap();
        std::fs::write(dir.join("123.abc"), b"Subject: dropped\n\nbody\n").unwrap();
        let r = s.reindex(a.id).unwrap();
        assert_eq!(r.mailboxes_added, 1);
        assert_eq!(r.messages_imported, 1);
        let mb = s.mailbox(a.id, "Imported").unwrap().unwrap();
        assert_eq!(s.uids(mb.id).unwrap(), vec![1]);
    }
}
