//! Rendering for the dashboard.

use super::{setting_value, App, ConfirmAction, Level, Modal, SettingKind, Tab, SETTINGS};
use crate::human_bytes;
use crate::store::now;
use ratatui::prelude::*;
use ratatui::widgets::*;

const ACCENT: Color = Color::Cyan;
const OK: Color = Color::Green;
const WARN: Color = Color::Yellow;
const ERR: Color = Color::Red;
const DIM: Color = Color::DarkGray;
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn panel(title: &str) -> Block<'_> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(DIM))
        .title(Line::from(vec![Span::raw(" "), Span::styled(title, Style::new().fg(ACCENT).bold()), Span::raw(" ")]))
        .padding(Padding::horizontal(1))
}

fn key(k: &str) -> Span<'_> {
    Span::styled(format!(" {k} "), Style::new().fg(Color::Black).bg(ACCENT).bold())
}

fn hint<'a>(k: &'a str, label: &'a str) -> Vec<Span<'a>> {
    vec![key(k), Span::styled(format!(" {label}  "), Style::new().fg(Color::Gray))]
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

fn ago(ts: i64) -> String {
    super::fmt_duration(now() - ts)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    if area.width < 72 || area.height < 20 {
        let p = Paragraph::new(vec![
            Line::from("LocalIMAP".bold().fg(ACCENT)),
            Line::from(""),
            Line::from(format!("Please make the terminal at least 72×20 (now {}×{}).", area.width, area.height)),
            Line::from("Press q to quit."),
        ])
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
        f.render_widget(p, centered(area, area.width, 6));
        return;
    }
    let [header, tabs, body, toast, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(2),
        Constraint::Min(5),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(f, app, header);
    draw_tabs(f, app, tabs);
    match app.tab {
        Tab::Dashboard => draw_dashboard(f, app, body),
        Tab::Accounts => draw_accounts(f, app, body),
        Tab::Connections => draw_connections(f, app, body),
        Tab::Settings => draw_settings(f, app, body),
        Tab::Backup => draw_backup(f, app, body),
        Tab::Logs => draw_logs(f, app, body),
        Tab::Guide => draw_guide(f, app, body),
    }
    draw_toast(f, app, toast);
    draw_footer(f, app, footer);

    if app.job.is_some() {
        draw_job(f, app, area);
    }
    if let Some(m) = app.modal.clone() {
        draw_modal(f, app, &m, area);
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let (pill, color) = match (&app.status, &app.job) {
        (_, Some(j)) => (format!(" {} {} ", SPINNER[(app.tick as usize) % SPINNER.len()], j.title), WARN),
        (Some(_), _) => (" ● RUNNING ".to_string(), OK),
        (None, _) => (" ○ STOPPED ".to_string(), ERR),
    };
    let mut left = vec![
        Span::styled(" ✉ LocalIMAP ", Style::new().fg(Color::Black).bg(ACCENT).bold()),
        Span::raw(" "),
        Span::styled(pill, Style::new().fg(Color::Black).bg(color).bold()),
    ];
    if let Some(st) = &app.status {
        left.push(Span::styled(
            format!(
                "  up {}  ·  {} connection(s)  ·  pid {}",
                super::fmt_duration(now() - st.started_at),
                st.connections.len(),
                st.pid
            ),
            Style::new().fg(Color::Gray),
        ));
    } else if app.job.is_none() {
        left.push(Span::styled("  press ", Style::new().fg(Color::Gray)));
        left.push(key("s"));
        left.push(Span::styled(" to start the server", Style::new().fg(Color::Gray)));
    }
    let right = Span::styled(format!("v{} ", env!("CARGO_PKG_VERSION")), Style::new().fg(DIM));
    let [l, r] = Layout::horizontal([Constraint::Min(10), Constraint::Length(10)]).areas(area);
    f.render_widget(Paragraph::new(Line::from(left)), l);
    f.render_widget(Paragraph::new(Line::from(right)).alignment(Alignment::Right), r);
}

fn draw_tabs(f: &mut Frame, app: &App, area: Rect) {
    let titles: Vec<Line> = Tab::ALL
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let title = if area.width < 100 { t.short_title() } else { t.title() };
            let mut spans = vec![Span::styled(format!("{} ", i + 1), Style::new().fg(DIM)), Span::raw(title)];
            if *t == Tab::Settings && app.dirty() {
                spans.push(Span::styled(" •", Style::new().fg(WARN)));
            }
            Line::from(spans)
        })
        .collect();
    let tabs = Tabs::new(titles)
        .select(app.tab.index())
        .style(Style::new().fg(Color::Gray))
        .highlight_style(Style::new().fg(ACCENT).bold().underlined())
        .divider(Span::styled("│", Style::new().fg(DIM)))
        .padding(" ", " ")
        .block(Block::new().borders(Borders::BOTTOM).border_style(Style::new().fg(DIM)));
    f.render_widget(tabs, area);
}

fn draw_toast(f: &mut Frame, app: &App, area: Rect) {
    if let Some((msg, level, _)) = &app.toast {
        let (icon, color) = match level {
            Level::Info => ("ℹ", ACCENT),
            Level::Success => ("✓", OK),
            Level::Warn => ("!", WARN),
            Level::Error => ("✗", ERR),
        };
        let line = Line::from(vec![
            Span::styled(format!(" {icon} "), Style::new().fg(Color::Black).bg(color).bold()),
            Span::styled(format!(" {msg}"), Style::new().fg(color)),
        ]);
        f.render_widget(Paragraph::new(line), area);
    }
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let run = if app.running() { "stop" } else { "start" };
    let pairs: Vec<(&str, &str)> = match app.tab {
        Tab::Dashboard => {
            vec![("s", run), ("a", "add account"), ("b", "backup all"), ("g", "setup guide"), ("o", "mail folder")]
        }
        Tab::Accounts => vec![
            ("a", "add"),
            ("p", "password"),
            ("d", "delete"),
            ("b", "backup"),
            ("i", "rescan"),
            ("o", "open folder"),
        ],
        Tab::Connections => vec![("↑↓", "select"), ("s", run)],
        Tab::Settings => {
            vec![("↑↓", "select"), ("⏎", "change"), ("w", "save & apply"), ("u", "undo"), ("c", "data folder")]
        }
        Tab::Backup => vec![("⏎", "back up"), ("A", "all"), ("r", "restore"), ("f", "folder"), ("o", "open")],
        Tab::Logs => vec![("↑↓ PgUp PgDn", "scroll"), ("f", "follow"), ("o", "log folder")],
        Tab::Guide => vec![("↑↓ PgUp PgDn", "scroll")],
    };
    let cost = |k: &str, l: &str| k.chars().count() + l.chars().count() + 5;
    let max = area.width as usize;
    // Always keep help + quit; add tab hints while they fit, then tab switching.
    let mut used = cost("?", "help") + cost("q", "quit");
    let mut spans: Vec<Span> = Vec::new();
    for (k, l) in pairs {
        if used + cost(k, l) > max {
            break;
        }
        used += cost(k, l);
        spans.extend(hint(k, l));
    }
    if used + cost("←→", "tabs") <= max {
        spans.extend(hint("←→", "tabs"));
    }
    spans.extend(hint("?", "help"));
    spans.extend(hint("q", "quit"));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

// ------------------------------------------------------------------- tabs

fn draw_dashboard(f: &mut Frame, app: &App, area: Rect) {
    let [top, mid, bottom] =
        Layout::vertical([Constraint::Length(7), Constraint::Length(5), Constraint::Min(7)]).areas(area);
    let [server, endpoints] = Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)]).areas(top);
    let narrow = area.width < 100;

    // Server panel
    let mut lines = Vec::new();
    match &app.status {
        Some(st) => {
            lines.push(Line::from(vec![Span::styled("● Running", Style::new().fg(OK).bold())]));
            lines.push(kv("Uptime", super::fmt_duration(now() - st.started_at)));
            lines.push(kv("Process", format!("pid {}", st.pid)));
            lines.push(kv("Served", format!("{} connections", st.total_connections)));
        }
        None => {
            lines.push(Line::from(vec![Span::styled("○ Stopped", Style::new().fg(ERR).bold())]));
            lines.push(Line::from(vec![Span::raw("Press "), key("s"), Span::raw(" to start it.")]));
            lines.push(Line::from(""));
            lines.push(Line::from(""));
        }
    }
    lines.push(kv("At login", if app.launch_at_login { "auto-start".into() } else { "manual".into() }));
    f.render_widget(Paragraph::new(lines).block(panel("Server")), server);

    // Endpoints panel
    let host = app.cfg.bind_address.clone();
    let mut rows: Vec<Row> = Vec::new();
    let listeners = app.status.as_ref().map(|s| s.listeners.clone()).unwrap_or_default();
    let tls = app.cfg.tls.enabled;
    let specs = [
        ("IMAP", app.cfg.imap.enabled, app.cfg.imap.port, if tls { "STARTTLS" } else { "local" }),
        ("IMAPS", tls, app.cfg.tls.imaps_port, "SSL/TLS"),
        ("SMTP", app.cfg.smtp.enabled, app.cfg.smtp.port, if tls { "STARTTLS" } else { "sink" }),
    ];
    let addr_w = specs.iter().map(|s| format!("{host}:{}", s.2).len()).max().unwrap_or(15) as u16 + 1;
    for (name, enabled, port, sec) in specs {
        let live = listeners.iter().find(|l| l.name == name);
        let state = if !enabled {
            Span::styled("disabled", Style::new().fg(DIM))
        } else if let Some(l) = live {
            if l.ok {
                Span::styled("✓ listening", Style::new().fg(OK))
            } else {
                Span::styled(format!("✗ {}", l.error.clone().unwrap_or_default()), Style::new().fg(ERR))
            }
        } else if app.status.is_some() {
            Span::styled("reload to apply", Style::new().fg(WARN))
        } else {
            Span::styled("stopped", Style::new().fg(DIM))
        };
        rows.push(Row::new(vec![
            Cell::from(Span::styled(name.to_string(), Style::new().bold())),
            Cell::from(format!("{host}:{port}")),
            Cell::from(sec.to_string()),
            Cell::from(state),
        ]));
    }
    let t = Table::new(
        rows,
        [Constraint::Length(6), Constraint::Length(addr_w), Constraint::Length(9), Constraint::Min(8)],
    )
    .header(Row::new(vec!["", "Address", "Security", "State"]).style(Style::new().fg(DIM)))
    .block(panel("Endpoints"));
    f.render_widget(t, endpoints);

    // Storage + activity
    let [storage, activity] = Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)]).areas(mid);
    let msgs: u64 = app.accounts.iter().map(|a| a.stats.messages).sum();
    let bytes: u64 = app.accounts.iter().map(|a| a.stats.bytes).sum();
    let folders: u64 = app.accounts.iter().map(|a| a.stats.mailboxes).sum();
    let sl = if let Some(e) = &app.store_error {
        vec![Line::from(Span::styled(format!("Storage error: {e}"), Style::new().fg(ERR)))]
    } else {
        vec![
            kv("Accounts", format!("{}  ·  {} folders", app.accounts.len(), folders)),
            kv("Messages", fmt_num(msgs)),
            kv("Size", human_bytes(bytes)),
        ]
    };
    f.render_widget(Paragraph::new(sl).block(panel("Storage")), storage);

    let conns = app.status.as_ref().map(|s| s.connections.clone()).unwrap_or_default();
    let mut al: Vec<Line> = Vec::new();
    if conns.is_empty() {
        al.push(Line::from(Span::styled("No mail clients connected right now.", Style::new().fg(DIM))));
    } else {
        let mut clients: Vec<(String, usize)> = Vec::new();
        for c in &conns {
            let name = format!(
                "{} · {}",
                c.client.clone().unwrap_or_else(|| c.protocol.clone()),
                c.account.clone().unwrap_or_else(|| "(not logged in)".into())
            );
            match clients.iter_mut().find(|(n, _)| *n == name) {
                Some(x) => x.1 += 1,
                None => clients.push((name, 1)),
            }
        }
        for (n, k) in clients.iter().take(3) {
            al.push(Line::from(vec![
                Span::styled("● ", Style::new().fg(OK)),
                Span::raw(n.clone()),
                Span::styled(format!("  ×{k}"), Style::new().fg(DIM)),
            ]));
        }
    }
    f.render_widget(Paragraph::new(al).block(panel("Activity")), activity);

    // Checklist
    let has_acct = !app.accounts.is_empty();
    let has_client = conns.iter().any(|c| c.account.is_some()) || msgs > 0;
    let last_backup = app.backups.first().map(|b| b.2);
    let step = |done: bool, text: String, action: Vec<Span<'static>>| -> Line<'static> {
        let mut s = vec![
            if done {
                Span::styled("✓ ", Style::new().fg(OK).bold())
            } else {
                Span::styled("○ ", Style::new().fg(WARN).bold())
            },
            Span::styled(text, if done { Style::new().fg(Color::Gray) } else { Style::new().bold() }),
        ];
        if !done {
            s.push(Span::raw("  "));
            s.extend(action);
        }
        Line::from(s)
    };
    let backup_text = match last_backup {
        Some(t) => {
            let secs = t.elapsed().map(|d| d.as_secs() as i64).unwrap_or(0);
            format!("Backed up {} ago", super::fmt_duration(secs))
        }
        None => "Make a backup".into(),
    };
    let lines = vec![
        step(app.running(), "Start the server".into(), vec![key("s")]),
        step(has_acct, "Create an account".into(), vec![key("a")]),
        step(has_client, "Add it to your mail client".into(), vec![key("g")]),
        step(
            msgs > 0,
            if narrow { "Copy mail into it" } else { "Drag folders from other accounts into it" }.into(),
            vec![key("7")],
        ),
        step(last_backup.is_some(), backup_text, vec![key("b")]),
    ];
    let [checklist, connect] =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(bottom);
    f.render_widget(Paragraph::new(lines).block(panel("Getting started")), checklist);

    // Quick connection card.
    let user =
        app.selected_account().map(|a| a.account.username.clone()).unwrap_or_else(|| "(create an account)".into());
    let mut cl = vec![
        kv("Server", app.cfg.client_host()),
        kv("IMAP", format!("port {}{}", app.cfg.imap.port, if tls { " · STARTTLS" } else { "" })),
    ];
    if tls {
        cl.push(kv("IMAP SSL", format!("port {}", app.cfg.tls.imaps_port)));
    }
    if app.cfg.smtp.enabled {
        cl.push(kv("SMTP", format!("port {}{}", app.cfg.smtp.port, if narrow { "" } else { " · never relays" })));
    }
    cl.push(kv("Username", user));
    f.render_widget(Paragraph::new(cl).block(panel("Connect a mail client (g)")), connect);
}

fn kv(k: &str, v: String) -> Line<'static> {
    Line::from(vec![Span::styled(format!("{k:<10}"), Style::new().fg(DIM)), Span::raw(v)])
}

fn fmt_num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn shorten(s: &str, max: usize) -> String {
    let home = directories::BaseDirs::new().map(|b| b.home_dir().display().to_string()).unwrap_or_default();
    let s = if !home.is_empty() && s.starts_with(&home) { format!("~{}", &s[home.len()..]) } else { s.to_string() };
    if s.chars().count() <= max {
        s
    } else {
        let tail: String = s.chars().rev().take(max - 1).collect::<Vec<_>>().into_iter().rev().collect();
        format!("…{tail}")
    }
}

fn draw_accounts(f: &mut Frame, app: &mut App, area: Rect) {
    let [left, right] = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(area);
    if app.accounts.is_empty() {
        let p = Paragraph::new(vec![
            Line::from(""),
            Line::from("No accounts yet.".bold()),
            Line::from(""),
            Line::from(vec![
                Span::raw("Press "),
                key("a"),
                Span::raw(" to create one. Each account is a separate mailbox"),
            ]),
            Line::from("tree with its own username and password - e.g. one per mail"),
            Line::from("account you want to back up."),
        ])
        .block(panel("Accounts"));
        f.render_widget(p, area);
        return;
    }
    let rows: Vec<Row> = app
        .accounts
        .iter()
        .map(|a| {
            Row::new(vec![
                Cell::from(Span::styled(a.account.username.clone(), Style::new().bold())),
                Cell::from(Text::from(a.stats.mailboxes.to_string()).alignment(Alignment::Right)),
                Cell::from(Text::from(fmt_num(a.stats.messages)).alignment(Alignment::Right)),
                Cell::from(Text::from(fmt_num(a.stats.unseen)).alignment(Alignment::Right)),
                Cell::from(Text::from(human_bytes(a.stats.bytes)).alignment(Alignment::Right)),
            ])
        })
        .collect();
    #[allow(deprecated)]
    let t = Table::new(
        rows,
        [
            Constraint::Min(14),
            Constraint::Length(7),
            Constraint::Length(10),
            Constraint::Length(8),
            Constraint::Length(10),
        ],
    )
    .header(Row::new(vec!["Account", "Folders", "Messages", "Unread", "Size"]).style(Style::new().fg(DIM)))
    .highlight_style(Style::new().bg(Color::DarkGray).fg(Color::White).bold())
    .highlight_symbol("▸ ")
    .block(panel("Accounts"));
    f.render_stateful_widget(t, left, &mut app.acct_state);

    let title = app.selected_account().map(|a| format!("Folders of {}", a.account.username)).unwrap_or_default();
    let rows: Vec<Row> = app
        .mailboxes
        .iter()
        .map(|(m, st)| {
            let depth = m.name.matches('/').count();
            let leaf = m.name.rsplit('/').next().unwrap_or(&m.name);
            let icon = match m.special_use.as_deref() {
                Some("\\Sent") => "➤",
                Some("\\Drafts") => "✎",
                Some("\\Trash") => "♻",
                Some("\\Junk") => "⚠",
                Some("\\Archive") => "▣",
                _ if m.name == "INBOX" => "✉",
                _ => "▸",
            };
            Row::new(vec![
                Cell::from(format!("{}{} {}", "  ".repeat(depth), icon, leaf)),
                Cell::from(Text::from(fmt_num(st.messages as u64)).alignment(Alignment::Right)),
                Cell::from(Text::from(human_bytes(st.size)).alignment(Alignment::Right)),
            ])
        })
        .collect();
    let t = Table::new(rows, [Constraint::Min(12), Constraint::Length(9), Constraint::Length(10)])
        .header(Row::new(vec!["Folder", "Messages", "Size"]).style(Style::new().fg(DIM)))
        .block(panel(&title));
    f.render_widget(t, right);
}

fn draw_connections(f: &mut Frame, app: &mut App, area: Rect) {
    let conns = app.status.as_ref().map(|s| s.connections.clone()).unwrap_or_default();
    if app.status.is_none() {
        let p = Paragraph::new(vec![
            Line::from(""),
            Line::from("The server is stopped.".bold()),
            Line::from(vec![Span::raw("Press "), key("s"), Span::raw(" to start it.")]),
        ])
        .block(panel("Connections"));
        f.render_widget(p, area);
        return;
    }
    let rows: Vec<Row> = conns
        .iter()
        .map(|c| {
            let state = if c.idle {
                Span::styled("idle (push)", Style::new().fg(OK))
            } else {
                Span::styled(format!("active {} ago", ago(c.last_active)), Style::new().fg(Color::Gray))
            };
            Row::new(vec![
                Cell::from(format!("#{}", c.id)),
                Cell::from(Span::styled(c.protocol.clone(), Style::new().bold())),
                Cell::from(c.account.clone().unwrap_or_else(|| "-".into())),
                Cell::from(c.client.clone().unwrap_or_else(|| "-".into())),
                Cell::from(c.mailbox.clone().unwrap_or_else(|| "-".into())),
                Cell::from(if c.tls { "🔒" } else { "" }),
                Cell::from(super::fmt_duration(now() - c.since)),
                Cell::from(Text::from(c.commands.to_string()).alignment(Alignment::Right)),
                Cell::from(state),
            ])
        })
        .collect();
    let title = format!("Connections ({})", conns.len());
    #[allow(deprecated)]
    let t = Table::new(
        rows,
        [
            Constraint::Length(5),
            Constraint::Length(5),
            Constraint::Length(16),
            Constraint::Min(14),
            Constraint::Length(16),
            Constraint::Length(2),
            Constraint::Length(8),
            Constraint::Length(6),
            Constraint::Length(16),
        ],
    )
    .header(
        Row::new(vec!["ID", "Proto", "Account", "Client", "Folder", "", "Since", "Cmds", "State"])
            .style(Style::new().fg(DIM)),
    )
    .highlight_style(Style::new().bg(Color::DarkGray).fg(Color::White))
    .block(panel(&title));
    if conns.is_empty() {
        let [a, b] = Layout::vertical([Constraint::Length(3), Constraint::Min(1)]).areas(area);
        f.render_widget(t, a);
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(
                    "No mail clients are connected. Add LocalIMAP to your mail client - see the Setup Guide tab.",
                ),
            ])
            .style(Style::new().fg(DIM)),
            b,
        );
    } else {
        f.render_stateful_widget(t, area, &mut app.conn_state);
    }
}

fn draw_settings(f: &mut Frame, app: &App, area: Rect) {
    let [list, help] = Layout::vertical([Constraint::Min(8), Constraint::Length(5)]).areas(area);
    let rows: Vec<Row> = SETTINGS
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let (val, changed) = match d.kind {
                SettingKind::LaunchAtLogin => {
                    (if app.launch_at_login { "on".to_string() } else { "off".to_string() }, false)
                }
                _ => {
                    let v = setting_value(&app.draft, d.key);
                    let old = setting_value(&app.cfg, d.key);
                    (v.clone(), v != old)
                }
            };
            let shown: Span = match d.kind {
                SettingKind::Bool | SettingKind::LaunchAtLogin => {
                    if val == "true" || val == "on" {
                        Span::styled("● on ", Style::new().fg(OK).bold())
                    } else {
                        Span::styled("○ off", Style::new().fg(DIM))
                    }
                }
                SettingKind::Text if val.is_empty() => Span::styled("(default)", Style::new().fg(DIM)),
                SettingKind::Choice(_) => Span::styled(format!("‹ {val} ›"), Style::new().bold()),
                _ => Span::styled(val.clone(), Style::new().bold()),
            };
            let _ = i;
            Row::new(vec![
                Cell::from(d.label),
                Cell::from(shown),
                Cell::from(if changed { Span::styled("● unsaved", Style::new().fg(WARN)) } else { Span::raw("") }),
            ])
        })
        .collect();
    let title = if app.dirty() { "Settings (unsaved - press w to save & apply)" } else { "Settings" };
    #[allow(deprecated)]
    let t = Table::new(rows, [Constraint::Length(24), Constraint::Min(16), Constraint::Length(10)])
        .highlight_style(Style::new().bg(Color::DarkGray).fg(Color::White))
        .highlight_symbol("▸ ")
        .block(panel(title));
    let mut state = TableState::default().with_selected(Some(app.settings_sel));
    f.render_stateful_widget(t, list, &mut state);

    let d = &SETTINGS[app.settings_sel];
    let mut lines = vec![Line::from(d.help)];
    if d.key == "bind_address" && setting_value(&app.draft, "bind_address") != "127.0.0.1" && !app.draft.tls.enabled {
        lines.push(Line::from(Span::styled(
            "⚠ Other devices could connect without encryption. Consider enabling TLS.",
            Style::new().fg(WARN),
        )));
    }
    lines.push(Line::from(Span::styled(
        format!(
            "Config file: {}",
            shorten(&crate::paths::config_file().display().to_string(), (help.width as usize).saturating_sub(18))
        ),
        Style::new().fg(DIM),
    )));
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(panel(d.label)), help);
}

fn draw_backup(f: &mut Frame, app: &mut App, area: Rect) {
    let [top, rest] = Layout::vertical([Constraint::Length(4), Constraint::Min(6)]).areas(area);
    let intro = vec![
        Line::from(vec![
            Span::styled("Folder  ", Style::new().fg(DIM)),
            Span::styled(shorten(&app.backup_dir.display().to_string(), 70), Style::new().bold()),
        ]),
        Line::from(vec![
            Span::styled("Format  ", Style::new().fg(DIM)),
            Span::raw("localimap-<account>-YYYYMMDDHHMMSS-back.zip  (Maildir + manifest, restorable anywhere)"),
        ]),
    ];
    f.render_widget(Paragraph::new(intro).block(panel("Backups")), top);

    let [left, right] = Layout::horizontal([Constraint::Percentage(36), Constraint::Percentage(64)]).areas(rest);
    let rows: Vec<Row> = app
        .accounts
        .iter()
        .map(|a| {
            Row::new(vec![
                Cell::from(Span::styled(a.account.username.clone(), Style::new().bold())),
                Cell::from(Text::from(fmt_num(a.stats.messages)).alignment(Alignment::Right)),
                Cell::from(Text::from(human_bytes(a.stats.bytes)).alignment(Alignment::Right)),
            ])
        })
        .collect();
    #[allow(deprecated)]
    let t = Table::new(rows, [Constraint::Min(12), Constraint::Length(9), Constraint::Length(10)])
        .header(Row::new(vec!["Account", "Messages", "Size"]).style(Style::new().fg(DIM)))
        .highlight_style(Style::new().bg(Color::DarkGray).fg(Color::White).bold())
        .highlight_symbol("▸ ")
        .block(panel("Back up an account (⏎)"));
    f.render_stateful_widget(t, left, &mut app.backup_state);

    let rows: Vec<Row> = app
        .backups
        .iter()
        .take(50)
        .map(|(p, size, t)| {
            let when = chrono::DateTime::<chrono::Local>::from(*t).format("%Y-%m-%d %H:%M").to_string();
            Row::new(vec![
                Cell::from(p.file_name().unwrap_or_default().to_string_lossy().to_string()),
                Cell::from(Text::from(human_bytes(*size)).alignment(Alignment::Right)),
                Cell::from(Span::styled(when, Style::new().fg(Color::Gray))),
            ])
        })
        .collect();
    let empty = rows.is_empty();
    let t = Table::new(rows, [Constraint::Min(42), Constraint::Length(9), Constraint::Length(16)])
        .header(Row::new(vec!["Archive", "Size", "Created"]).style(Style::new().fg(DIM)))
        .block(panel("Existing backups (r to restore)"));
    f.render_widget(t, right);
    if empty {
        let inner = Rect { x: right.x + 2, y: right.y + 3, width: right.width.saturating_sub(4), height: 2 };
        f.render_widget(Paragraph::new("No backups in this folder yet.").style(Style::new().fg(DIM)), inner);
    }
}

fn draw_logs(f: &mut Frame, app: &App, area: Rect) {
    let height = area.height.saturating_sub(2) as usize;
    let n = app.logs.len();
    let end = n.saturating_sub(if app.logs_follow { 0 } else { app.logs_scroll });
    let start = end.saturating_sub(height);
    let lines: Vec<Line> = app.logs[start..end]
        .iter()
        .map(|l| {
            let color = if l.contains(" ERROR ") {
                ERR
            } else if l.contains(" WARN ") {
                WARN
            } else if l.contains(" DEBUG ") || l.contains(" TRACE ") {
                DIM
            } else {
                Color::Reset
            };
            // Trim the long timestamp to HH:MM:SS.
            let shown = if l.len() > 27 && l.as_bytes().get(10) == Some(&b'T') {
                format!("{} {}", &l[11..19], l[27..].trim_start())
            } else {
                l.clone()
            };
            Line::from(Span::styled(shown, Style::new().fg(color)))
        })
        .collect();
    let title = if app.logs_follow {
        "Server log (following)".to_string()
    } else {
        format!("Server log (scrolled, {} lines up - press f to follow)", app.logs_scroll)
    };
    f.render_widget(Paragraph::new(lines).block(panel(&title)), area);
}

fn draw_guide(f: &mut Frame, app: &mut App, area: Rect) {
    let user = app.selected_account().map(|a| a.account.username.clone()).unwrap_or_else(|| "<your account>".into());
    let raw = super::setup_guide_lines(&app.cfg, &user);
    let lines: Vec<Line> = raw
        .iter()
        .map(|l| {
            if let Some(t) = l.strip_prefix("# ") {
                Line::from(Span::styled(t.to_string(), Style::new().fg(ACCENT).bold().underlined()))
            } else if let Some(t) = l.strip_prefix("## ") {
                Line::from(Span::styled(format!("▸ {t}"), Style::new().fg(Color::White).bold()))
            } else if let Some(t) = l.strip_prefix("> ") {
                Line::from(Span::styled(format!("  💡 {t}"), Style::new().fg(WARN)))
            } else if let Some((k, v)) = l.split_once(" .") {
                let v = v.trim_start_matches('.').trim_start();
                Line::from(vec![
                    Span::styled(format!("{k:<22}"), Style::new().fg(DIM)),
                    Span::styled(v.to_string(), Style::new().fg(OK).bold()),
                ])
            } else {
                Line::from(l.clone())
            }
        })
        .collect();
    let max = (lines.len() as u16).saturating_sub(area.height.saturating_sub(2));
    if app.guide_scroll > max {
        app.guide_scroll = max;
    }
    f.render_widget(
        Paragraph::new(lines)
            .scroll((app.guide_scroll, 0))
            .block(panel(&format!("Setup guide - account {user} (select another in the Accounts tab)"))),
        area,
    );
}

// ----------------------------------------------------------------- overlays

fn draw_job(f: &mut Frame, app: &App, area: Rect) {
    let Some(job) = &app.job else { return };
    let spinner = SPINNER[(app.tick as usize) % SPINNER.len()];
    let r = centered(area, 70, if job.progress.is_some() { 9 } else { 5 });
    f.render_widget(Clear, r);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(format!(" {spinner} {} ", job.title)).bold());
    let inner = block.inner(r);
    f.render_widget(block, r);
    match &job.progress {
        None => {
            f.render_widget(
                Paragraph::new(format!("Working… {}s", job.started.elapsed().as_secs())).alignment(Alignment::Center),
                Rect { y: inner.y + 1, height: 1, ..inner },
            );
        }
        Some(p) => {
            let [a, _, b, c, d] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Length(1),
            ])
            .areas(Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner });
            f.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled("Folder: ", Style::new().fg(DIM)),
                    Span::raw(shorten(&p.current, 55)),
                ])),
                a,
            );
            let pct = (p.ratio() * 100.0).round() as u16;
            f.render_widget(
                Gauge::default()
                    .gauge_style(Style::new().fg(ACCENT).bg(Color::Black))
                    .ratio(p.ratio())
                    .label(Span::styled(format!("{pct}%"), Style::new().bold())),
                b,
            );
            let elapsed = job.started.elapsed().as_secs_f64();
            let eta = if p.ratio() > 0.02 && p.ratio() < 1.0 {
                let total = elapsed / p.ratio();
                format!("  ·  ~{} left", super::fmt_duration((total - elapsed) as i64))
            } else {
                String::new()
            };
            f.render_widget(
                Paragraph::new(format!(
                    "{} / {} messages  ·  {} / {}{}",
                    fmt_num(p.done_msgs),
                    fmt_num(p.total_msgs),
                    human_bytes(p.done_bytes),
                    human_bytes(p.total_bytes),
                    eta
                ))
                .alignment(Alignment::Center),
                c,
            );
            f.render_widget(
                Paragraph::new(format!("elapsed {}", super::fmt_duration(elapsed as i64)))
                    .style(Style::new().fg(DIM))
                    .alignment(Alignment::Center),
                d,
            );
        }
    }
}

fn draw_modal(f: &mut Frame, _app: &App, m: &Modal, area: Rect) {
    match m {
        Modal::Help => {
            let r = centered(area, 84, 26);
            f.render_widget(Clear, r);
            let h = |k: &str, d: &str| -> Line<'static> {
                Line::from(vec![
                    Span::styled(format!("{k:>14}  "), Style::new().fg(ACCENT).bold()),
                    Span::raw(d.to_string()),
                ])
            };
            let lines = vec![
                Line::from("Global".bold()),
                h("1-7 / ←→ / Tab", "switch tabs"),
                h("s", "start / stop the server"),
                h("R", "restart the server"),
                h("?", "this help"),
                h("q / Esc", "quit (the server keeps running in the background)"),
                Line::from(""),
                Line::from("Accounts".bold()),
                h("a / p / d", "add account / change password / delete"),
                h("b", "back up the selected account"),
                h("i", "rescan the mail folder (imports Maildir files you copied in)"),
                Line::from(""),
                Line::from("Settings".bold()),
                h("⏎ / Space", "toggle or edit the selected setting"),
                h("w", "save to config.toml and apply to the running server"),
                h("u", "undo unsaved changes"),
                Line::from(""),
                Line::from("Backup".bold()),
                h("⏎ / A", "back up selected / all accounts"),
                h("r", "restore an archive"),
                Line::from(""),
                Line::from(Span::styled(
                    "Quitting the dashboard leaves the server running. CLI: `localimap --help`",
                    Style::new().fg(DIM),
                )),
            ];
            f.render_widget(
                Paragraph::new(lines).block(
                    Block::bordered()
                        .border_type(BorderType::Rounded)
                        .border_style(Style::new().fg(ACCENT))
                        .title(" Keyboard shortcuts ".bold())
                        .title_bottom(Line::from(" press any key to close ").right_aligned())
                        .padding(Padding::horizontal(1)),
                ),
                r,
            );
        }
        Modal::Confirm { title, body, action, danger, choice_yes } => {
            let r = centered(area, 72, body.len() as u16 + 6);
            f.render_widget(Clear, r);
            let color = if *danger { ERR } else { ACCENT };
            let mut lines: Vec<Line> = body.iter().map(|l| Line::from(l.clone())).collect();
            lines.push(Line::from(""));
            let btn = |label: &str, active: bool, c: Color| -> Span<'static> {
                if active {
                    Span::styled(format!("  {label}  "), Style::new().fg(Color::Black).bg(c).bold())
                } else {
                    Span::styled(format!("  {label}  "), Style::new().fg(Color::Gray))
                }
            };
            let mut buttons =
                vec![btn("Yes (y)", *choice_yes, color), Span::raw("   "), btn("No (n)", !choice_yes, ACCENT)];
            if matches!(action, ConfirmAction::DeleteAccount { .. }) {
                buttons.push(Span::raw("   "));
                buttons.push(Span::styled("x = delete incl. mail files", Style::new().fg(ERR)));
            }
            lines.push(Line::from(buttons).alignment(Alignment::Center));
            f.render_widget(
                Paragraph::new(lines).wrap(Wrap { trim: false }).block(
                    Block::bordered()
                        .border_type(BorderType::Rounded)
                        .border_style(Style::new().fg(color))
                        .title(Line::from(format!(" {title} ")).bold())
                        .padding(Padding::uniform(1)),
                ),
                r,
            );
        }
        Modal::Form(form) => {
            let h = 6 + form.fields.len() as u16 * 3 + if form.error.is_some() { 1 } else { 0 };
            let r = centered(area, 74, h);
            f.render_widget(Clear, r);
            let block = Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(Style::new().fg(ACCENT))
                .title(Line::from(format!(" {} ", form.title)).bold())
                .title_bottom(Line::from(" ⏎ next/confirm · Tab switch field · Esc cancel ").right_aligned())
                .padding(Padding::new(2, 2, 1, 0));
            let inner = block.inner(r);
            f.render_widget(block, r);
            let mut cons = vec![Constraint::Length(2)];
            for _ in &form.fields {
                cons.push(Constraint::Length(3));
            }
            cons.push(Constraint::Min(1));
            let rows = Layout::vertical(cons).split(inner);
            f.render_widget(
                Paragraph::new(form.intro.clone()).style(Style::new().fg(Color::Gray)).wrap(Wrap { trim: true }),
                rows[0],
            );
            for (i, fld) in form.fields.iter().enumerate() {
                let focused = i == form.focus;
                let shown = if fld.masked { "•".repeat(fld.value.chars().count()) } else { fld.value.clone() };
                let mut b = Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(Style::new().fg(if focused { ACCENT } else { DIM }))
                    .title(Line::from(format!(" {} ", fld.label)));
                if !fld.hint.is_empty() {
                    b = b.title_bottom(
                        Line::from(Span::styled(format!(" {} ", fld.hint), Style::new().fg(DIM))).right_aligned(),
                    );
                }
                let area = rows[i + 1];
                let inner_w = area.width.saturating_sub(4) as usize;
                let len = shown.chars().count();
                let visible: String =
                    if len > inner_w { shown.chars().skip(len - inner_w).collect() } else { shown.clone() };
                f.render_widget(Paragraph::new(visible.clone()).block(b.padding(Padding::horizontal(1))), area);
                if focused {
                    let x = area.x + 2 + visible.chars().count() as u16;
                    f.set_cursor_position((x.min(area.x + area.width - 2), area.y + 1));
                }
            }
            if let Some(e) = &form.error {
                let last = rows[rows.len() - 1];
                f.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(" ✗ ", Style::new().fg(Color::Black).bg(ERR).bold()),
                        Span::styled(format!(" {e}"), Style::new().fg(ERR)),
                    ]))
                    .wrap(Wrap { trim: true }),
                    last,
                );
            }
        }
    }
}
