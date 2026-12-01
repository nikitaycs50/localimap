//! Control protocol between the daemon and the CLI/TUI: newline-delimited
//! JSON over a Unix domain socket in the LocalIMAP home directory.

use crate::net::ConnInfo;
use crate::paths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    Reload,
    Shutdown,
    Reindex { account: Option<String> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListenerInfo {
    pub name: String,
    pub addr: String,
    pub tls: bool,
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusInfo {
    pub pid: u32,
    pub version: String,
    pub started_at: i64,
    pub home: String,
    pub mail_dir: String,
    pub listeners: Vec<ListenerInfo>,
    pub connections: Vec<ConnInfo>,
    pub total_connections: u64,
    pub tls_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Response {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub status: Option<StatusInfo>,
}

impl Response {
    pub fn ok(msg: impl Into<String>) -> Response {
        Response { ok: true, message: Some(msg.into()), ..Default::default() }
    }
    pub fn err(msg: impl Into<String>) -> Response {
        Response { ok: false, error: Some(msg.into()), ..Default::default() }
    }
}

/// Send a request to the running daemon (blocking).
#[cfg(unix)]
pub fn request_timeout(req: &Request, timeout: Duration) -> Result<Response> {
    use std::os::unix::net::UnixStream;
    let sock = paths::control_socket();
    let mut s = UnixStream::connect(&sock).context("LocalIMAP server is not running")?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    s.write_all(line.as_bytes())?;
    let mut r = BufReader::new(s);
    let mut resp = String::new();
    r.read_line(&mut resp)?;
    serde_json::from_str(&resp).context("invalid response from server")
}

#[cfg(not(unix))]
pub fn request_timeout(_req: &Request, _timeout: Duration) -> Result<Response> {
    anyhow::bail!("the control socket is only supported on macOS and Linux for now")
}

pub fn request(req: &Request) -> Result<Response> {
    request_timeout(req, Duration::from_secs(10))
}

/// Quick status probe (short timeout, used by the TUI's refresh loop).
pub fn status() -> Option<StatusInfo> {
    request_timeout(&Request::Status, Duration::from_millis(800)).ok().and_then(|r| r.status)
}

pub fn is_running() -> bool {
    status().is_some()
}
