//! Local "sink" SMTP server.
//!
//! Some mail clients refuse to finish account setup without an outgoing
//! server. This SMTP server accepts mail from authenticated local users and
//! **never relays it anywhere**. Optionally the message is filed into the
//! account's Sent folder – unless the mail client already saved its own
//! copy there (detected by Message-ID), so you never get duplicates.

use crate::imap::Ctx;
use crate::net::{Conn, Stream};
use crate::store::Account;
use base64::Engine;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

const MAX_LINE: usize = 8 * 1024;

pub async fn serve(listener: TcpListener, ctx: Arc<Ctx>) {
    loop {
        let (mut tcp, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!("SMTP accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        if ctx.registry.count() >= ctx.cfg.limits.max_connections {
            let _ = tcp.write_all(b"421 Too many connections\r\n").await;
            continue;
        }
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let id = ctx.registry.register("SMTP", peer.to_string(), false);
            let mut s = SmtpSession { ctx: ctx.clone(), conn: Conn::new(Stream::Plain(tcp)), id, account: None };
            if let Err(e) = s.run().await {
                tracing::debug!("SMTP connection #{id} ended: {e}");
            }
            ctx.registry.remove(id);
        });
    }
}

struct SmtpSession {
    ctx: Arc<Ctx>,
    conn: Conn,
    id: u64,
    account: Option<Account>,
}

impl SmtpSession {
    async fn reply(&mut self, s: &str) -> std::io::Result<()> {
        self.conn.write_all(format!("{s}\r\n").as_bytes()).await
    }

    async fn line(&mut self) -> anyhow::Result<Option<String>> {
        match tokio::time::timeout(Duration::from_secs(300), self.conn.read_line(MAX_LINE)).await {
            Err(_) => Ok(None),
            Ok(r) => Ok(r?.map(|l| String::from_utf8_lossy(&l).trim_end_matches(['\r', '\n']).to_string())),
        }
    }

    async fn auth(&mut self, user: &str, pass: &str) -> anyhow::Result<()> {
        let store = self.ctx.store.clone();
        let (u, p) = (user.to_string(), pass.to_string());
        match tokio::task::spawn_blocking(move || store.verify_login(&u, &p)).await?? {
            Some(a) => {
                let name = a.username.clone();
                self.ctx.registry.update(self.id, |c| c.account = Some(name));
                self.account = Some(a);
                self.reply("235 2.7.0 Authentication successful").await?;
            }
            None => {
                tokio::time::sleep(Duration::from_millis(800)).await;
                self.reply("535 5.7.8 Authentication failed").await?;
            }
        }
        Ok(())
    }

    async fn run(&mut self) -> anyhow::Result<()> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let max = (self.ctx.cfg.limits.max_message_mb as usize).saturating_mul(1024 * 1024);
        self.reply("220 localhost LocalIMAP ESMTP sink - messages are stored locally and never relayed").await?;
        let mut have_from = false;
        let mut rcpts = 0usize;
        loop {
            let Some(line) = self.line().await? else { break };
            let upper = line.to_ascii_uppercase();
            let verb = upper.split_whitespace().next().unwrap_or("").to_string();
            self.ctx.registry.update(self.id, |c| {
                c.commands += 1;
                c.last_active = crate::store::now();
            });
            match verb.as_str() {
                "EHLO" => {
                    have_from = false;
                    rcpts = 0;
                    let mut lines = vec!["250-localhost greets you".to_string()];
                    if self.ctx.tls.is_some() && !self.conn.tls {
                        lines.push("250-STARTTLS".into());
                    }
                    lines.push(format!("250-SIZE {max}"));
                    lines.push("250-8BITMIME".into());
                    lines.push("250-ENHANCEDSTATUSCODES".into());
                    lines.push("250 AUTH PLAIN LOGIN".into());
                    self.reply(&lines.join("\r\n")).await?;
                }
                "HELO" => {
                    have_from = false;
                    rcpts = 0;
                    self.reply("250 localhost").await?;
                }
                "STARTTLS" => {
                    let Some(acc) = self.ctx.tls.clone() else {
                        self.reply("454 4.7.0 TLS not available").await?;
                        continue;
                    };
                    self.reply("220 2.0.0 Ready to start TLS").await?;
                    self.conn.start_tls(&acc).await?;
                    self.ctx.registry.update(self.id, |c| c.tls = true);
                    have_from = false;
                    rcpts = 0;
                }
                "AUTH" => {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    let mech = parts.get(1).map(|s| s.to_ascii_uppercase()).unwrap_or_default();
                    match mech.as_str() {
                        "PLAIN" => {
                            let resp = match parts.get(2) {
                                Some(r) => r.to_string(),
                                None => {
                                    self.reply("334 ").await?;
                                    self.line().await?.unwrap_or_default()
                                }
                            };
                            let raw = b64.decode(resp.trim()).unwrap_or_default();
                            let f: Vec<&[u8]> = raw.split(|&c| c == 0).collect();
                            if f.len() == 3 {
                                let u = String::from_utf8_lossy(f[1]).into_owned();
                                let p = String::from_utf8_lossy(f[2]).into_owned();
                                self.auth(&u, &p).await?;
                            } else {
                                self.reply("501 5.5.2 Invalid AUTH PLAIN data").await?;
                            }
                        }
                        "LOGIN" => {
                            let user = match parts.get(2) {
                                Some(r) => r.to_string(),
                                None => {
                                    self.reply("334 VXNlcm5hbWU6").await?;
                                    self.line().await?.unwrap_or_default()
                                }
                            };
                            self.reply("334 UGFzc3dvcmQ6").await?;
                            let pass = self.line().await?.unwrap_or_default();
                            let u = String::from_utf8_lossy(&b64.decode(user.trim()).unwrap_or_default()).into_owned();
                            let p = String::from_utf8_lossy(&b64.decode(pass.trim()).unwrap_or_default()).into_owned();
                            self.auth(&u, &p).await?;
                        }
                        _ => self.reply("504 5.5.4 Unsupported mechanism").await?,
                    }
                }
                "MAIL" => {
                    if self.account.is_none() {
                        // Allow unauthenticated use only when exactly one account exists.
                        let accts = self.ctx.store.list_accounts()?;
                        if accts.len() == 1 {
                            self.account = accts.into_iter().next();
                        } else {
                            self.reply("530 5.7.0 Authentication required").await?;
                            continue;
                        }
                    }
                    have_from = true;
                    rcpts = 0;
                    self.reply("250 2.1.0 OK").await?;
                }
                "RCPT" => {
                    if !have_from {
                        self.reply("503 5.5.1 Need MAIL first").await?;
                    } else {
                        rcpts += 1;
                        self.reply("250 2.1.5 OK").await?;
                    }
                }
                "DATA" => {
                    if !have_from || rcpts == 0 {
                        self.reply("503 5.5.1 Need RCPT first").await?;
                        continue;
                    }
                    self.reply("354 End data with <CR><LF>.<CR><LF>").await?;
                    let mut data: Vec<u8> = Vec::new();
                    let mut too_big = false;
                    loop {
                        let Some(l) = self.conn.read_line(max.max(MAX_LINE)).await? else {
                            anyhow::bail!("eof in DATA");
                        };
                        if l == b".\r\n" || l == b".\n" {
                            break;
                        }
                        if too_big {
                            continue;
                        }
                        let l = if l.starts_with(b"..") { &l[1..] } else { &l[..] };
                        data.extend_from_slice(l);
                        if data.len() > max {
                            too_big = true;
                            data.clear();
                        }
                    }
                    have_from = false;
                    rcpts = 0;
                    if too_big {
                        self.reply("552 5.3.4 Message too big").await?;
                        continue;
                    }
                    self.deliver(data);
                    self.reply("250 2.0.0 OK: stored locally by LocalIMAP (not relayed)").await?;
                }
                "RSET" => {
                    have_from = false;
                    rcpts = 0;
                    self.reply("250 2.0.0 OK").await?;
                }
                "NOOP" => self.reply("250 2.0.0 OK").await?,
                "VRFY" => self.reply("252 2.1.5 Cannot verify").await?,
                "HELP" => self.reply("214 LocalIMAP sink SMTP. Mail is never relayed.").await?,
                "QUIT" => {
                    self.reply("221 2.0.0 Bye").await?;
                    break;
                }
                _ => self.reply("502 5.5.2 Command not recognized").await?,
            }
        }
        self.conn.shutdown().await;
        Ok(())
    }

    fn deliver(&self, data: Vec<u8>) {
        let Some(acct) = self.account.clone() else { return };
        if !self.ctx.cfg.smtp.save_to_sent {
            tracing::info!("SMTP sink accepted a message from {} (discarded; save_to_sent=false)", acct.username);
            return;
        }
        let store = self.ctx.store.clone();
        tokio::spawn(async move {
            let parsed = crate::mime::parse(&data);
            let mid = parsed.header_str("message-id").map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            if mid.is_some() {
                // Give the mail client time to save its own copy to Sent.
                tokio::time::sleep(Duration::from_secs(20)).await;
            }
            let res = tokio::task::spawn_blocking(move || -> anyhow::Result<&'static str> {
                if let Some(mid) = &mid {
                    if store.has_message_id(acct.id, mid)? {
                        return Ok("client already saved a copy");
                    }
                }
                let sent = match store.special_mailbox(acct.id, "\\Sent")? {
                    Some(m) => m,
                    None => match store.mailbox(acct.id, "Sent")? {
                        Some(m) => m,
                        None => store.create_mailbox(acct.id, "Sent", Some("\\Sent"))?,
                    },
                };
                store.append(sent.id, data, &["\\Seen".to_string()], None)?;
                Ok("saved to Sent")
            })
            .await;
            match res {
                Ok(Ok(what)) => tracing::info!("SMTP sink: message accepted ({what})"),
                Ok(Err(e)) => tracing::warn!("SMTP sink: could not store message: {e:#}"),
                Err(e) => tracing::warn!("SMTP sink task failed: {e}"),
            }
        });
    }
}
