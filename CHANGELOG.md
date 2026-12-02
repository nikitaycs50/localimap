# Changelog

## 0.1.0 – 2026-12-02

First release.

- IMAP4rev1 server with IDLE, UIDPLUS, MOVE, SPECIAL-USE, LITERAL+, NAMESPACE,
  ID, ENABLE, UNSELECT, CHILDREN, AUTH=PLAIN/LOGIN, STARTTLS.
- Multiple accounts, Maildir storage with SQLite index (cached ENVELOPE /
  BODYSTRUCTURE for fast client sync).
- Optional TLS (IMAPS + STARTTLS) with auto-generated self-signed certificate.
- Local sink SMTP server that never relays; optionally files mail into Sent
  without duplicating the client's own copy.
- Background server with live reload of settings, launchd / systemd / brew
  services integration.
- Terminal dashboard: status, accounts, live connections, settings editor,
  backups with progress, log viewer and a mail-client setup guide.
- Per-account ZIP backups (`localimap-<account>-<timestamp>-back.zip`) and
  restore with duplicate detection.
- Rescan to import Maildir folders and files copied into the mail directory.
- Website for localimap.com (Astro, Cloudflare Pages) with setup, backup and
  migration guides.
