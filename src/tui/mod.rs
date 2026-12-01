//! Interactive dashboard.

mod guide;
mod ui;

pub use guide::setup_guide_lines;

use crate::backup::{self, Progress};
use crate::config::Config;
use crate::control::{self, Request, StatusInfo};
use crate::service;
use crate::store::{Account, AccountStats, Mailbox, MailboxStatus, Store};
use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::TableState;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub fn fmt_duration(secs: i64) -> String {
    let s = secs.max(0);
    let (d, h, m) = (s / 86400, (s % 86400) / 3600, (s % 3600) / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m {}s", s % 60)
    } else {
        format!("{s}s")
    }
}

pub fn print_guide(cfg: &Config, user: &str) -> String {
    guide::print_plain(&setup_guide_lines(cfg, user))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Dashboard,
    Accounts,
    Connections,
    Settings,
    Backup,
    Logs,
    Guide,
}

impl Tab {
    pub const ALL: [Tab; 7] =
        [Tab::Dashboard, Tab::Accounts, Tab::Connections, Tab::Settings, Tab::Backup, Tab::Logs, Tab::Guide];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Dashboard => "Dashboard",
            Tab::Accounts => "Accounts",
            Tab::Connections => "Connections",
            Tab::Settings => "Settings",
            Tab::Backup => "Backup",
            Tab::Logs => "Logs",
            Tab::Guide => "Setup Guide",
        }
    }

    pub fn short_title(self) -> &'static str {
        match self {
            Tab::Dashboard => "Home",
            Tab::Accounts => "Accounts",
            Tab::Connections => "Clients",
            Tab::Settings => "Settings",
            Tab::Backup => "Backup",
            Tab::Logs => "Logs",
            Tab::Guide => "Guide",
        }
    }

    fn index(self) -> usize {
        Tab::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Level {
    Info,
    Success,
    Warn,
    Error,
}

// ------------------------------------------------------------------ settings

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingKind {
    Bool,
    Port,
    Number,
    Text,
    Choice(&'static [&'static str]),
    LaunchAtLogin,
}

pub struct SettingDef {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: SettingKind,
}

pub const SETTINGS: &[SettingDef] = &[
    SettingDef {
        key: "bind_address",
        label: "Listen on",
        help: "127.0.0.1 keeps LocalIMAP private to this computer. 0.0.0.0 lets other devices on your network (e.g. a phone) connect - turn on TLS if you do that.",
        kind: SettingKind::Choice(&["127.0.0.1", "0.0.0.0"]),
    },
    SettingDef { key: "imap.enabled", label: "IMAP server", help: "The plain IMAP port your mail client connects to.", kind: SettingKind::Bool },
    SettingDef { key: "imap.port", label: "IMAP port", help: "Default 1143. Pick any free port above 1024.", kind: SettingKind::Port },
    SettingDef {
        key: "tls.enabled",
        label: "TLS encryption",
        help: "Adds an SSL/TLS port and STARTTLS. Uses an automatically generated self-signed certificate (your mail client will ask you to trust it once).",
        kind: SettingKind::Bool,
    },
    SettingDef { key: "tls.imaps_port", label: "IMAP SSL/TLS port", help: "Implicit-TLS IMAP port, default 1993. Only used when TLS is on.", kind: SettingKind::Port },
    SettingDef {
        key: "smtp.enabled",
        label: "Sink SMTP server",
        help: "A local outgoing server that never sends anything to the internet. Some mail clients refuse to finish setup without one.",
        kind: SettingKind::Bool,
    },
    SettingDef { key: "smtp.port", label: "SMTP port", help: "Default 1025.", kind: SettingKind::Port },
    SettingDef {
        key: "smtp.save_to_sent",
        label: "File SMTP mail in Sent",
        help: "Store messages submitted via SMTP in the Sent folder, unless the mail client already saved its own copy there.",
        kind: SettingKind::Bool,
    },
    SettingDef { key: "limits.max_message_mb", label: "Max message size (MB)", help: "Largest single message accepted via APPEND/SMTP.", kind: SettingKind::Number },
    SettingDef { key: "limits.max_connections", label: "Max connections", help: "Simultaneous client connections. Mail clients often open 5-10 each.", kind: SettingKind::Number },
    SettingDef { key: "log.level", label: "Log level", help: "How much the server writes to the log (Logs tab).", kind: SettingKind::Choice(&["error", "warn", "info", "debug", "trace"]) },
    SettingDef { key: "log.protocol_trace", label: "Protocol trace", help: "Log every IMAP command and response (passwords are hidden). For troubleshooting only.", kind: SettingKind::Bool },
    SettingDef {
        key: "mail_dir",
        label: "Mail folder",
        help: "Where messages are stored (empty = inside the LocalIMAP data folder). Changing it requires a restart; existing mail is not moved.",
        kind: SettingKind::Text,
    },
    SettingDef {
        key: "__launch_at_login",
        label: "Start at login",
        help: "Run LocalIMAP automatically in the background when you log in (launchd / systemd). Applied immediately.",
        kind: SettingKind::LaunchAtLogin,
    },
];

pub fn setting_value(cfg: &Config, key: &str) -> String {
    let v = match toml::Value::try_from(cfg) {
        Ok(v) => v,
        Err(_) => return String::new(),
    };
    let mut cur = &v;
    for part in key.split('.') {
        match cur.get(part) {
            Some(x) => cur = x,
            None => return String::new(),
        }
    }
    match cur {
        toml::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// --------------------------------------------------------------------- modals

#[derive(Debug, Clone)]
pub struct Field {
    pub label: String,
    pub value: String,
    pub masked: bool,
    pub hint: String,
}

impl Field {
    fn new(label: &str, value: &str, masked: bool, hint: &str) -> Field {
        Field { label: label.into(), value: value.into(), masked, hint: hint.into() }
    }
}

#[derive(Debug, Clone)]
pub enum FormPurpose {
    AddAccount,
    ChangePassword(String),
    EditSetting(&'static str),
    Restore,
    BackupDir,
}

#[derive(Debug, Clone)]
pub struct Form {
    pub title: String,
    pub intro: String,
    pub fields: Vec<Field>,
    pub focus: usize,
    pub purpose: FormPurpose,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    DeleteAccount { username: String },
    StopServer,
    DiscardSettings,
    ToggleLaunchAtLogin(bool),
}

#[derive(Debug, Clone)]
pub enum Modal {
    Form(Form),
    Confirm { title: String, body: Vec<String>, action: ConfirmAction, danger: bool, choice_yes: bool },
    Help,
}

// ----------------------------------------------------------------------- jobs

pub enum JobMsg {
    Progress(Progress),
    Done(Result<String, String>),
}

pub struct Job {
    pub title: String,
    pub rx: mpsc::Receiver<JobMsg>,
    pub progress: Option<Progress>,
    pub started: Instant,
    pub refresh_after: bool,
}

pub struct AccountRow {
    pub account: Account,
    pub stats: AccountStats,
}

pub struct App {
    pub cfg: Config,
    pub draft: Config,
    pub store: Option<Arc<Store>>,
    pub store_error: Option<String>,
    pub status: Option<StatusInfo>,
    pub accounts: Vec<AccountRow>,
    pub mailboxes: Vec<(Mailbox, MailboxStatus)>,
    pub mailboxes_for: Option<i64>,
    pub tab: Tab,
    pub acct_state: TableState,
    pub conn_state: TableState,
    pub backup_state: TableState,
    pub settings_sel: usize,
    pub logs: Vec<String>,
    pub logs_scroll: usize,
    pub logs_follow: bool,
    pub guide_scroll: u16,
    pub modal: Option<Modal>,
    pub toast: Option<(String, Level, Instant)>,
    pub job: Option<Job>,
    pub backups: Vec<(PathBuf, u64, SystemTime)>,
    pub backup_dir: PathBuf,
    pub launch_at_login: bool,
    pub tick: u64,
    last_status: Instant,
    last_data: Instant,
    quit: bool,
}

impl App {
    fn new() -> App {
        let cfg = Config::load().unwrap_or_default();
        let mut app = App {
            draft: cfg.clone(),
            cfg,
            store: None,
            store_error: None,
            status: None,
            accounts: Vec::new(),
            mailboxes: Vec::new(),
            mailboxes_for: None,
            tab: Tab::Dashboard,
            acct_state: TableState::default().with_selected(Some(0)),
            conn_state: TableState::default().with_selected(Some(0)),
            backup_state: TableState::default().with_selected(Some(0)),
            settings_sel: 0,
            logs: Vec::new(),
            logs_scroll: 0,
            logs_follow: true,
            guide_scroll: 0,
            modal: None,
            toast: None,
            job: None,
            backups: Vec::new(),
            backup_dir: PathBuf::new(),
            launch_at_login: service::launch_at_login_enabled(),
            tick: 0,
            last_status: Instant::now() - Duration::from_secs(10),
            last_data: Instant::now() - Duration::from_secs(10),
            quit: false,
        };
        app.backup_dir = app.cfg.backup_dir();
        app.open_store();
        app
    }

    fn open_store(&mut self) {
        match crate::paths::ensure_home()
            .map_err(anyhow::Error::from)
            .and_then(|_| Store::open(&crate::paths::database(), &self.cfg.mail_dir()))
        {
            Ok(s) => {
                self.store = Some(s);
                self.store_error = None;
            }
            Err(e) => self.store_error = Some(format!("{e:#}")),
        }
    }

    pub fn running(&self) -> bool {
        self.status.is_some()
    }

    pub fn toast(&mut self, msg: impl Into<String>, level: Level) {
        self.toast = Some((msg.into(), level, Instant::now()));
    }

    pub fn selected_account(&self) -> Option<&AccountRow> {
        self.acct_state.selected().and_then(|i| self.accounts.get(i))
    }

    pub fn dirty(&self) -> bool {
        self.cfg != self.draft
    }

    // ------------------------------------------------------------- refresh

    fn refresh(&mut self, force: bool) {
        if force || self.last_status.elapsed() > Duration::from_millis(1000) {
            self.status = control::status();
            self.last_status = Instant::now();
        }
        if force || self.last_data.elapsed() > Duration::from_millis(2500) {
            self.last_data = Instant::now();
            self.refresh_data();
        }
        if self.tab == Tab::Logs {
            self.load_logs();
        }
        if let Some((_, _, t)) = &self.toast {
            if t.elapsed() > Duration::from_secs(6) {
                self.toast = None;
            }
        }
    }

    fn refresh_data(&mut self) {
        if let Some(store) = self.store.clone() {
            match store.list_accounts() {
                Ok(accts) => {
                    self.accounts = accts
                        .into_iter()
                        .map(|a| {
                            let stats = store.account_stats(a.id).unwrap_or_default();
                            AccountRow { account: a, stats }
                        })
                        .collect();
                }
                Err(e) => self.store_error = Some(e.to_string()),
            }
            clamp(&mut self.acct_state, self.accounts.len());
            clamp(&mut self.backup_state, self.accounts.len());
            let sel = self.selected_account().map(|a| a.account.id);
            if let Some(id) = sel {
                self.mailboxes = store
                    .list_mailboxes(id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|m| {
                        let st = store.status(m.id).unwrap_or_default();
                        (m, st)
                    })
                    .collect();
                self.mailboxes_for = Some(id);
            } else {
                self.mailboxes.clear();
                self.mailboxes_for = None;
            }
        }
        self.backups = backup::list_backups(&self.backup_dir);
        self.launch_at_login = service::launch_at_login_enabled();
        let n = self.status.as_ref().map(|s| s.connections.len()).unwrap_or(0);
        clamp(&mut self.conn_state, n);
    }

    fn load_logs(&mut self) {
        let path = crate::paths::log_file();
        let Ok(data) = std::fs::read(&path) else {
            self.logs = vec![format!("No log yet ({})", path.display())];
            return;
        };
        let start = data.len().saturating_sub(256 * 1024);
        let text = String::from_utf8_lossy(&data[start..]);
        let mut lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
        if start > 0 && !lines.is_empty() {
            lines.remove(0);
        }
        if lines.len() > 2000 {
            lines.drain(..lines.len() - 2000);
        }
        self.logs = lines;
    }

    // ---------------------------------------------------------------- jobs

    fn spawn_job(&mut self, title: &str, refresh_after: bool, f: impl FnOnce(mpsc::Sender<JobMsg>) + Send + 'static) {
        if self.job.is_some() {
            self.toast("Please wait for the current task to finish", Level::Warn);
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || f(tx));
        self.job = Some(Job { title: title.into(), rx, progress: None, started: Instant::now(), refresh_after });
    }

    fn poll_job(&mut self) {
        let Some(job) = self.job.as_mut() else { return };
        let mut done = None;
        while let Ok(msg) = job.rx.try_recv() {
            match msg {
                JobMsg::Progress(p) => job.progress = Some(p),
                JobMsg::Done(r) => done = Some(r),
            }
        }
        if let Some(r) = done {
            let refresh = job.refresh_after;
            self.job = None;
            match r {
                Ok(m) => self.toast(m, Level::Success),
                Err(e) => self.toast(e, Level::Error),
            }
            if refresh {
                self.cfg = Config::load().unwrap_or_else(|_| self.cfg.clone());
                self.refresh(true);
            }
        }
    }

    fn start_stop(&mut self) {
        if self.running() {
            let n = self.status.as_ref().map(|s| s.connections.len()).unwrap_or(0);
            if n > 0 {
                self.modal = Some(Modal::Confirm {
                    title: "Stop LocalIMAP?".into(),
                    body: vec![
                        format!("{n} mail client connection(s) are active."),
                        "They will be disconnected; your mail clients will show the".into(),
                        "account as offline until the server is started again.".into(),
                    ],
                    action: ConfirmAction::StopServer,
                    danger: true,
                    choice_yes: false,
                });
            } else {
                self.do_stop();
            }
        } else {
            self.spawn_job("Starting server", true, |tx| {
                let r = service::start().map_err(|e| format!("{e:#}"));
                let _ = tx.send(JobMsg::Done(r));
            });
        }
    }

    fn do_stop(&mut self) {
        self.spawn_job("Stopping server", true, |tx| {
            let r = service::stop().map_err(|e| format!("{e:#}"));
            let _ = tx.send(JobMsg::Done(r));
        });
    }

    fn restart(&mut self) {
        self.spawn_job("Restarting server", true, |tx| {
            let r = service::restart().map_err(|e| format!("{e:#}"));
            let _ = tx.send(JobMsg::Done(r));
        });
    }

    fn backup(&mut self, usernames: Vec<String>) {
        let Some(store) = self.store.clone() else { return };
        if usernames.is_empty() {
            self.toast("Create an account first", Level::Warn);
            return;
        }
        let dir = self.backup_dir.clone();
        let title = if usernames.len() == 1 {
            format!("Backing up '{}'", usernames[0])
        } else {
            format!("Backing up {} accounts", usernames.len())
        };
        self.spawn_job(&title, true, move |tx| {
            let mut made = Vec::new();
            for u in &usernames {
                let tx2 = tx.clone();
                let mut last = Instant::now() - Duration::from_secs(1);
                let r = backup::backup_account(&store, u, &dir, &mut |p| {
                    if last.elapsed() > Duration::from_millis(80) || p.current == "done" {
                        last = Instant::now();
                        let mut p = p.clone();
                        if usernames.len() > 1 {
                            p.current = format!("{u}: {}", p.current);
                        }
                        let _ = tx2.send(JobMsg::Progress(p));
                    }
                });
                match r {
                    Ok(path) => made.push(path),
                    Err(e) => {
                        let _ = tx.send(JobMsg::Done(Err(format!("Backup of '{u}' failed: {e:#}"))));
                        return;
                    }
                }
            }
            let msg = if made.len() == 1 {
                let size = std::fs::metadata(&made[0]).map(|m| m.len()).unwrap_or(0);
                format!(
                    "Saved {} ({})",
                    made[0].file_name().unwrap_or_default().to_string_lossy(),
                    crate::human_bytes(size)
                )
            } else {
                format!("Saved {} backups to {}", made.len(), dir.display())
            };
            let _ = tx.send(JobMsg::Done(Ok(msg)));
        });
    }

    fn restore(&mut self, path: PathBuf, as_user: Option<String>, password: Option<String>) {
        let Some(store) = self.store.clone() else { return };
        self.spawn_job("Restoring backup", true, move |tx| {
            let tx2 = tx.clone();
            let mut last = Instant::now() - Duration::from_secs(1);
            let r = backup::restore(&store, &path, as_user.as_deref(), password.as_deref(), &mut |p| {
                if last.elapsed() > Duration::from_millis(80) || p.current == "done" {
                    last = Instant::now();
                    let _ = tx2.send(JobMsg::Progress(p.clone()));
                }
            });
            let msg = match r {
                Ok(r) => Ok(format!(
                    "Restored {} message(s) into '{}'{}",
                    r.restored,
                    r.username,
                    if r.skipped_duplicates > 0 {
                        format!(" ({} already present, skipped)", r.skipped_duplicates)
                    } else {
                        String::new()
                    }
                )),
                Err(e) => Err(format!("Restore failed: {e:#}")),
            };
            let _ = tx.send(JobMsg::Done(msg));
        });
    }

    fn reindex(&mut self, account: Option<String>) {
        let running = self.running();
        let store = self.store.clone();
        self.spawn_job("Rescanning mail folder", true, move |tx| {
            let r = if running {
                match control::request(&Request::Reindex { account }) {
                    Ok(r) if r.ok => Ok(r.message.unwrap_or_default()),
                    Ok(r) => Err(r.error.unwrap_or_default()),
                    Err(e) => Err(format!("{e:#}")),
                }
            } else if let Some(store) = store {
                crate::daemon::reindex(&store, account.as_deref()).map_err(|e| format!("{e:#}"))
            } else {
                Err("storage unavailable".into())
            };
            let _ = tx.send(JobMsg::Done(r));
        });
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.draft.save() {
            self.toast(format!("Not saved: {e:#}"), Level::Error);
            return;
        }
        let mail_dir_changed = self.cfg.mail_dir() != self.draft.mail_dir();
        self.cfg = self.draft.clone();
        if mail_dir_changed {
            self.store = None;
            self.open_store();
        }
        if !self.running() {
            self.toast("Settings saved. They apply when the server starts.", Level::Success);
            return;
        }
        if mail_dir_changed {
            self.restart();
            return;
        }
        match control::request(&Request::Reload) {
            Ok(r) if r.ok => self.toast("Settings saved and applied", Level::Success),
            Ok(r) => self.toast(format!("Saved, but: {}", r.error.unwrap_or_default()), Level::Warn),
            Err(e) => self.toast(format!("Saved, but reload failed: {e:#}"), Level::Warn),
        }
        self.refresh(true);
    }

    fn open_folder(&mut self, path: PathBuf) {
        let _ = std::fs::create_dir_all(&path);
        let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        match std::process::Command::new(opener)
            .arg(&path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(_) => self.toast(format!("Opened {}", path.display()), Level::Info),
            Err(e) => self.toast(format!("Could not open folder: {e}"), Level::Error),
        }
    }

    // -------------------------------------------------------------- input

    fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.modal.is_some() {
            self.on_modal_key(key);
            return;
        }
        // Global keys.
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => {
                if self.dirty() {
                    self.modal = Some(Modal::Confirm {
                        title: "Unsaved settings".into(),
                        body: vec!["You changed settings without saving.".into(), "Quit and discard them?".into()],
                        action: ConfirmAction::DiscardSettings,
                        danger: true,
                        choice_yes: false,
                    });
                } else {
                    self.quit = true;
                }
                return;
            }
            KeyCode::Char('?') | KeyCode::F(1) => {
                self.modal = Some(Modal::Help);
                return;
            }
            KeyCode::Tab | KeyCode::Right => {
                self.tab = Tab::ALL[(self.tab.index() + 1) % Tab::ALL.len()];
                self.refresh(true);
                return;
            }
            KeyCode::BackTab | KeyCode::Left => {
                self.tab = Tab::ALL[(self.tab.index() + Tab::ALL.len() - 1) % Tab::ALL.len()];
                self.refresh(true);
                return;
            }
            KeyCode::Char(c @ '1'..='7') => {
                self.tab = Tab::ALL[(c as usize) - ('1' as usize)];
                self.refresh(true);
                return;
            }
            KeyCode::Char('s') if self.tab != Tab::Settings => {
                self.start_stop();
                return;
            }
            KeyCode::Char('R') => {
                if self.running() {
                    self.restart();
                } else {
                    self.start_stop();
                }
                return;
            }
            _ => {}
        }
        match self.tab {
            Tab::Dashboard => match key.code {
                KeyCode::Char('a') => self.open_add_account(),
                KeyCode::Char('b') => {
                    let all = self.accounts.iter().map(|a| a.account.username.clone()).collect();
                    self.backup(all);
                }
                KeyCode::Char('g') => self.tab = Tab::Guide,
                KeyCode::Char('o') => self.open_folder(self.cfg.mail_dir()),
                _ => {}
            },
            Tab::Accounts => match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    move_sel(&mut self.acct_state, self.accounts.len(), -1);
                    self.refresh_data();
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    move_sel(&mut self.acct_state, self.accounts.len(), 1);
                    self.refresh_data();
                }
                KeyCode::Char('a') => self.open_add_account(),
                KeyCode::Char('d') | KeyCode::Delete => {
                    if let Some(a) = self.selected_account() {
                        let u = a.account.username.clone();
                        let msgs = a.stats.messages;
                        self.modal = Some(Modal::Confirm {
                            title: format!("Delete account '{u}'?"),
                            body: vec![
                                format!("The account and its {msgs} message(s) will be removed from LocalIMAP."),
                                "By default the mail files are kept on disk in the mail folder.".into(),
                                "Press 'x' instead of 'y' to also delete the mail files permanently.".into(),
                            ],
                            action: ConfirmAction::DeleteAccount { username: u },
                            danger: true,
                            choice_yes: false,
                        });
                    }
                }
                KeyCode::Char('p') => {
                    if let Some(a) = self.selected_account() {
                        let u = a.account.username.clone();
                        self.modal = Some(Modal::Form(Form {
                            title: format!("Change password for '{u}'"),
                            intro: "Mail clients using this account will ask for the new password.".into(),
                            fields: vec![
                                Field::new("New password", "", true, ""),
                                Field::new("Repeat password", "", true, ""),
                            ],
                            focus: 0,
                            purpose: FormPurpose::ChangePassword(u),
                            error: None,
                        }));
                    }
                }
                KeyCode::Char('b') => {
                    if let Some(a) = self.selected_account() {
                        let u = a.account.username.clone();
                        self.backup(vec![u]);
                    }
                }
                KeyCode::Char('i') => {
                    let u = self.selected_account().map(|a| a.account.username.clone());
                    self.reindex(u);
                }
                KeyCode::Char('o') => {
                    if let Some(a) = self.selected_account() {
                        let p = self.cfg.mail_dir().join(&a.account.dir);
                        self.open_folder(p);
                    }
                }
                KeyCode::Char('g') | KeyCode::Enter => self.tab = Tab::Guide,
                _ => {}
            },
            Tab::Connections => match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    let n = self.status.as_ref().map(|s| s.connections.len()).unwrap_or(0);
                    move_sel(&mut self.conn_state, n, -1)
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let n = self.status.as_ref().map(|s| s.connections.len()).unwrap_or(0);
                    move_sel(&mut self.conn_state, n, 1)
                }
                _ => {}
            },
            Tab::Settings => self.on_settings_key(key),
            Tab::Backup => match key.code {
                KeyCode::Up | KeyCode::Char('k') => move_sel(&mut self.backup_state, self.accounts.len(), -1),
                KeyCode::Down | KeyCode::Char('j') => move_sel(&mut self.backup_state, self.accounts.len(), 1),
                KeyCode::Enter | KeyCode::Char('b') => {
                    if let Some(a) = self.backup_state.selected().and_then(|i| self.accounts.get(i)) {
                        let u = a.account.username.clone();
                        self.backup(vec![u]);
                    }
                }
                KeyCode::Char('A') => {
                    let all = self.accounts.iter().map(|a| a.account.username.clone()).collect();
                    self.backup(all);
                }
                KeyCode::Char('r') => {
                    let latest = self.backups.first().map(|b| b.0.display().to_string()).unwrap_or_default();
                    self.modal = Some(Modal::Form(Form {
                        title: "Restore a backup".into(),
                        intro: "Messages already present (same Message-ID) are skipped, so restoring twice is safe."
                            .into(),
                        fields: vec![
                            Field::new("Backup file", &latest, false, "path to a localimap-…-back.zip"),
                            Field::new("Into account", "", false, "empty = the account stored in the backup"),
                            Field::new(
                                "Password",
                                "",
                                true,
                                "only if the account must be created; empty = keep old password",
                            ),
                        ],
                        focus: 0,
                        purpose: FormPurpose::Restore,
                        error: None,
                    }));
                }
                KeyCode::Char('f') => {
                    let cur = self.backup_dir.display().to_string();
                    self.modal = Some(Modal::Form(Form {
                        title: "Backup folder".into(),
                        intro: "Where backup archives are written. Saved to config.toml (backup_dir).".into(),
                        fields: vec![Field::new("Folder", &cur, false, "~ is expanded")],
                        focus: 0,
                        purpose: FormPurpose::BackupDir,
                        error: None,
                    }));
                }
                KeyCode::Char('o') => self.open_folder(self.backup_dir.clone()),
                _ => {}
            },
            Tab::Logs => {
                let n = self.logs.len();
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.logs_follow = false;
                        self.logs_scroll = self.logs_scroll.saturating_add(1).min(n.saturating_sub(1));
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        self.logs_scroll = self.logs_scroll.saturating_sub(1);
                        if self.logs_scroll == 0 {
                            self.logs_follow = true;
                        }
                    }
                    KeyCode::PageUp => {
                        self.logs_follow = false;
                        self.logs_scroll = self.logs_scroll.saturating_add(20).min(n.saturating_sub(1));
                    }
                    KeyCode::PageDown => {
                        self.logs_scroll = self.logs_scroll.saturating_sub(20);
                        if self.logs_scroll == 0 {
                            self.logs_follow = true;
                        }
                    }
                    KeyCode::Home => {
                        self.logs_follow = false;
                        self.logs_scroll = n.saturating_sub(1);
                    }
                    KeyCode::End | KeyCode::Char('f') => {
                        self.logs_follow = true;
                        self.logs_scroll = 0;
                    }
                    KeyCode::Char('o') => self.open_folder(crate::paths::log_dir()),
                    _ => {}
                }
            }
            Tab::Guide => match key.code {
                KeyCode::Up | KeyCode::Char('k') => self.guide_scroll = self.guide_scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => self.guide_scroll = self.guide_scroll.saturating_add(1),
                KeyCode::PageUp => self.guide_scroll = self.guide_scroll.saturating_sub(15),
                KeyCode::PageDown | KeyCode::Char(' ') => self.guide_scroll = self.guide_scroll.saturating_add(15),
                KeyCode::Home => self.guide_scroll = 0,
                _ => {}
            },
        }
    }

    fn open_add_account(&mut self) {
        self.modal = Some(Modal::Form(Form {
            title: "New account".into(),
            intro: "Each account has its own login and folders (INBOX, Sent, Drafts, Archive, Junk, Trash).".into(),
            fields: vec![
                Field::new("Username", "", false, "letters, digits and . _ @ + -   e.g. nikita or work"),
                Field::new("Password", "", true, ""),
                Field::new("Repeat password", "", true, ""),
            ],
            focus: 0,
            purpose: FormPurpose::AddAccount,
            error: None,
        }));
    }

    fn on_settings_key(&mut self, key: KeyEvent) {
        let n = SETTINGS.len();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.settings_sel = (self.settings_sel + n - 1) % n,
            KeyCode::Down | KeyCode::Char('j') => self.settings_sel = (self.settings_sel + 1) % n,
            KeyCode::Enter | KeyCode::Char(' ') => {
                let def = &SETTINGS[self.settings_sel];
                match def.kind {
                    SettingKind::Bool => {
                        let cur = setting_value(&self.draft, def.key) == "true";
                        let mut d = self.draft.clone();
                        match d.set_key(def.key, if cur { "false" } else { "true" }) {
                            Ok(()) => self.draft = d,
                            Err(e) => self.toast(format!("{e:#}"), Level::Error),
                        }
                    }
                    SettingKind::Choice(opts) => {
                        let cur = setting_value(&self.draft, def.key);
                        let i = opts.iter().position(|o| *o == cur).map(|i| (i + 1) % opts.len()).unwrap_or(0);
                        let mut d = self.draft.clone();
                        match d.set_key(def.key, opts[i]) {
                            Ok(()) => self.draft = d,
                            Err(e) => self.toast(format!("{e:#}"), Level::Error),
                        }
                    }
                    SettingKind::LaunchAtLogin => {
                        let enable = !self.launch_at_login;
                        self.modal = Some(Modal::Confirm {
                            title: if enable { "Start LocalIMAP at login?" } else { "Stop starting at login?" }.into(),
                            body: if enable {
                                vec![
                                    "LocalIMAP will run in the background whenever you log in,".into(),
                                    "so your mail clients can always reach it.".into(),
                                    "(Installs a launchd agent / systemd user unit.)".into(),
                                ]
                            } else {
                                vec!["The login item is removed. The server keeps running until stopped.".into()]
                            },
                            action: ConfirmAction::ToggleLaunchAtLogin(enable),
                            danger: false,
                            choice_yes: true,
                        });
                    }
                    _ => {
                        let cur = setting_value(&self.draft, def.key);
                        self.modal = Some(Modal::Form(Form {
                            title: def.label.to_string(),
                            intro: def.help.to_string(),
                            fields: vec![Field::new(def.label, &cur, false, "")],
                            focus: 0,
                            purpose: FormPurpose::EditSetting(def.key),
                            error: None,
                        }));
                    }
                }
            }
            KeyCode::Char('w') | KeyCode::Char('s') => {
                if self.dirty() {
                    self.save_settings();
                } else {
                    self.toast("No changes to save", Level::Info);
                }
            }
            KeyCode::Char('u') => {
                self.draft = self.cfg.clone();
                self.toast("Changes discarded", Level::Info);
            }
            KeyCode::Char('c') => {
                self.open_folder(crate::paths::home());
            }
            _ => {}
        }
    }

    fn on_modal_key(&mut self, key: KeyEvent) {
        let Some(modal) = self.modal.take() else { return };
        match modal {
            Modal::Help => {
                // any key closes help
            }
            Modal::Confirm { title, body, action, danger, mut choice_yes } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => self.confirm(action, false),
                KeyCode::Char('x') | KeyCode::Char('X') if matches!(action, ConfirmAction::DeleteAccount { .. }) => {
                    self.confirm(action, true)
                }
                KeyCode::Enter => {
                    if choice_yes {
                        self.confirm(action, false)
                    }
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                    choice_yes = !choice_yes;
                    self.modal = Some(Modal::Confirm { title, body, action, danger, choice_yes });
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {}
                _ => self.modal = Some(Modal::Confirm { title, body, action, danger, choice_yes }),
            },
            Modal::Form(mut form) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::Down => {
                    form.focus = (form.focus + 1) % form.fields.len();
                    self.modal = Some(Modal::Form(form));
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.focus = (form.focus + form.fields.len() - 1) % form.fields.len();
                    self.modal = Some(Modal::Form(form));
                }
                KeyCode::Enter => {
                    if form.focus + 1 < form.fields.len() {
                        form.focus += 1;
                        self.modal = Some(Modal::Form(form));
                    } else {
                        self.submit(form);
                    }
                }
                KeyCode::Backspace => {
                    form.fields[form.focus].value.pop();
                    form.error = None;
                    self.modal = Some(Modal::Form(form));
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    form.fields[form.focus].value.clear();
                    self.modal = Some(Modal::Form(form));
                }
                KeyCode::Char(c) => {
                    form.fields[form.focus].value.push(c);
                    form.error = None;
                    self.modal = Some(Modal::Form(form));
                }
                _ => self.modal = Some(Modal::Form(form)),
            },
        }
    }

    fn confirm(&mut self, action: ConfirmAction, alt: bool) {
        match action {
            ConfirmAction::DeleteAccount { username, .. } => {
                let Some(store) = self.store.clone() else { return };
                match store.delete_account(&username, alt) {
                    Ok(()) => self.toast(
                        format!(
                            "Account '{username}' deleted{}",
                            if alt { " with its mail files" } else { " (mail files kept on disk)" }
                        ),
                        Level::Success,
                    ),
                    Err(e) => self.toast(format!("{e}"), Level::Error),
                }
                self.refresh(true);
            }
            ConfirmAction::StopServer => self.do_stop(),
            ConfirmAction::DiscardSettings => self.quit = true,
            ConfirmAction::ToggleLaunchAtLogin(enable) => {
                self.spawn_job(
                    if enable { "Enabling start at login" } else { "Disabling start at login" },
                    true,
                    move |tx| {
                        let r = if enable { service::install() } else { service::uninstall() };
                        let _ = tx.send(JobMsg::Done(r.map_err(|e| format!("{e:#}"))));
                    },
                );
            }
        }
    }

    fn submit(&mut self, mut form: Form) {
        let v: Vec<String> = form.fields.iter().map(|f| f.value.clone()).collect();
        let result: Result<Option<String>, String> = match &form.purpose {
            FormPurpose::AddAccount => {
                let user = v[0].trim().to_string();
                if user.is_empty() {
                    Err("Please enter a username".into())
                } else if v[1].is_empty() {
                    Err("Please enter a password".into())
                } else if v[1] != v[2] {
                    Err("The passwords don't match".into())
                } else {
                    match self.store.clone() {
                        Some(store) => {
                            match store.create_account(&user, &v[1]) {
                                Ok(a) => {
                                    self.refresh(true);
                                    if let Some(i) = self.accounts.iter().position(|r| r.account.id == a.id) {
                                        self.acct_state.select(Some(i));
                                        self.refresh_data();
                                    }
                                    Ok(Some(format!("Account '{user}' created. See the Setup Guide tab to connect your mail client.")))
                                }
                                Err(e) => Err(e.to_string()),
                            }
                        }
                        None => Err("Storage is not available".into()),
                    }
                }
            }
            FormPurpose::ChangePassword(user) => {
                if v[0].is_empty() {
                    Err("Please enter a password".into())
                } else if v[0] != v[1] {
                    Err("The passwords don't match".into())
                } else {
                    match self.store.as_ref().map(|s| s.set_password(user, &v[0])) {
                        Some(Ok(())) => Ok(Some(format!("Password changed for '{user}'"))),
                        Some(Err(e)) => Err(e.to_string()),
                        None => Err("Storage is not available".into()),
                    }
                }
            }
            FormPurpose::EditSetting(key) => {
                let mut d = self.draft.clone();
                match d.set_key(key, v[0].trim()) {
                    Ok(()) => {
                        self.draft = d;
                        Ok(None)
                    }
                    Err(e) => Err(format!("{e:#}")),
                }
            }
            FormPurpose::BackupDir => {
                let p = crate::config::expand_tilde(v[0].trim());
                if v[0].trim().is_empty() {
                    Err("Please enter a folder".into())
                } else {
                    let mut c = self.cfg.clone();
                    c.backup_dir = v[0].trim().to_string();
                    if let Err(e) = c.save() {
                        return self.toast(format!("Could not save setting: {e:#}"), Level::Error);
                    }
                    self.cfg = c;
                    self.draft.backup_dir = self.cfg.backup_dir.clone();
                    self.backup_dir = p;
                    self.refresh(true);
                    Ok(Some(format!("Backups will be saved to {}", self.backup_dir.display())))
                }
            }
            FormPurpose::Restore => {
                let path = crate::config::expand_tilde(v[0].trim());
                if !path.exists() {
                    Err(format!("File not found: {}", path.display()))
                } else {
                    match backup::read_manifest(&path) {
                        Err(e) => Err(format!("{e:#}")),
                        Ok(m) => {
                            let as_user = Some(v[1].trim().to_string()).filter(|s| !s.is_empty());
                            let pw = Some(v[2].clone()).filter(|s| !s.is_empty());
                            let target = as_user.clone().unwrap_or(m.username.clone());
                            let exists = self.accounts.iter().any(|a| a.account.username.eq_ignore_ascii_case(&target));
                            if !exists && pw.is_none() && m.password_hash.is_none() {
                                Err("Enter a password for the new account".into())
                            } else {
                                self.restore(path, as_user, pw);
                                Ok(None)
                            }
                        }
                    }
                }
            }
        };
        match result {
            Ok(Some(msg)) => self.toast(msg, Level::Success),
            Ok(None) => {}
            Err(e) => {
                form.error = Some(e);
                self.modal = Some(Modal::Form(form));
            }
        }
    }
}

fn clamp(state: &mut TableState, len: usize) {
    match state.selected() {
        _ if len == 0 => state.select(Some(0)),
        Some(i) if i >= len => state.select(Some(len - 1)),
        None => state.select(Some(0)),
        _ => {}
    }
}

fn move_sel(state: &mut TableState, len: usize, delta: i32) {
    if len == 0 {
        return;
    }
    let cur = state.selected().unwrap_or(0) as i32;
    let next = (cur + delta).rem_euclid(len as i32);
    state.select(Some(next as usize));
}

pub fn run() -> Result<()> {
    let mut app = App::new();
    app.refresh(true);
    // First run: guide the user.
    if app.accounts.is_empty() && app.store.is_some() {
        app.toast("Welcome! Press 'a' to create your first account, 's' to start the server.", Level::Info);
    }
    let mut terminal = ratatui::init();
    let res = (|| -> Result<()> {
        while !app.quit {
            app.tick = app.tick.wrapping_add(1);
            app.poll_job();
            terminal.draw(|f| ui::draw(f, &mut app))?;
            if event::poll(Duration::from_millis(200))? {
                match event::read()? {
                    Event::Key(k) if k.kind == KeyEventKind::Press => app.on_key(k),
                    Event::Resize(_, _) => {}
                    _ => {}
                }
            }
            app.refresh(false);
        }
        Ok(())
    })();
    ratatui::restore();
    res
}
