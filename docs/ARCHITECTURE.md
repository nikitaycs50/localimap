# Architecture

How LocalIMAP works inside. For using it, see the [README](../README.md).

## Overview

```
 mail client ──IMAP 1143 / IMAPS 1993──┐
 mail client ──SMTP 1025 (sink)────────┤
                                       ▼
                       localimap serve  (tokio daemon)
                        ├─ imap/     protocol sessions
                        ├─ smtp.rs   sink SMTP → Sent
                        ├─ store.rs  Maildir files + SQLite index
                        └─ control   Unix socket (JSON lines)
                                       ▲
         localimap (TUI) / CLI ────────┘
```

One binary does everything. `localimap serve` runs the server in the foreground,
as used by launchd, systemd and `brew services`. `localimap start` launches it in
the background. The dashboard (TUI) and CLI talk to the running server through
the control socket, and read the SQLite index directly for account statistics.

## Source layout

| Path | Responsibility |
|---|---|
| `src/main.rs` | CLI (clap), logging, CLI progress bar |
| `src/daemon.rs` | Listeners, live reload, control socket server, signals (TERM/INT quit, HUP reload), startup rescan |
| `src/imap/parser.rs` | IMAP command parser: literals (`{n}`, `{n+}`), sequence sets, FETCH/SEARCH/STORE grammar |
| `src/imap/session.rs` | Per-connection state machine: auth, SELECT, LIST, COPY/MOVE, EXPUNGE, IDLE |
| `src/imap/fetch.rs` | FETCH responses: sections, partial fetches, header-field filters, implicit `\Seen` |
| `src/imap/search.rs` | SEARCH, with lazy loading of message content only when a key needs it |
| `src/smtp.rs` | Sink SMTP server |
| `src/store.rs` | Storage: accounts, mailboxes, messages, flags, UIDs, modseq, reindex |
| `src/mime.rs` | MIME parsing, ENVELOPE and BODYSTRUCTURE, RFC 2047 decoding |
| `src/mutf7.rs` | Modified UTF-7 mailbox names (RFC 3501 §5.1.3) |
| `src/net.rs` | Plain/TLS stream, buffered reads, registry of live connections |
| `src/tls.rs` | Certificate loading and self-signed certificate generation |
| `src/control.rs` | Control protocol types and client |
| `src/backup.rs` | ZIP backup and restore |
| `src/service.rs` | launchd / systemd / brew services integration |
| `src/config.rs`, `src/paths.rs` | `config.toml` and file locations (`LOCALIMAP_HOME` overrides) |
| `src/tui/` | Dashboard (ratatui): tabs, forms, background jobs, setup guide text |

## Storage

```
<home>/
  config.toml
  localimap.db            SQLite index (WAL mode)
  mail/<account>/<Folder>/<Sub>/{cur,new,tmp}/
  tls/cert.pem, key.pem
  logs/localimap.log      rotated at 10 MB
  localimap.sock, localimap.pid
```

- **Messages are Maildir files.** File names are `<unique>:2,<flags>` using the standard
  Maildir flag letters (`D`raft, `F`lagged, `P`assed, `R`eplied, `S`een, `T`rashed). Flag
  changes rename the file, so the Maildir stays valid for other tools. New
  messages are written to `tmp/`, then renamed into `cur/`.
- **Folder names** are escaped per path component, so any IMAP name (including `/`
  or non-ASCII) maps to a safe directory. A `~N` suffix resolves collisions. The
  actual directory is stored in the index.
- **COPY** uses a file copy (an instant clone on APFS); **MOVE** is a rename.
- **The SQLite index** holds:
  - `accounts`: user name and Argon2 password hash
  - `mailboxes`: UIDVALIDITY, UIDNEXT, highest modseq, subscription, special-use
  - `messages`: UID, file name, flags, internal date, size, modseq, Message-ID, plus
    cached ENVELOPE and BODYSTRUCTURE so clients sync without re-reading files
  - `expunged`: recent expunges, so other sessions can be told about them

  The index can be rebuilt from the files: `localimap reindex` imports Maildir
  files and folders copied in by hand.
- **Concurrency:** SQLite runs in WAL mode with `BEGIN IMMEDIATE` write
  transactions. Blocking file and database work runs via `block_in_place` on the
  tokio multi-thread runtime.

## IMAP

IMAP4rev1 ([RFC 3501](https://www.rfc-editor.org/rfc/rfc3501)) plus IDLE, UIDPLUS,
MOVE, SPECIAL-USE, LITERAL+, SASL-IR, ID, ENABLE, NAMESPACE, UNSELECT, CHILDREN,
APPENDLIMIT, AUTH=PLAIN/LOGIN and STARTTLS. CONDSTORE/QRESYNC are not implemented
yet.

- **Session sync.** Each selected mailbox tracks the UID list and modseq it has
  reported. Changes by other sessions (new messages, flag changes, expunges) are
  sent as untagged `EXISTS` / `FETCH` / `EXPUNGE` responses at safe points.
  Expunge notices are held back during non-UID FETCH/STORE/SEARCH, as RFC 3501
  requires.
- **IDLE** subscribes to a broadcast channel of mailbox events, so clients see
  new mail instantly. A 20 s tick catches anything missed; IDLE ends after 30
  minutes, and idle connections are logged out after 35 minutes.
- **FETCH** streams in chunks of 500 messages. Sections and partial fetches are
  extracted from the file using offsets from the MIME parser.

## SMTP sink

Clients that require an outgoing server can use port 1025. Messages are
accepted (AUTH PLAIN/LOGIN, or unauthenticated when exactly one account exists)
but **never relayed**. When `smtp.save_to_sent` is on, a message is filed into
*Sent* after 20 seconds, but only if the client hasn't already saved a copy with
the same Message-ID.

## Daemon, reload and control socket

- The control socket is a Unix socket (`0600`) speaking newline-delimited JSON:
  `{"cmd":"status"}`, `reload`, `shutdown`, `reindex`. When the home path is too
  long for a Unix socket (104 bytes on macOS), it falls back to a hashed name in
  the temp directory.
- **Reload** re-reads `config.toml` and rebinds only the listeners that changed;
  existing connections are not dropped. A port that's in use is reported per
  listener and shown in the dashboard. Changing `mail_dir` requires a restart.

## Backups

`localimap backup` writes `localimap-<account>-YYYYMMDDHHMMSS-back.zip` via a
`.zip.partial` file that's renamed when complete. The archive contains:

- `localimap-backup.json`: manifest with folders, special-use, flags, dates and the
  password hash
- `mail/<folder dir>/cur/<file>`: messages (`:` in file names becomes `!` for
  ZIP portability)

`localimap restore` recreates the account (optionally under another name or with
a new password) and skips messages whose Message-ID already exists in the
target folder.

## Testing

- `cargo test`: unit tests (parser, MIME, mUTF-7, storage, dates, wire format).
- `tests/run_e2e.sh <binary>`: starts an isolated instance (`LOCALIMAP_HOME` in a
  temporary directory, ports 21143/21993/21025) and runs `tests/e2e_imaplib.py`.
  That's about 70 protocol checks, including IDLE, TLS, STARTTLS and SMTP.
- `tests/perf_imaplib.py`: rough throughput numbers.

CI runs formatting, clippy (`-D warnings`), unit tests, a release build and the
end-to-end test on macOS and Ubuntu.
