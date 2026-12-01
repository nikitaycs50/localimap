//! Account backup to / restore from portable ZIP archives.
//!
//! Archive layout:
//!
//! ```text
//! localimap-backup.json          manifest (folders, flags, dates, uids)
//! mail/INBOX/cur/<file>          every message as a plain .eml-style file
//! mail/Work/Projects/cur/<file>
//! ```
//!
//! The `mail/` tree is standard Maildir, so a backup can be unzipped and
//! read by other tools even without LocalIMAP.

use crate::store::{self, Store};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const MANIFEST: &str = "localimap-backup.json";

#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub done_msgs: u64,
    pub total_msgs: u64,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub current: String,
}

impl Progress {
    pub fn ratio(&self) -> f64 {
        if self.total_bytes > 0 {
            (self.done_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
        } else if self.total_msgs > 0 {
            (self.done_msgs as f64 / self.total_msgs as f64).clamp(0.0, 1.0)
        } else {
            1.0
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub app_version: String,
    pub created_at: String,
    pub username: String,
    pub password_hash: Option<String>,
    pub mailboxes: Vec<MailboxEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MailboxEntry {
    pub name: String,
    pub special_use: Option<String>,
    pub subscribed: bool,
    pub uidvalidity: u32,
    pub messages: Vec<MessageEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MessageEntry {
    pub path: String,
    pub uid: u32,
    pub flags: Vec<String>,
    pub internal_date: i64,
}

#[derive(Debug, Default)]
pub struct RestoreReport {
    pub username: String,
    pub created_account: bool,
    pub mailboxes: u64,
    pub restored: u64,
    pub skipped_duplicates: u64,
}

fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || "._-@+".contains(c) { c } else { '_' }).collect()
}

/// `localimap-<account>-YYYYMMDDHHMMSS-back.zip`
pub fn backup_file_name(username: &str) -> String {
    format!("localimap-{}-{}-back.zip", safe_name(username), chrono::Local::now().format("%Y%m%d%H%M%S"))
}

pub fn default_backup_dir() -> PathBuf {
    // A custom LOCALIMAP_HOME (tests, portable installs) keeps backups inside it.
    if std::env::var_os("LOCALIMAP_HOME").map(|h| !h.is_empty()).unwrap_or(false) {
        return crate::paths::home().join("backups");
    }
    directories::BaseDirs::new()
        .map(|b| b.home_dir().join("LocalIMAP Backups"))
        .unwrap_or_else(|| PathBuf::from("LocalIMAP Backups"))
}

/// Back up one account into `out_dir`. Returns the archive path.
pub fn backup_account(
    store: &Store,
    username: &str,
    out_dir: &Path,
    progress: &mut dyn FnMut(&Progress),
) -> Result<PathBuf> {
    let acct = store.account(username)?.with_context(|| format!("No account '{username}'"))?;
    let hash = store.account_password_hash(&acct.username)?;
    std::fs::create_dir_all(out_dir).with_context(|| format!("creating {}", out_dir.display()))?;
    let final_path = out_dir.join(backup_file_name(&acct.username));
    let tmp_path = final_path.with_extension("zip.partial");

    let mailboxes = store.list_mailboxes(acct.id)?;
    let mut plan = Vec::new();
    let mut prog = Progress::default();
    for mb in &mailboxes {
        let uids = store.uids(mb.id)?;
        let rows = store.fetch_rows(mb.id, &uids, false)?;
        prog.total_msgs += rows.len() as u64;
        prog.total_bytes += rows.iter().map(|r| r.size).sum::<u64>();
        plan.push((mb.clone(), rows));
    }
    progress(&prog);

    let file = std::fs::File::create(&tmp_path).with_context(|| format!("creating {}", tmp_path.display()))?;
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).large_file(false);

    let mut manifest = Manifest {
        format: 1,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        created_at: chrono::Local::now().to_rfc3339(),
        username: acct.username.clone(),
        password_hash: hash,
        mailboxes: Vec::new(),
    };
    let acct_prefix = format!("{}/", acct.dir);
    let result = (|| -> Result<()> {
        for (mb, rows) in &plan {
            prog.current = mb.name.clone();
            progress(&prog);
            let rel_dir = mb.dir.strip_prefix(&acct_prefix).unwrap_or(&mb.dir).to_string();
            let mut entry = MailboxEntry {
                name: mb.name.clone(),
                special_use: mb.special_use.clone(),
                subscribed: mb.subscribed,
                uidvalidity: mb.uidvalidity,
                messages: Vec::with_capacity(rows.len()),
            };
            for row in rows {
                let data = match store.read_message(mb, &row.file) {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::warn!("backup: skipping unreadable message {} in {}: {e}", row.uid, mb.name);
                        continue;
                    }
                };
                // ':' is awkward inside zip archives on some systems.
                let fname = row.file.replace(':', "!");
                let path = format!("mail/{rel_dir}/cur/{fname}");
                let big = data.len() as u64 >= 0xFFFF_FFFF;
                zip.start_file(path.as_str(), opts.large_file(big))?;
                zip.write_all(&data)?;
                entry.messages.push(MessageEntry {
                    path,
                    uid: row.uid,
                    flags: row.flags.clone(),
                    internal_date: row.internal_date,
                });
                prog.done_msgs += 1;
                prog.done_bytes += row.size;
                if prog.done_msgs % 25 == 0 {
                    progress(&prog);
                }
            }
            manifest.mailboxes.push(entry);
        }
        zip.start_file(MANIFEST, opts)?;
        zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
        let mut w = zip.finish()?;
        w.flush()?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    std::fs::rename(&tmp_path, &final_path)?;
    prog.current = "done".into();
    prog.done_bytes = prog.total_bytes;
    prog.done_msgs = prog.total_msgs;
    progress(&prog);
    Ok(final_path)
}

/// Read only the manifest of a backup (for previews).
pub fn read_manifest(zip_path: &Path) -> Result<Manifest> {
    let f = std::fs::File::open(zip_path).with_context(|| format!("opening {}", zip_path.display()))?;
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(f)).context("not a valid zip archive")?;
    let mut m = z.by_name(MANIFEST).context("not a LocalIMAP backup (manifest missing)")?;
    let mut s = String::new();
    m.read_to_string(&mut s)?;
    serde_json::from_str(&s).context("invalid backup manifest")
}

/// Restore an archive. With `as_user` the mail goes into that account
/// (created if needed). Messages already present (same Message-ID in the
/// same folder) are skipped, so restoring twice is harmless.
pub fn restore(
    store: &Store,
    zip_path: &Path,
    as_user: Option<&str>,
    new_password: Option<&str>,
    progress: &mut dyn FnMut(&Progress),
) -> Result<RestoreReport> {
    let manifest = read_manifest(zip_path)?;
    if manifest.format != 1 {
        anyhow::bail!("unsupported backup format {}", manifest.format);
    }
    let f = std::fs::File::open(zip_path)?;
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(f))?;
    let username = as_user.unwrap_or(&manifest.username).to_string();
    let mut report = RestoreReport { username: username.clone(), ..Default::default() };

    let acct = match store.account(&username)? {
        Some(a) => a,
        None => {
            report.created_account = true;
            match (new_password, &manifest.password_hash) {
                (Some(pw), _) => store.create_account(&username, pw)?,
                (None, Some(h)) => store.create_account_with_hash(&username, h)?,
                (None, None) => anyhow::bail!("a password is required to create account '{username}'"),
            }
        }
    };

    let mut prog =
        Progress { total_msgs: manifest.mailboxes.iter().map(|m| m.messages.len() as u64).sum(), ..Default::default() };
    progress(&prog);
    for entry in &manifest.mailboxes {
        prog.current = entry.name.clone();
        progress(&prog);
        let mb = match store.mailbox(acct.id, &entry.name)? {
            Some(m) => m,
            None => store.create_mailbox(acct.id, &entry.name, entry.special_use.as_deref())?,
        };
        if !entry.subscribed {
            let _ = store.set_subscribed(acct.id, &entry.name, false);
        }
        report.mailboxes += 1;
        let mut existing: HashSet<String> = store.mailbox_message_ids(mb.id)?;
        for m in &entry.messages {
            let mut data = Vec::new();
            match z.by_name(&m.path) {
                Ok(mut f) => {
                    f.read_to_end(&mut data)?;
                }
                Err(_) => {
                    tracing::warn!("restore: {} missing from archive", m.path);
                    prog.done_msgs += 1;
                    continue;
                }
            }
            let hdr_end = crate::mime::find_header_end(&data, 0, data.len());
            let mid = crate::mime::parse_headers(&data[..hdr_end])
                .into_iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("message-id"))
                .map(|(_, v)| String::from_utf8_lossy(&v).trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(mid) = &mid {
                if existing.contains(mid) {
                    report.skipped_duplicates += 1;
                    prog.done_msgs += 1;
                    continue;
                }
            }
            let flags: Vec<String> = m.flags.iter().filter_map(|f| store::normalize_flag(f)).collect();
            prog.done_bytes += data.len() as u64;
            store.append(mb.id, data, &flags, Some(m.internal_date))?;
            if let Some(mid) = mid {
                existing.insert(mid);
            }
            report.restored += 1;
            prog.done_msgs += 1;
            if prog.done_msgs % 25 == 0 {
                progress(&prog);
            }
        }
    }
    prog.current = "done".into();
    progress(&prog);
    Ok(report)
}

/// List backup archives in a directory, newest first.
pub fn list_backups(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("localimap-") && name.ends_with("-back.zip") {
                if let Ok(md) = e.metadata() {
                    v.push((p, md.len(), md.modified().unwrap_or(std::time::UNIX_EPOCH)));
                }
            }
        }
    }
    v.sort_by_key(|b| std::cmp::Reverse(b.2));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(&d.path().join("db"), &d.path().join("mail")).unwrap();
        let a = s.create_account("dave", "pw").unwrap();
        s.create_mailbox(a.id, "Work/2024", None).unwrap();
        let w = s.mailbox(a.id, "Work/2024").unwrap().unwrap();
        s.append(
            w.id,
            b"Message-ID: <1@x>\r\nSubject: one\r\n\r\nbody\r\n".to_vec(),
            &["\\Seen".into(), "$Tag".into()],
            Some(1_000_000),
        )
        .unwrap();
        let inbox = s.mailbox(a.id, "INBOX").unwrap().unwrap();
        s.append(inbox.id, b"Subject: two\r\n\r\nx\r\n".to_vec(), &[], None).unwrap();

        let out = d.path().join("out");
        let mut calls = 0;
        let zip = backup_account(&s, "dave", &out, &mut |_| calls += 1).unwrap();
        assert!(calls > 0);
        let name = zip.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.starts_with("localimap-dave-") && name.ends_with("-back.zip"), "{name}");

        // Restore into a fresh store under a new name.
        let d2 = tempfile::tempdir().unwrap();
        let s2 = Store::open(&d2.path().join("db"), &d2.path().join("mail")).unwrap();
        let r = restore(&s2, &zip, Some("erin"), None, &mut |_| {}).unwrap();
        assert!(r.created_account);
        assert_eq!(r.restored, 2);
        assert!(s2.verify_login("erin", "pw").unwrap().is_some());
        let a2 = s2.account("erin").unwrap().unwrap();
        let w2 = s2.mailbox(a2.id, "Work/2024").unwrap().unwrap();
        let rows = s2.fetch_rows(w2.id, &s2.uids(w2.id).unwrap(), false).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(store::has_flag(&rows[0].flags, "$Tag"));
        assert_eq!(rows[0].internal_date, 1_000_000);

        // Restoring again skips duplicates with a Message-ID.
        let r = restore(&s2, &zip, Some("erin"), None, &mut |_| {}).unwrap();
        assert_eq!(r.skipped_duplicates, 1);
    }
}
