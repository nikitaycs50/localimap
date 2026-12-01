//! IMAP4rev1 server.

pub mod fetch;
pub mod parser;
pub mod search;
pub mod session;

use crate::config::Config;
use crate::net::{Conn, Registry, Stream};
use crate::store::Store;
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

/// Everything a session needs. A new `Ctx` is built on every config
/// reload; existing sessions keep the one they started with.
pub struct Ctx {
    pub store: Arc<Store>,
    pub cfg: Config,
    pub tls: Option<TlsAcceptor>,
    pub registry: Arc<Registry>,
}

pub async fn serve(listener: TcpListener, ctx: Arc<Ctx>, implicit_tls: bool) {
    loop {
        let (mut tcp, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!("IMAP accept failed: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            }
        };
        let _ = tcp.set_nodelay(true);
        if ctx.registry.count() >= ctx.cfg.limits.max_connections {
            let _ = tcp.write_all(b"* BYE Too many connections\r\n").await;
            continue;
        }
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let stream = if implicit_tls {
                let Some(acc) = ctx.tls.clone() else { return };
                match acc.accept(tcp).await {
                    Ok(s) => Stream::Tls(Box::new(s)),
                    Err(e) => {
                        tracing::debug!("TLS handshake with {peer} failed: {e}");
                        return;
                    }
                }
            } else {
                Stream::Plain(tcp)
            };
            let conn = Conn::new(stream);
            let id = ctx.registry.register("IMAP", peer.to_string(), conn.tls);
            tracing::debug!("IMAP connection #{id} from {peer}");
            let mut s = session::Session::new(ctx.clone(), conn, id);
            if let Err(e) = s.run().await {
                tracing::debug!("IMAP connection #{id} ended: {e}");
            }
            ctx.registry.remove(id);
        });
    }
}
