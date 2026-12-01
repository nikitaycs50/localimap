//! `config.toml` handling.

use crate::paths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_IMAP_PORT: u16 = 1143;
pub const DEFAULT_IMAPS_PORT: u16 = 1993;
pub const DEFAULT_SMTP_PORT: u16 = 1025;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Address the servers listen on. `127.0.0.1` keeps everything private
    /// to this computer; `0.0.0.0` allows other devices on your network.
    pub bind_address: String,
    /// Where mail is stored. Empty = `<home>/mail`.
    pub mail_dir: String,
    /// Where backup archives go. Empty = `~/LocalIMAP Backups`.
    pub backup_dir: String,
    pub imap: ImapConfig,
    pub tls: TlsConfig,
    pub smtp: SmtpConfig,
    pub limits: Limits,
    pub log: LogConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ImapConfig {
    pub enabled: bool,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TlsConfig {
    /// Enables the implicit-TLS IMAP port and STARTTLS on the plain ports.
    pub enabled: bool,
    pub imaps_port: u16,
    /// PEM files. Empty = auto-generated self-signed certificate.
    pub cert_file: String,
    pub key_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SmtpConfig {
    /// Local "sink" SMTP server. It never relays mail to the internet; it
    /// only exists so that mail clients that insist on an outgoing server
    /// can finish account setup.
    pub enabled: bool,
    pub port: u16,
    /// Save submitted messages into the account's Sent folder (skipped when
    /// the mail client already saved its own copy there).
    pub save_to_sent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Limits {
    pub max_message_mb: u64,
    pub max_connections: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LogConfig {
    /// error | warn | info | debug | trace
    pub level: String,
    /// Log full IMAP protocol traffic (debugging only; never logs passwords).
    pub protocol_trace: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind_address: "127.0.0.1".into(),
            mail_dir: String::new(),
            backup_dir: String::new(),
            imap: ImapConfig::default(),
            tls: TlsConfig::default(),
            smtp: SmtpConfig::default(),
            limits: Limits::default(),
            log: LogConfig::default(),
        }
    }
}

impl Default for ImapConfig {
    fn default() -> Self {
        Self { enabled: true, port: DEFAULT_IMAP_PORT }
    }
}

impl Default for TlsConfig {
    fn default() -> Self {
        Self { enabled: false, imaps_port: DEFAULT_IMAPS_PORT, cert_file: String::new(), key_file: String::new() }
    }
}

impl Default for SmtpConfig {
    fn default() -> Self {
        Self { enabled: true, port: DEFAULT_SMTP_PORT, save_to_sent: true }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_message_mb: 200, max_connections: 256 }
    }
}

impl Default for LogConfig {
    fn default() -> Self {
        Self { level: "info".into(), protocol_trace: false }
    }
}

impl Config {
    /// Load the config file, creating it with defaults when missing.
    pub fn load() -> Result<Config> {
        let path = paths::config_file();
        if !path.exists() {
            let cfg = Config::default();
            paths::ensure_home()?;
            cfg.save()?;
            return Ok(cfg);
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        let cfg: Config = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        self.validate()?;
        paths::ensure_home()?;
        let body = toml::to_string_pretty(self)?;
        let text = format!(
            "# LocalIMAP configuration\n\
             # Changes are applied when the server reloads (`localimap reload`,\n\
             # the TUI, or a restart).\n\n{body}"
        );
        let path = paths::config_file();
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        self.bind_address
            .parse::<std::net::IpAddr>()
            .with_context(|| format!("bind_address '{}' is not an IP address", self.bind_address))?;
        let mut ports = vec![];
        if self.imap.enabled {
            ports.push(("imap.port", self.imap.port));
        }
        if self.tls.enabled {
            ports.push(("tls.imaps_port", self.tls.imaps_port));
        }
        if self.smtp.enabled {
            ports.push(("smtp.port", self.smtp.port));
        }
        for (n, p) in &ports {
            if *p == 0 {
                anyhow::bail!("{n} must not be 0");
            }
        }
        for i in 0..ports.len() {
            for j in i + 1..ports.len() {
                if ports[i].1 == ports[j].1 {
                    anyhow::bail!("{} and {} use the same port {}", ports[i].0, ports[j].0, ports[i].1);
                }
            }
        }
        if !["error", "warn", "info", "debug", "trace"].contains(&self.log.level.as_str()) {
            anyhow::bail!("log.level must be one of error, warn, info, debug, trace");
        }
        Ok(())
    }

    pub fn mail_dir(&self) -> PathBuf {
        if self.mail_dir.trim().is_empty() {
            paths::default_mail_dir()
        } else {
            expand_tilde(self.mail_dir.trim())
        }
    }

    pub fn backup_dir(&self) -> PathBuf {
        if self.backup_dir.trim().is_empty() {
            crate::backup::default_backup_dir()
        } else {
            expand_tilde(self.backup_dir.trim())
        }
    }

    pub fn is_loopback(&self) -> bool {
        self.bind_address.parse::<std::net::IpAddr>().map(|a| a.is_loopback()).unwrap_or(true)
    }

    /// Host name to give mail clients.
    pub fn client_host(&self) -> String {
        if self.is_loopback() {
            "127.0.0.1".into()
        } else {
            local_hostname()
        }
    }

    /// Set a value by dotted key (used by `localimap config set`).
    pub fn set_key(&mut self, key: &str, value: &str) -> Result<()> {
        let b = |v: &str| -> Result<bool> {
            match v.to_ascii_lowercase().as_str() {
                "true" | "yes" | "on" | "1" => Ok(true),
                "false" | "no" | "off" | "0" => Ok(false),
                _ => anyhow::bail!("expected true/false, got '{v}'"),
            }
        };
        let port = |v: &str| -> Result<u16> { v.parse::<u16>().with_context(|| format!("'{v}' is not a valid port")) };
        match key {
            "bind_address" => self.bind_address = value.to_string(),
            "mail_dir" => self.mail_dir = value.to_string(),
            "backup_dir" => self.backup_dir = value.to_string(),
            "imap.enabled" => self.imap.enabled = b(value)?,
            "imap.port" => self.imap.port = port(value)?,
            "tls.enabled" => self.tls.enabled = b(value)?,
            "tls.imaps_port" => self.tls.imaps_port = port(value)?,
            "tls.cert_file" => self.tls.cert_file = value.to_string(),
            "tls.key_file" => self.tls.key_file = value.to_string(),
            "smtp.enabled" => self.smtp.enabled = b(value)?,
            "smtp.port" => self.smtp.port = port(value)?,
            "smtp.save_to_sent" => self.smtp.save_to_sent = b(value)?,
            "limits.max_message_mb" => self.limits.max_message_mb = value.parse()?,
            "limits.max_connections" => self.limits.max_connections = value.parse()?,
            "log.level" => self.log.level = value.to_string(),
            "log.protocol_trace" => self.log.protocol_trace = b(value)?,
            _ => anyhow::bail!("unknown key '{key}'. Valid keys: {}", Self::KEYS.join(", ")),
        }
        self.validate()
    }

    pub const KEYS: &'static [&'static str] = &[
        "bind_address",
        "mail_dir",
        "backup_dir",
        "imap.enabled",
        "imap.port",
        "tls.enabled",
        "tls.imaps_port",
        "tls.cert_file",
        "tls.key_file",
        "smtp.enabled",
        "smtp.port",
        "smtp.save_to_sent",
        "limits.max_message_mb",
        "limits.max_connections",
        "log.level",
        "log.protocol_trace",
    ];
}

pub fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        if let Some(b) = directories::BaseDirs::new() {
            return b.home_dir().join(rest);
        }
    }
    PathBuf::from(p)
}

pub fn local_hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: buf is valid for writes of buf.len() bytes.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let h = String::from_utf8_lossy(&buf[..end]).to_string();
            if !h.is_empty() {
                return h;
            }
        }
    }
    "localhost".into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_roundtrip() {
        let c = Config::default();
        let s = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(c, back);
        assert_eq!(c.imap.port, 1143);
    }

    #[test]
    fn partial_file() {
        let c: Config = toml::from_str("[imap]\nport = 2000\n").unwrap();
        assert_eq!(c.imap.port, 2000);
        assert!(c.smtp.enabled);
    }

    #[test]
    fn set_keys() {
        let mut c = Config::default();
        c.set_key("imap.port", "1200").unwrap();
        assert_eq!(c.imap.port, 1200);
        assert!(c.set_key("smtp.port", "1200").is_err());
    }
}
