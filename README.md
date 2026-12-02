<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/png/logo-wordmark-dark.png">
    <img alt="LocalIMAP" src="assets/png/logo-wordmark-light.png" height="80">
  </picture>
</p>

<p align="center">
  <b>Your own IMAP server, right on your computer.</b><br>
  Back up and migrate mail with the mail client you already use.
</p>

<p align="center">
  <a href="https://localimap.com"><b>localimap.com</b></a> ·
  <a href="#install">Install</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#connect-your-mail-client">Connect a mail client</a> ·
  <a href="#back-up-or-migrate-mail">Migrate mail</a> ·
  <a href="#backups">Backups</a> ·
  <a href="#faq">FAQ</a>
</p>

---

LocalIMAP is a small, fast IMAP server written in Rust that runs **only on your
computer**. Add it to Apple Mail, Thunderbird, Outlook or any other mail client
as a regular account, then simply **drag folders** from Gmail, iCloud, Exchange
or any other provider into it:

- 🗄️ **Backup** – keep a complete, offline copy of your mail that no provider can
  delete, lock or lose.
- 🚚 **Migration** – use LocalIMAP as a staging area when moving from one
  provider to another.
- 📂 **Open storage** – every message is a plain file in standard
  [Maildir](https://en.wikipedia.org/wiki/Maildir) format. No lock-in.
- 🖥️ **Comfortable TUI** – start/stop the server, manage accounts, watch
  connections, change ports, make backups – all from one keyboard-driven screen.

```
 ✉ LocalIMAP   ● RUNNING   up 2h 14m  ·  6 connection(s)  ·  pid 4211                           v0.1.0
 1 Dashboard │ 2 Accounts │ 3 Connections │ 4 Settings │ 5 Backup │ 6 Logs │ 7 Setup Guide
──────────────────────────────────────────────────────────────────────────────────────────────────────
╭ Server ─────────────────────────────╮╭ Endpoints ─────────────────────────────────────────────────╮
│ ● Running                           ││        Address              Security         State         │
│ Uptime    2h 14m                    ││ IMAP   127.0.0.1:1143       none (local)     ✓ listening   │
│ Process   pid 4211                  ││ IMAPS  127.0.0.1:1993       SSL/TLS          disabled      │
│ Served    38 connection(s)          ││ SMTP   127.0.0.1:1025       sink (no relay)  ✓ listening   │
│ At login  starts automatically      ││                                                            │
╰─────────────────────────────────────╯╰────────────────────────────────────────────────────────────╯
╭ Storage ────────────────────────────╮╭ Activity ──────────────────────────────────────────────────╮
│ Accounts  2                         ││ ● Apple Mail · personal  ×5                                │
│ Folders   41                        ││ ● Thunderbird 128.0 · work  ×1                             │
│ Messages  48,213                    ││                                                            │
│ Size      6.2 GB                    ││                                                            │
╰─────────────────────────────────────╯╰────────────────────────────────────────────────────────────╯
 s  stop   a  add account   b  backup all   g  setup guide   o  open mail folder   ?  help   q  quit
```

## Features

| | |
|---|---|
| **IMAP4rev1 server** | IDLE (instant push), UIDPLUS, MOVE, SPECIAL-USE, LITERAL+, NAMESPACE, ID, UNSELECT, CHILDREN, AUTH=PLAIN/LOGIN |
| **Multiple accounts** | One login and folder tree per account, e.g. `personal` and `work` |
| **Maildir + SQLite** | Messages are plain files (`<account>/<Folder>/cur/…`); SQLite keeps UIDs, flags and cached message structure for speed |
| **Local only by default** | Listens on `127.0.0.1`; optionally your LAN with TLS |
| **Optional TLS** | IMAPS port + STARTTLS with an auto-generated certificate (or your own) |
| **Sink SMTP** | For clients that insist on an outgoing server; never relays anything to the internet |
| **Backups** | One-key ZIP backups per account with progress bar; restore anywhere |
| **Background service** | Runs via launchd / `brew services` / systemd; starts at login if you want |
| **TUI + CLI** | Everything in the TUI is also scriptable from the command line |
| **Fast** | 5,000-message folder: full header sync in ~25 ms, 3,000+ appends/s (Apple M-series) |

## Install

### Homebrew (macOS & Linux)

```sh
brew tap nikitaycs50/localimap
brew install localimap
```

### Prebuilt binaries

Download the archive for your platform from the
[Releases](https://github.com/nikitaycs50/localimap/releases) page, unpack it and put
`localimap` somewhere on your `PATH` (e.g. `/usr/local/bin`).

| Platform | Archive |
|---|---|
| macOS Apple Silicon | `localimap-<version>-aarch64-apple-darwin.tar.gz` |
| macOS Intel | `localimap-<version>-x86_64-apple-darwin.tar.gz` |
| Linux x86_64 | `localimap-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Linux ARM64 | `localimap-<version>-aarch64-unknown-linux-gnu.tar.gz` |

> macOS may say the downloaded binary is from an unidentified developer. Run
> `xattr -d com.apple.quarantine /usr/local/bin/localimap` once, or install via Homebrew.

### From source

Requires [Rust](https://rustup.rs) 1.80+.

```sh
git clone https://github.com/nikitaycs50/localimap.git
cd localimap
cargo install --path .
```

## Quick start

```sh
localimap
```

That opens the dashboard. Then:

1. Press **`a`** to create an account (choose a username and password).
2. Press **`s`** to start the server.
3. Press **`7`** (Setup Guide) for the exact settings to enter in your mail client.

Prefer the command line?

```sh
localimap account add personal      # asks for a password
localimap start                     # starts the server in the background
localimap setup personal            # prints mail client settings
localimap status
```

Quitting the dashboard **does not** stop the server. To start it automatically
whenever you log in, toggle **Settings → Start at login**, or run:

```sh
localimap service install           # launchd (macOS) / systemd --user (Linux)
# or, if you installed with Homebrew:
brew services start localimap
```

## Connect your mail client

Default settings (the Setup Guide tab shows them with your account name filled in):

| | Incoming (IMAP) | Outgoing (SMTP, optional) |
|---|---|---|
| Server | `127.0.0.1` | `127.0.0.1` |
| Port | `1143` | `1025` |
| Security | None (or STARTTLS / SSL port `1993` when TLS is enabled) | None |
| Username | your LocalIMAP account name, e.g. `personal` | same |
| Password | the account password | same |
| Authentication | Normal password | Normal password |

The e-mail address you enter in the client is only a label – `personal@localhost` is fine.

> **Is "no encryption" safe?** By default LocalIMAP only listens on `127.0.0.1`,
> so the traffic never leaves your computer. If you open it to your network
> (Settings → *Listen on* `0.0.0.0`), turn on **TLS encryption**.

<details>
<summary><b>Apple Mail (macOS)</b></summary>

1. **Mail → Settings → Accounts → +** → *Other Mail Account…* → Continue.
2. Name: anything · Email: `personal@localhost` · Password: your LocalIMAP password → *Sign In*.
3. Mail can't verify the account automatically and shows more fields. Enter:
   *Account Type* **IMAP**, *Incoming Mail Server* `127.0.0.1`, *Outgoing Mail Server* `127.0.0.1`,
   *User Name* `personal` → *Sign In*. Keep **Mail** ticked → *Done*.
4. **Mail → Settings → Accounts →** (the new account) **→ Server Settings**:
   untick *Automatically manage connection settings*, set **Port 1143** and untick
   *Use TLS/SSL*. Do the same for the outgoing server with **Port 1025**. *Save*.
</details>

<details>
<summary><b>Thunderbird</b></summary>

1. **☰ → Account Settings → Account Actions → Add Mail Account**.
2. Your name, email `personal@localhost`, password → **Configure manually**.
3. Incoming: **IMAP**, `127.0.0.1`, port **1143**, connection security **None**,
   authentication **Normal password**, username `personal`.
   Outgoing: **SMTP**, `127.0.0.1`, port **1025**, **None**, **Normal password**, `personal`.
4. **Re-test → Done** and confirm the "no encryption" warning (the connection stays on your computer).
</details>

<details>
<summary><b>Outlook for Mac</b></summary>

1. **Outlook → Settings → Accounts → + → New Account**.
2. Enter `personal@localhost`, then choose **IMAP/POP** as the provider.
3. Type **IMAP**, user name `personal`, incoming server `127.0.0.1` port **1143** (uncheck *Use SSL*),
   outgoing server `127.0.0.1` port **1025**, same password → **Add Account**.
</details>

<details>
<summary><b>Other clients (Evolution, Mailspring, Spark, mutt, …)</b></summary>

Any IMAP client works: use the settings from the table above. Choose
"plain/none" security and "password" authentication, or enable TLS in LocalIMAP
and choose STARTTLS / SSL.
</details>

## Back up or migrate mail

1. **Add both accounts to the same mail client** – your existing account (Gmail,
   iCloud, Exchange, Yahoo, Fastmail, …) and LocalIMAP.
2. **Let the existing account download everything.**
   - *Apple Mail*: select the account → **Mailbox → Synchronize "…"**.
   - *Thunderbird*: **Account Settings → Synchronization & Storage** → keep messages on this computer.
3. **Drag folders** from the existing account onto the LocalIMAP account in the
   sidebar. Subfolders, read/unread state, flags and dates come along.
   - *Apple Mail*: hold **⌥ Option** while dragging to *copy* instead of move.
   - *Thunderbird*: right-click a folder → **Copy To → LocalIMAP**.
4. **Check the counts** in the LocalIMAP dashboard (**Accounts** tab).
5. **Migrating to a new provider?** Add the new account to your mail client too and drag
   the folders from LocalIMAP to it. Your LocalIMAP copy stays as a safety net.

> **Gmail tip:** Gmail labels appear as folders, so a message with three labels
> appears in three folders. Copy `[Gmail]/All Mail` if you want every message
> exactly once, or copy individual labels to keep your structure.

## Backups

LocalIMAP makes one ZIP archive per account:

```
~/LocalIMAP Backups/localimap-<account>-YYYYMMDDHHMMSS-back.zip
```

- **TUI**: **Backup** tab → select an account → **⏎** (or **A** for all accounts).
  A progress bar shows messages, bytes and the time remaining.
- **CLI**:

  ```sh
  localimap backup                         # all accounts
  localimap backup --account personal      # one account
  localimap backup --out /Volumes/USB      # somewhere else
  ```

Each archive contains the messages as standard Maildir files plus a manifest
(`localimap-backup.json`) with folders, flags, dates and the account's password
hash. It can be unzipped and read by any Maildir-aware tool.

**Restore** (on the same or another computer):

```sh
localimap restore ~/LocalIMAP\ Backups/localimap-personal-20261201120000-back.zip
localimap restore backup.zip --as personal-restored         # into a different account
localimap restore backup.zip --as newname --new-password    # set a new password
```

Messages that already exist in a folder (same `Message-ID`) are skipped, so a
restore can safely be repeated or merged into an existing account.

**Automate it** with cron or launchd, e.g. every night at 02:00:

```sh
crontab -e
0 2 * * * /opt/homebrew/bin/localimap backup >/dev/null 2>&1
```

### Backing up the files directly

Everything LocalIMAP stores lives in one folder:

| What | macOS | Linux |
|---|---|---|
| Everything | `~/Library/Application Support/LocalIMAP/` | `~/.local/share/localimap/` |
| Mail (Maildir) | `…/mail/<account>/<Folder>/cur/` | same |
| Index | `…/localimap.db` (rebuildable) | same |
| Settings | `…/config.toml` | same |
| Log | `…/logs/localimap.log` | same |

Time Machine (or any file backup) covers it automatically. To move LocalIMAP to
another computer you can also stop the server and copy the whole folder.
`localimap paths` prints the exact locations.

The SQLite index can be rebuilt: if you copy Maildir folders or `.eml`
files into `mail/<account>/<Folder>/cur/` by hand, run **Rescan** (`i` in the
Accounts tab, or `localimap reindex`) and they show up in your mail client.

## Configuration

Settings live in `config.toml`. Change them in the TUI's **Settings** tab
(**⏎** to edit, **w** to save & apply) or with the CLI – changes are applied to
the running server without disconnecting clients:

```sh
localimap config show
localimap config set imap.port 2143
localimap config set tls.enabled true
```

| Key | Default | Description |
|---|---|---|
| `bind_address` | `127.0.0.1` | `0.0.0.0` makes LocalIMAP reachable from your network |
| `mail_dir` | *(data folder)/mail* | Where messages are stored |
| `backup_dir` | `~/LocalIMAP Backups` | Where backup archives go |
| `imap.enabled` / `imap.port` | `true` / `1143` | Plain IMAP (+ STARTTLS when TLS is on) |
| `tls.enabled` | `false` | Enable TLS (IMAPS port + STARTTLS) |
| `tls.imaps_port` | `1993` | Implicit-TLS IMAP port |
| `tls.cert_file` / `tls.key_file` | *(auto)* | Your own PEM certificate/key; empty = self-signed |
| `smtp.enabled` / `smtp.port` | `true` / `1025` | Local sink SMTP server |
| `smtp.save_to_sent` | `true` | File messages sent via SMTP into *Sent* (unless the client already did) |
| `limits.max_message_mb` | `200` | Largest accepted message |
| `limits.max_connections` | `256` | Simultaneous connections |
| `log.level` | `info` | `error` · `warn` · `info` · `debug` · `trace` |
| `log.protocol_trace` | `false` | Log all IMAP traffic (passwords are masked) |

If a port is taken by another program, the dashboard shows
`✗ port 1143 is already in use` – pick another one in Settings.

Set `LOCALIMAP_HOME=/some/folder` to run a completely separate instance
(handy for testing or a portable install on an external drive).

### TLS

Turn on **Settings → TLS encryption**. LocalIMAP generates a self-signed
certificate for `localhost`, `127.0.0.1` and your computer's name in
`…/LocalIMAP/tls/`. Your mail client will ask you to trust it once. To trust it
system-wide on macOS:

```sh
sudo security add-trusted-cert -d -r trustRoot \
  -k /Library/Keychains/System.keychain \
  ~/Library/Application\ Support/LocalIMAP/tls/cert.pem
```

`localimap regenerate-cert` creates a new certificate.

## Upgrading

```sh
brew upgrade localimap && localimap restart     # Homebrew
cargo install --path . --force && localimap restart   # from source
```

With a prebuilt binary, replace the `localimap` file and run `localimap restart`.
Your mail, accounts and settings are kept. Making a backup first
(`localimap backup`) never hurts.

## Uninstalling

1. **Stop the server and remove the login item:**

   ```sh
   localimap stop
   localimap service uninstall        # if you enabled "Start at login"
   brew services stop localimap       # if you used brew services
   ```

2. **Remove the program:** `brew uninstall localimap` (Homebrew), `cargo uninstall localimap`
   (source), or delete the `localimap` binary.
3. **Optional: delete your data.** This permanently removes all LocalIMAP mail, so
   make a backup first if you might need it:

   | | macOS | Linux |
   |---|---|---|
   | Data, mail, settings | `~/Library/Application Support/LocalIMAP/` | `~/.local/share/localimap/` |
   | Backups | `~/LocalIMAP Backups/` | `~/LocalIMAP Backups/` |
   | Login item | `~/Library/LaunchAgents/com.localimap.server.plist` | `~/.config/systemd/user/localimap.service` |

   (`localimap service uninstall` already removes the login item.)

Don't forget to remove the LocalIMAP account from your mail client too.

## Command reference

```
localimap                     Open the dashboard (TUI)
localimap start|stop|restart  Control the background server
localimap status              Is it running? Which ports?
localimap reload              Apply config.toml changes without restarting
localimap serve               Run in the foreground (used by launchd/systemd/brew services)

localimap account add <name>  Create an account (asks for a password)
localimap account list        Accounts with folder/message counts and sizes
localimap account passwd <n>  Change a password
localimap account remove <n>  Delete an account (--delete-mail also removes the files)

localimap backup [-a name] [-o dir]      Write localimap-<account>-<timestamp>-back.zip
localimap restore <zip> [--as name]      Restore an archive
localimap reindex [-a name]              Import Maildir files copied in by hand

localimap config show|get|set|path       View/change settings
localimap service install|uninstall      Start at login (launchd / systemd)
localimap setup [name]                   Print mail client settings
localimap paths                          Show where files live
```

## FAQ

**Does LocalIMAP download my mail from Gmail/iCloud by itself?**
No – your mail client does the copying when you drag folders (that's the most
reliable way and works with every provider, including those that need OAuth).
LocalIMAP is the destination server.

**Will my mail client show the mail when LocalIMAP isn't running?**
Your mail client keeps its own cache, but to sync, move or copy messages the
server must be running. Enable *Start at login* so it's always available.

**Can my phone connect?**
Yes, if both are on the same network: set *Listen on* to `0.0.0.0`, enable TLS,
and use your computer's IP address or `yourmac.local` as the server.

**What happens if I delete a message in the mail client?**
The same as on any IMAP server – it's deleted from LocalIMAP. Keep regular
backups (`b` on the dashboard) if LocalIMAP is your archive.

**Is there a size limit?**
Only disk space. LocalIMAP has been tested with large folders and 25 MB+
attachments; `limits.max_message_mb` caps single messages (default 200 MB).

**Windows?**
Not yet. The code is portable Rust; the service integration and control socket
need a Windows implementation. Contributions welcome!

**Where are the logs?**
In the **Logs** tab, or `…/LocalIMAP/logs/localimap.log`. Turn on
`log.protocol_trace` to see every IMAP command when troubleshooting a client.

## Development

```sh
cargo test                                  # unit tests
cargo build --release
LOCALIMAP_HOME=/tmp/li ./target/release/localimap account add test --password test
LOCALIMAP_HOME=/tmp/li ./target/release/localimap config set imap.port 21143
LOCALIMAP_HOME=/tmp/li ./target/release/localimap start
python3 tests/e2e_imaplib.py 21143 test test   # end-to-end protocol test
python3 tests/perf_imaplib.py 21143 test test  # rough performance numbers
```

Project layout:

```
src/
  main.rs          CLI
  daemon.rs        background server: listeners, control socket, reload
  imap/            IMAP protocol: parser, session, FETCH, SEARCH
  smtp.rs          sink SMTP server
  store.rs         Maildir + SQLite storage
  mime.rs          MIME parsing, ENVELOPE / BODYSTRUCTURE
  backup.rs        ZIP backup & restore
  service.rs       launchd / systemd integration
  tui/             dashboard
packaging/homebrew Homebrew formula
assets/            logo (SVG sources + PNG exports)
website/           localimap.com (Astro, deployed by Cloudflare Pages)
```

The Rust server lives at the repository root; the website in `website/` is a
separate Node project (see [website/README.md](website/README.md)):

```sh
cd website && npm install && npm run dev    # http://localhost:4774/
```

## Documentation

| Document | What's in it |
|---|---|
| [README.md](README.md) | Install, use, migrate, back up, configure (this file) |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | How the server works: storage format, IMAP support, daemon, control socket |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Reporting client problems, development workflow, guidelines |
| [SECURITY.md](SECURITY.md) | Security model and how to report a vulnerability |
| [docs/RELEASING.md](docs/RELEASING.md) | Publishing: GitHub repos, Homebrew tap, release tags, website deployment |
| [website/README.md](website/README.md) | The localimap.com site: structure, adding guides, SEO and launch checklist |
| [assets/README.md](assets/README.md) | Logo files and where each is used |
| [CHANGELOG.md](CHANGELOG.md) | Release notes |

## License

[MIT](LICENSE) © 2026 [NikitaY.com](https://nikitay.com) · Made by NikitaY
