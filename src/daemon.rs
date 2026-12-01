//! The background server process (`localimap serve`).

use crate::config::Config;
use crate::control::{ListenerInfo, Request, Response, StatusInfo};
use crate::imap::{self, Ctx};
use crate::net::Registry;
use crate::paths;
use crate::store::Store;
use anyhow::{Context, Result};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;

struct Listener {
    info: ListenerInfo,
    handle: Option<JoinHandle<()>>,
}

pub struct Daemon {
    store: Arc<Store>,
    registry: Arc<Registry>,
    started_at: i64,
    cfg: Mutex<Config>,
    listeners: Mutex<Vec<Listener>>,
    shutdown: Notify,
}

impl Daemon {
    async fn start_listeners(&self) {
        let cfg = self.cfg.lock().await.clone();
        let mut ls = self.listeners.lock().await;
        for l in ls.drain(..) {
            if let Some(h) = l.handle {
                h.abort();
                let _ = h.await;
            }
        }
        let ip: IpAddr = cfg.bind_address.parse().unwrap_or(IpAddr::from([127, 0, 0, 1]));
        let mut tls_error = None;
        let tls = if cfg.tls.enabled {
            match crate::tls::acceptor(&cfg) {
                Ok(a) => Some(a),
                Err(e) => {
                    tracing::error!("TLS disabled: {e:#}");
                    tls_error = Some(format!("{e:#}"));
                    None
                }
            }
        } else {
            None
        };
        let ctx = Arc::new(Ctx {
            store: self.store.clone(),
            cfg: cfg.clone(),
            tls: tls.clone(),
            registry: self.registry.clone(),
        });

        let mut specs: Vec<(&str, u16, bool, bool)> = Vec::new(); // name, port, implicit tls, smtp
        if cfg.imap.enabled {
            specs.push(("IMAP", cfg.imap.port, false, false));
        }
        if cfg.tls.enabled {
            specs.push(("IMAPS", cfg.tls.imaps_port, true, false));
        }
        if cfg.smtp.enabled {
            specs.push(("SMTP", cfg.smtp.port, false, true));
        }
        for (name, port, implicit, smtp) in specs {
            let addr = SocketAddr::new(ip, port);
            let mut info = ListenerInfo {
                name: name.to_string(),
                addr: addr.to_string(),
                tls: implicit || tls.is_some(),
                ok: false,
                error: None,
            };
            if implicit && tls.is_none() {
                info.error = Some(tls_error.clone().unwrap_or_else(|| "TLS unavailable".into()));
                ls.push(Listener { info, handle: None });
                continue;
            }
            match tokio::net::TcpListener::bind(addr).await {
                Ok(listener) => {
                    tracing::info!("{name} listening on {addr}");
                    info.ok = true;
                    let ctx = ctx.clone();
                    let handle = if smtp {
                        tokio::spawn(crate::smtp::serve(listener, ctx))
                    } else {
                        tokio::spawn(imap::serve(listener, ctx, implicit))
                    };
                    ls.push(Listener { info, handle: Some(handle) });
                }
                Err(e) => {
                    let msg = if e.kind() == std::io::ErrorKind::AddrInUse {
                        format!("port {port} is already in use by another program")
                    } else {
                        e.to_string()
                    };
                    tracing::error!("{name} could not listen on {addr}: {msg}");
                    info.error = Some(msg);
                    ls.push(Listener { info, handle: None });
                }
            }
        }
    }

    async fn status(&self) -> StatusInfo {
        let cfg = self.cfg.lock().await.clone();
        let ls = self.listeners.lock().await;
        StatusInfo {
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            started_at: self.started_at,
            home: paths::home().display().to_string(),
            mail_dir: cfg.mail_dir().display().to_string(),
            listeners: ls.iter().map(|l| l.info.clone()).collect(),
            connections: self.registry.list(),
            total_connections: self.registry.total(),
            tls_enabled: cfg.tls.enabled,
        }
    }

    async fn handle(&self, req: Request) -> Response {
        match req {
            Request::Status => Response { ok: true, status: Some(self.status().await), ..Default::default() },
            Request::Reload => match Config::load() {
                Ok(cfg) => {
                    let old_mail = self.cfg.lock().await.mail_dir();
                    if cfg.mail_dir() != old_mail {
                        return Response::err(
                            "mail_dir changed: please restart the server (localimap restart) to apply it",
                        );
                    }
                    *self.cfg.lock().await = cfg;
                    self.start_listeners().await;
                    tracing::info!("configuration reloaded");
                    let st = self.status().await;
                    let failed: Vec<String> = st
                        .listeners
                        .iter()
                        .filter(|l| !l.ok)
                        .map(|l| format!("{}: {}", l.name, l.error.clone().unwrap_or_default()))
                        .collect();
                    if failed.is_empty() {
                        Response {
                            ok: true,
                            message: Some("Configuration applied".into()),
                            status: Some(st),
                            ..Default::default()
                        }
                    } else {
                        Response { ok: false, error: Some(failed.join("; ")), status: Some(st), ..Default::default() }
                    }
                }
                Err(e) => Response::err(format!("{e:#}")),
            },
            Request::Shutdown => {
                self.shutdown.notify_one();
                Response::ok("Shutting down")
            }
            Request::Reindex { account } => {
                let store = self.store.clone();
                let res = tokio::task::spawn_blocking(move || reindex(&store, account.as_deref())).await;
                match res {
                    Ok(Ok(msg)) => Response::ok(msg),
                    Ok(Err(e)) => Response::err(format!("{e:#}")),
                    Err(e) => Response::err(e.to_string()),
                }
            }
        }
    }
}

pub fn reindex(store: &Store, account: Option<&str>) -> Result<String> {
    let accounts = store.list_accounts()?;
    let mut total = crate::store::ReindexReport::default();
    let mut n = 0;
    for a in accounts {
        if let Some(name) = account {
            if !a.username.eq_ignore_ascii_case(name) {
                continue;
            }
        }
        let r = store.reindex(a.id)?;
        total.mailboxes_added += r.mailboxes_added;
        total.messages_imported += r.messages_imported;
        total.messages_removed += r.messages_removed;
        n += 1;
    }
    if n == 0 {
        if let Some(name) = account {
            anyhow::bail!("No account '{name}'");
        }
    }
    Ok(format!(
        "Rescanned {n} account(s): {} folder(s) added, {} message(s) imported, {} missing message(s) removed",
        total.mailboxes_added, total.messages_imported, total.messages_removed
    ))
}

/// Run the server in the foreground until SIGINT/SIGTERM or a shutdown
/// request. SIGHUP reloads the configuration.
pub async fn run() -> Result<()> {
    paths::ensure_home()?;
    let cfg = Config::load()?;

    #[cfg(unix)]
    let control = {
        let sock = paths::control_socket();
        if crate::control::is_running() {
            anyhow::bail!("LocalIMAP is already running (control socket {})", sock.display());
        }
        let _ = std::fs::remove_file(&sock);
        let l = tokio::net::UnixListener::bind(&sock)
            .with_context(|| format!("binding control socket {}", sock.display()))?;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
        l
    };

    std::fs::write(paths::pid_file(), std::process::id().to_string())?;
    let store = Store::open(&paths::database(), &cfg.mail_dir())?;
    store.prune_expunged()?;
    store.clean_tmp();

    let daemon = Arc::new(Daemon {
        store: store.clone(),
        registry: Arc::new(Registry::default()),
        started_at: crate::store::now(),
        cfg: Mutex::new(cfg),
        listeners: Mutex::new(Vec::new()),
        shutdown: Notify::new(),
    });
    tracing::info!("LocalIMAP {} starting (home: {})", env!("CARGO_PKG_VERSION"), paths::home().display());
    daemon.start_listeners().await;

    // Pick up mail dropped into the mail directory while we were stopped.
    {
        let store = store.clone();
        tokio::task::spawn_blocking(move || match reindex(&store, None) {
            Ok(msg) => tracing::info!("{msg}"),
            Err(e) => tracing::warn!("startup rescan failed: {e:#}"),
        });
    }

    #[cfg(unix)]
    {
        let d = daemon.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = control.accept().await else { continue };
                let d = d.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let resp = match serde_json::from_str::<Request>(&line) {
                            Ok(req) => d.handle(req).await,
                            Err(e) => Response::err(format!("bad request: {e}")),
                        };
                        let mut out = serde_json::to_string(&resp).unwrap_or_default();
                        out.push('\n');
                        if w.write_all(out.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
    }

    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate())?;
        let mut hup = signal(SignalKind::hangup())?;
        let mut int = signal(SignalKind::interrupt())?;
        loop {
            tokio::select! {
                _ = term.recv() => break,
                _ = int.recv() => break,
                _ = daemon.shutdown.notified() => break,
                _ = hup.recv() => {
                    let r = daemon.handle(Request::Reload).await;
                    if let Some(e) = r.error { tracing::warn!("reload: {e}"); }
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = daemon.shutdown.notified() => {},
        }
    }

    tracing::info!("LocalIMAP shutting down");
    {
        let mut ls = daemon.listeners.lock().await;
        for l in ls.drain(..) {
            if let Some(h) = l.handle {
                h.abort();
            }
        }
    }
    let _ = std::fs::remove_file(paths::control_socket());
    let _ = std::fs::remove_file(paths::pid_file());
    Ok(())
}
