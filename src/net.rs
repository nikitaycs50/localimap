//! Shared networking: plain/TLS streams, buffered line reading and the
//! registry of live connections shown in the TUI.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio_rustls::TlsAcceptor;

pub enum Stream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::server::TlsStream<TcpStream>>),
}

impl AsyncRead for Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_flush(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Stream::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Stream::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// A connection with an internal read buffer (cancel-safe line reads).
pub struct Conn {
    stream: Option<Stream>,
    rbuf: Vec<u8>,
    pub tls: bool,
}

impl Conn {
    pub fn new(stream: Stream) -> Conn {
        let tls = matches!(stream, Stream::Tls(_));
        Conn { stream: Some(stream), rbuf: Vec::with_capacity(8192), tls }
    }

    fn s(&mut self) -> io::Result<&mut Stream> {
        self.stream.as_mut().ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "closed"))
    }

    async fn fill(&mut self) -> io::Result<usize> {
        let mut tmp = [0u8; 16384];
        let n = self.s()?.read(&mut tmp).await?;
        self.rbuf.extend_from_slice(&tmp[..n]);
        Ok(n)
    }

    /// Read one line including its terminating LF. Returns `None` on EOF.
    /// Lines longer than `max` produce an `InvalidData` error.
    pub async fn read_line(&mut self, max: usize) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(pos) = self.rbuf.iter().position(|&c| c == b'\n') {
                let line: Vec<u8> = self.rbuf.drain(..=pos).collect();
                return Ok(Some(line));
            }
            if self.rbuf.len() > max {
                self.rbuf.clear();
                return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
            }
            if self.fill().await? == 0 {
                return Ok(None);
            }
        }
    }

    pub async fn read_exact_n(&mut self, n: usize) -> io::Result<Vec<u8>> {
        while self.rbuf.len() < n {
            if self.fill().await? == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof in literal"));
            }
        }
        Ok(self.rbuf.drain(..n).collect())
    }

    /// Discard `n` bytes without keeping them in memory.
    pub async fn skip_n(&mut self, mut n: usize) -> io::Result<()> {
        while n > 0 {
            if self.rbuf.is_empty() && self.fill().await? == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            let k = n.min(self.rbuf.len());
            self.rbuf.drain(..k);
            n -= k;
        }
        Ok(())
    }

    pub async fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let s = self.s()?;
        s.write_all(data).await?;
        s.flush().await
    }

    pub async fn shutdown(&mut self) {
        if let Some(s) = self.stream.as_mut() {
            let _ = s.shutdown().await;
        }
    }

    /// Upgrade a plain connection to TLS (STARTTLS).
    pub async fn start_tls(&mut self, acceptor: &TlsAcceptor) -> io::Result<()> {
        // Anything the client pipelined after STARTTLS must be discarded.
        self.rbuf.clear();
        match self.stream.take() {
            Some(Stream::Plain(tcp)) => {
                let tls = acceptor.accept(tcp).await?;
                self.stream = Some(Stream::Tls(Box::new(tls)));
                self.tls = true;
                Ok(())
            }
            other => {
                self.stream = other;
                Err(io::Error::other("already TLS"))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Connection registry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnInfo {
    pub id: u64,
    pub protocol: String,
    pub remote: String,
    pub tls: bool,
    pub account: Option<String>,
    pub client: Option<String>,
    pub mailbox: Option<String>,
    pub since: i64,
    pub last_active: i64,
    pub commands: u64,
    pub idle: bool,
}

#[derive(Default)]
pub struct Registry {
    next: AtomicU64,
    total: AtomicU64,
    conns: Mutex<HashMap<u64, ConnInfo>>,
}

impl Registry {
    pub fn register(&self, protocol: &str, remote: String, tls: bool) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        self.total.fetch_add(1, Ordering::Relaxed);
        let now = crate::store::now();
        self.conns.lock().unwrap().insert(
            id,
            ConnInfo {
                id,
                protocol: protocol.to_string(),
                remote,
                tls,
                account: None,
                client: None,
                mailbox: None,
                since: now,
                last_active: now,
                commands: 0,
                idle: false,
            },
        );
        id
    }

    pub fn update(&self, id: u64, f: impl FnOnce(&mut ConnInfo)) {
        if let Some(c) = self.conns.lock().unwrap().get_mut(&id) {
            f(c);
        }
    }

    pub fn remove(&self, id: u64) {
        self.conns.lock().unwrap().remove(&id);
    }

    pub fn list(&self) -> Vec<ConnInfo> {
        let mut v: Vec<ConnInfo> = self.conns.lock().unwrap().values().cloned().collect();
        v.sort_by_key(|c| c.id);
        v
    }

    pub fn count(&self) -> usize {
        self.conns.lock().unwrap().len()
    }

    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }
}
