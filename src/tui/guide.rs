//! Mail-client setup and migration instructions, generated from the live
//! configuration. Lines starting with `# ` are titles, `## ` section
//! headings, `> ` tips; everything else is body text.

use crate::config::Config;

pub fn setup_guide_lines(cfg: &Config, user: &str) -> Vec<String> {
    let host = cfg.client_host();
    let tls = cfg.tls.enabled;
    let imap_sec = if tls { "STARTTLS (or none)" } else { "None" };
    let mut v: Vec<String> = Vec::new();
    let mut p = |s: &str| v.push(s.to_string());

    p("# Connect your mail client");
    p("");
    p(&format!("Use these settings for account \"{user}\":"));
    p("");
    p("## Incoming mail (IMAP)");
    p(&format!("  Server ............ {host}"));
    p(&format!("  Port .............. {}", cfg.imap.port));
    p(&format!("  Security .......... {imap_sec}"));
    if tls {
        p(&format!("  or SSL/TLS port ... {} (self-signed certificate)", cfg.tls.imaps_port));
    }
    p(&format!("  Username .......... {user}"));
    p("  Password .......... the password you set for this account");
    p("  Authentication .... Normal password");
    p("");
    if cfg.smtp.enabled {
        p("## Outgoing mail (SMTP) - local sink");
        p(&format!("  Server ............ {host}"));
        p(&format!("  Port .............. {}", cfg.smtp.port));
        p(&format!("  Security .......... {}", if tls { "STARTTLS (or none)" } else { "None" }));
        p(&format!("  Username/Password . same as above ({user})"));
        p("> The SMTP server never sends anything to the internet. It only exists so that");
        p("> mail clients which insist on an outgoing server can finish setup.");
        p("");
    }
    p("  Email address: any address works, e.g. you@localhost (it is only a label).");
    p("");
    p("## Apple Mail (macOS)");
    p("  1. Mail > Settings > Accounts > \"+\" > Other Mail Account... > Continue.");
    p(&format!("  2. Name: anything. Email: {user}@localhost. Password: your LocalIMAP password."));
    p("  3. Mail can't verify automatically - fill in the extra fields:");
    p(&format!("     Account Type IMAP, Incoming and Outgoing Mail Server {host}, User Name {user}."));
    p("  4. Click Sign In, keep \"Mail\" checked, click Done.");
    p("  5. Mail > Settings > Accounts > (LocalIMAP account) > Server Settings:");
    p(&format!(
        "     untick \"Automatically manage connection settings\", set Port {}{}",
        cfg.imap.port,
        if tls { "" } else { ", untick \"Use TLS/SSL\"" }
    ));
    if cfg.smtp.enabled {
        p(&format!("     and do the same for the outgoing server (Port {}). Click Save.", cfg.smtp.port));
    }
    p("");
    p("## Thunderbird");
    p("  1. Menu > Account Settings > Account Actions > Add Mail Account.");
    p(&format!("  2. Your name, Email {user}@localhost, your LocalIMAP password > Configure manually."));
    p(&format!(
        "  3. Incoming: IMAP, {host}, port {}, Connection security {}, Normal password, Username {user}.",
        cfg.imap.port,
        if tls { "STARTTLS" } else { "None" }
    ));
    if cfg.smtp.enabled {
        p(&format!(
            "     Outgoing: SMTP, {host}, port {}, {}, Normal password, Username {user}.",
            cfg.smtp.port,
            if tls { "STARTTLS" } else { "None" }
        ));
    }
    p("  4. Re-test > Done. Confirm the \"no encryption\" warning: the traffic never leaves");
    p("     your computer (127.0.0.1).");
    p("");
    p("## Outlook for Mac");
    p("  1. Outlook > Settings > Accounts > \"+\" > New Account.");
    p(&format!("  2. Enter {user}@localhost, then choose \"IMAP/POP\" as provider (not Microsoft 365)."));
    p(&format!(
        "  3. Type IMAP, Username {user}, Incoming {host} port {}{}.",
        cfg.imap.port,
        if tls { "" } else { ", uncheck \"Use SSL\"" }
    ));
    if cfg.smtp.enabled {
        p(&format!("     Outgoing {host} port {}, same username/password.", cfg.smtp.port));
    }
    p("");
    p("# Back up or migrate mail");
    p("");
    p("  1. Add BOTH accounts to the same mail client: your old account (Gmail, iCloud,");
    p("     Exchange, ...) and LocalIMAP.");
    p("  2. Let the old account download everything first.");
    p("     Apple Mail: select the account > Mailbox > Synchronize.");
    p("     Thunderbird: Account Settings > Synchronization & Storage > keep messages");
    p("     for this account on this computer.");
    p("  3. Drag folders (or selected messages) from the old account onto the LocalIMAP");
    p("     account. Subfolders come along.");
    p("     Apple Mail: hold Option while dragging to COPY instead of move.");
    p("     Thunderbird: right-click a folder > Copy To > LocalIMAP.");
    p("  4. Check the message counts in the Accounts tab.");
    p("  5. To move to a NEW provider, add it to the mail client as well and drag the");
    p("     folders from LocalIMAP to the new account.");
    p("> Gmail: labels show up as folders. Copy \"[Gmail]/All Mail\" if you want every");
    p("> message exactly once, or copy individual labels to keep your structure.");
    p("");
    p("# Keep a backup");
    p("");
    p("  * Backup tab (or `localimap backup`) writes one archive per account:");
    p("    localimap-<account>-YYYYMMDDHHMMSS-back.zip in ~/LocalIMAP Backups");
    p("  * `localimap restore <archive>` brings it back (also onto another computer).");
    p(&format!("  * The mail itself is plain Maildir under {}", cfg.mail_dir().display()));
    p("    - Time Machine or any file backup tool can back it up as well.");
    v
}

/// Plain-text rendering for the CLI.
pub fn print_plain(lines: &[String]) -> String {
    let mut out = String::new();
    for l in lines {
        if let Some(t) = l.strip_prefix("# ") {
            out.push_str(&format!("\n{}\n{}\n", t.to_uppercase(), "=".repeat(t.chars().count())));
        } else if let Some(t) = l.strip_prefix("## ") {
            out.push_str(&format!("{t}\n"));
        } else if let Some(t) = l.strip_prefix("> ") {
            out.push_str(&format!("  Tip: {t}\n"));
        } else {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}
