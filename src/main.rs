//! LocalIMAP - a local IMAP server for backing up and migrating mail.

#![allow(clippy::type_complexity, clippy::needless_range_loop)]

mod backup;
mod config;
mod control;
mod daemon;
mod dates;
mod imap;
mod mime;
mod mutf7;
mod net;
mod paths;
mod service;
mod smtp;
mod store;
mod tls;
mod tui;
mod wire;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use config::Config;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "localimap",
    version,
    about = "LocalIMAP - your own IMAP server on your computer, for mail backup and migration",
    long_about = "LocalIMAP runs an IMAP server on your computer. Add it to any mail client \
                  (Apple Mail, Thunderbird, Outlook, ...) and drag folders from other accounts \
                  into it to keep a local backup or to move mail between providers.\n\n\
                  Run `localimap` without arguments to open the interactive dashboard."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Open the interactive dashboard (default)
    Tui,
    /// Run the server in the foreground (used by launchd/systemd/brew services)
    Serve,
    /// Start the server in the background
    Start,
    /// Stop the background server
    Stop,
    /// Restart the background server
    Restart,
    /// Re-read config.toml and re-open ports without dropping connections
    Reload,
    /// Show whether the server is running and how to connect
    Status,
    /// Manage accounts
    #[command(subcommand)]
    Account(AccountCmd),
    /// Back up accounts to localimap-<account>-<timestamp>-back.zip
    Backup {
        /// Account to back up (default: all accounts)
        #[arg(short, long)]
        account: Option<String>,
        /// Output directory (default: backup_dir setting, ~/LocalIMAP Backups)
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Restore a backup archive
    Restore {
        /// The .zip archive created by `localimap backup`
        archive: PathBuf,
        /// Restore into this account instead of the original one
        #[arg(long = "as")]
        as_user: Option<String>,
        /// Ask for a new password when the account has to be created
        #[arg(long)]
        new_password: bool,
    },
    /// Rescan the mail directory (imports Maildir folders/files copied in by hand)
    Reindex {
        #[arg(short, long)]
        account: Option<String>,
    },
    /// Show or change settings
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Start LocalIMAP automatically at login (launchd / systemd)
    #[command(subcommand)]
    Service(ServiceCmd),
    /// Print the settings to enter in your mail client
    Setup {
        /// Account name to show in the instructions
        account: Option<String>,
    },
    /// Show where LocalIMAP keeps its files
    Paths,
    /// Regenerate the self-signed TLS certificate
    RegenerateCert,
}

#[derive(Subcommand)]
enum AccountCmd {
    /// Create an account (prompts for a password)
    Add {
        username: String,
        /// Password (prompted securely when omitted)
        #[arg(long)]
        password: Option<String>,
    },
    /// List accounts with message counts and sizes
    List,
    /// Delete an account
    Remove {
        username: String,
        /// Also delete the account's mail files from disk
        #[arg(long)]
        delete_mail: bool,
        /// Don't ask for confirmation
        #[arg(short, long)]
        yes: bool,
    },
    /// Change an account's password
    Passwd { username: String },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Print the current configuration
    Show,
    /// Print the path of config.toml
    Path,
    /// Get one value, e.g. `imap.port`
    Get { key: String },
    /// Set one value, e.g. `localimap config set imap.port 2143`
    Set { key: String, value: String },
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Start at login
    Install,
    /// Don't start at login anymore
    Uninstall,
    /// Show whether launch at login is enabled
    Status,
}

fn init_logging(cfg: &Config, to_file: bool) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::{fmt, prelude::*, EnvFilter};
    let level = if cfg.log.protocol_trace && cfg.log.level != "trace" { "debug" } else { cfg.log.level.as_str() };
    let filter =
        EnvFilter::try_from_env("LOCALIMAP_LOG").unwrap_or_else(|_| EnvFilter::new(format!("localimap={level},warn")));
    if to_file {
        let _ = std::fs::create_dir_all(paths::log_dir());
        // Simple rotation: keep the previous log when it grows past 10 MB.
        let lf = paths::log_file();
        if std::fs::metadata(&lf).map(|m| m.len() > 10 * 1024 * 1024).unwrap_or(false) {
            let _ = std::fs::rename(&lf, lf.with_extension("log.1"));
        }
        let appender = tracing_appender::rolling::never(paths::log_dir(), "localimap.log");
        let (nb, guard) = tracing_appender::non_blocking(appender);
        let file_layer = fmt::layer().with_writer(nb).with_ansi(false).with_target(false);
        let stderr_layer = if std::io::stderr().is_terminal() {
            Some(fmt::layer().with_writer(std::io::stderr).with_target(false))
        } else {
            None
        };
        tracing_subscriber::registry().with(filter).with(file_layer).with(stderr_layer).init();
        Some(guard)
    } else {
        tracing_subscriber::registry()
            .with(EnvFilter::new("localimap=warn"))
            .with(fmt::layer().with_writer(std::io::stderr).with_target(false))
            .init();
        None
    }
}

fn open_store(cfg: &Config) -> Result<std::sync::Arc<store::Store>> {
    paths::ensure_home()?;
    store::Store::open(&paths::database(), &cfg.mail_dir())
}

fn prompt_password(confirm: bool) -> Result<String> {
    loop {
        let p = rpassword::prompt_password("Password: ")?;
        if p.is_empty() {
            eprintln!("Password must not be empty.");
            continue;
        }
        if confirm {
            let p2 = rpassword::prompt_password("Repeat password: ")?;
            if p != p2 {
                eprintln!("Passwords don't match, try again.");
                continue;
            }
        }
        return Ok(p);
    }
}

pub fn human_bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn progress_bar(p: &backup::Progress) {
    let width = 30;
    let filled = (p.ratio() * width as f64).round() as usize;
    let bar: String = "█".repeat(filled) + &"░".repeat(width - filled);
    let mut cur = p.current.clone();
    if cur.chars().count() > 24 {
        cur = cur.chars().take(23).collect::<String>() + "…";
    }
    eprint!(
        "\r  {bar} {:>3}%  {}/{} msgs  {}/{}  {:<24}",
        (p.ratio() * 100.0).round() as u32,
        p.done_msgs,
        p.total_msgs,
        human_bytes(p.done_bytes),
        human_bytes(p.total_bytes),
        cur
    );
    let _ = std::io::stderr().flush();
}

fn print_status(cfg: &Config) {
    match control::status() {
        Some(st) => {
            let up = store::now() - st.started_at;
            println!("● LocalIMAP {} is running (pid {}, up {})", st.version, st.pid, tui::fmt_duration(up));
            for l in &st.listeners {
                if l.ok {
                    println!("  ✓ {:<6} {}", l.name, l.addr);
                } else {
                    println!("  ✗ {:<6} {}  - {}", l.name, l.addr, l.error.clone().unwrap_or_default());
                }
            }
            println!("  {} active connection(s)", st.connections.len());
        }
        None => {
            println!("○ LocalIMAP is not running. Start it with `localimap start` (or open `localimap`).");
            println!(
                "  Configured: IMAP {}:{}{}",
                cfg.bind_address,
                cfg.imap.port,
                if cfg.smtp.enabled { format!(", SMTP {}:{}", cfg.bind_address, cfg.smtp.port) } else { String::new() }
            );
        }
    }
    println!("  Data: {}", paths::home().display());
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let cmd = cli.command.unwrap_or(Command::Tui);
    let cfg = Config::load()?;

    match cmd {
        Command::Serve => {
            let _guard = init_logging(&cfg, true);
            let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
            let r = rt.block_on(daemon::run());
            if let Err(e) = &r {
                tracing::error!("server failed: {e:#}");
            }
            r
        }
        Command::Tui => tui::run(),
        other => {
            init_logging(&cfg, false);
            run_cli(other, cfg)
        }
    }
}

fn run_cli(cmd: Command, mut cfg: Config) -> Result<()> {
    match cmd {
        Command::Serve | Command::Tui => unreachable!(),
        Command::Start => println!("{}", service::start()?),
        Command::Stop => println!("{}", service::stop()?),
        Command::Restart => println!("{}", service::restart()?),
        Command::Reload => {
            let r = control::request(&control::Request::Reload)?;
            if r.ok {
                println!("{}", r.message.unwrap_or_else(|| "Reloaded".into()));
            } else {
                anyhow::bail!("{}", r.error.unwrap_or_default());
            }
        }
        Command::Status => print_status(&cfg),
        Command::Account(a) => {
            let store = open_store(&cfg)?;
            match a {
                AccountCmd::Add { username, password } => {
                    let pw = match password {
                        Some(p) => p,
                        None => prompt_password(true)?,
                    };
                    let acct = store.create_account(&username, &pw)?;
                    println!("✓ Created account '{}'", acct.username);
                    println!("  Folders: INBOX, Drafts, Sent, Archive, Junk, Trash");
                    println!("  Run `localimap setup {}` to see the mail client settings.", acct.username);
                }
                AccountCmd::List => {
                    let accts = store.list_accounts()?;
                    if accts.is_empty() {
                        println!("No accounts yet. Create one with `localimap account add <name>`.");
                    } else {
                        println!("{:<28} {:>8} {:>10} {:>10}", "ACCOUNT", "FOLDERS", "MESSAGES", "SIZE");
                        for a in accts {
                            let s = store.account_stats(a.id)?;
                            println!(
                                "{:<28} {:>8} {:>10} {:>10}",
                                a.username,
                                s.mailboxes,
                                s.messages,
                                human_bytes(s.bytes)
                            );
                        }
                    }
                }
                AccountCmd::Remove { username, delete_mail, yes } => {
                    if !yes {
                        eprint!(
                            "Delete account '{username}'{}? Type the account name to confirm: ",
                            if delete_mail { " AND all its mail files" } else { "" }
                        );
                        let mut s = String::new();
                        std::io::stdin().read_line(&mut s)?;
                        if s.trim() != username {
                            println!("Cancelled.");
                            return Ok(());
                        }
                    }
                    store.delete_account(&username, delete_mail)?;
                    println!(
                        "✓ Account '{username}' deleted{}",
                        if delete_mail { " together with its mail" } else { " (mail files kept on disk)" }
                    );
                }
                AccountCmd::Passwd { username } => {
                    if store.account(&username)?.is_none() {
                        anyhow::bail!("No account '{username}'");
                    }
                    let pw = prompt_password(true)?;
                    store.set_password(&username, &pw)?;
                    println!("✓ Password changed for '{username}'");
                }
            }
        }
        Command::Backup { account, out } => {
            let store = open_store(&cfg)?;
            let out = out.unwrap_or_else(|| cfg.backup_dir());
            let names: Vec<String> = match account {
                Some(a) => vec![a],
                None => store.list_accounts()?.into_iter().map(|a| a.username).collect(),
            };
            if names.is_empty() {
                anyhow::bail!("No accounts to back up");
            }
            for name in names {
                eprintln!("Backing up '{name}' …");
                let path = backup::backup_account(&store, &name, &out, &mut progress_bar)?;
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                eprintln!();
                println!("✓ {} ({})", path.display(), human_bytes(size));
            }
        }
        Command::Restore { archive, as_user, new_password } => {
            let store = open_store(&cfg)?;
            let m = backup::read_manifest(&archive)?;
            let target = as_user.clone().unwrap_or(m.username.clone());
            let total: usize = m.mailboxes.iter().map(|b| b.messages.len()).sum();
            eprintln!(
                "Restoring {total} messages in {} folders from '{}' (backup of {}, {}) into account '{target}' …",
                m.mailboxes.len(),
                archive.display(),
                m.username,
                m.created_at
            );
            let pw =
                if new_password && store.account(&target)?.is_none() { Some(prompt_password(true)?) } else { None };
            let r = backup::restore(&store, &archive, as_user.as_deref(), pw.as_deref(), &mut progress_bar)?;
            eprintln!();
            println!(
                "✓ Restored {} message(s) into {} folder(s) of '{}'{}{}",
                r.restored,
                r.mailboxes,
                r.username,
                if r.skipped_duplicates > 0 {
                    format!(", skipped {} already present", r.skipped_duplicates)
                } else {
                    String::new()
                },
                if r.created_account { " (account created with the password from the backup)" } else { "" }
            );
        }
        Command::Reindex { account } => {
            if control::is_running() {
                let r = control::request(&control::Request::Reindex { account })?;
                if r.ok {
                    println!("{}", r.message.unwrap_or_default());
                } else {
                    anyhow::bail!("{}", r.error.unwrap_or_default());
                }
            } else {
                let store = open_store(&cfg)?;
                println!("{}", daemon::reindex(&store, account.as_deref())?);
            }
        }
        Command::Config(c) => match c {
            ConfigCmd::Show => {
                println!("# {}", paths::config_file().display());
                print!("{}", toml::to_string_pretty(&cfg)?);
            }
            ConfigCmd::Path => println!("{}", paths::config_file().display()),
            ConfigCmd::Get { key } => {
                let v: toml::Value = toml::Value::try_from(&cfg)?;
                let mut cur = &v;
                for part in key.split('.') {
                    cur = cur.get(part).with_context(|| format!("unknown key '{key}'"))?;
                }
                println!("{cur}");
            }
            ConfigCmd::Set { key, value } => {
                cfg.set_key(&key, &value)?;
                cfg.save()?;
                println!("✓ {key} = {value}");
                if control::is_running() {
                    let r = control::request(&control::Request::Reload)?;
                    if r.ok {
                        println!("✓ Applied to the running server");
                    } else {
                        println!("! {}", r.error.unwrap_or_default());
                    }
                }
            }
        },
        Command::Service(s) => match s {
            ServiceCmd::Install => println!("{}", service::install()?),
            ServiceCmd::Uninstall => println!("{}", service::uninstall()?),
            ServiceCmd::Status => println!(
                "Launch at login: {}",
                match service::manager() {
                    service::Manager::None => "off".to_string(),
                    service::Manager::Launchd(l) => format!("on (launchd agent {l})"),
                    service::Manager::Homebrew => "on (brew services)".into(),
                    service::Manager::Systemd => "on (systemd user unit)".into(),
                }
            ),
        },
        Command::Setup { account } => {
            let user = account.unwrap_or_else(|| {
                open_store(&cfg)
                    .ok()
                    .and_then(|s| s.list_accounts().ok())
                    .and_then(|a| a.into_iter().next())
                    .map(|a| a.username)
                    .unwrap_or_else(|| "<your account>".into())
            });
            print!("{}", tui::print_guide(&cfg, &user));
        }
        Command::Paths => {
            println!("Home:     {}", paths::home().display());
            println!("Config:   {}", paths::config_file().display());
            println!("Database: {}", paths::database().display());
            println!("Mail:     {}", cfg.mail_dir().display());
            println!("Logs:     {}", paths::log_file().display());
            println!("TLS:      {}", paths::tls_dir().display());
            println!("Backups:  {}", cfg.backup_dir().display());
        }
        Command::RegenerateCert => {
            let (c, k) = tls::generate_self_signed()?;
            println!("✓ New certificate: {}\n  Key: {}", c.display(), k.display());
            if control::is_running() {
                let _ = control::request(&control::Request::Reload);
            }
        }
    }
    Ok(())
}
