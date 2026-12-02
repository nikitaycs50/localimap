# Security

## Security model

LocalIMAP is designed to run on your own computer for your own mail.

- **Local only by default.** All listeners bind to `127.0.0.1`, so nothing on the
  network can connect. Changing `bind_address` (e.g. to `0.0.0.0`) exposes the
  server to your network; turn on TLS first.
- **TLS** (IMAPS and STARTTLS) uses rustls. Without your own certificate,
  LocalIMAP generates a self-signed one in `…/LocalIMAP/tls/` (key file mode `0600`).
- **Passwords** are stored as Argon2 hashes in `localimap.db`. Logins are slowed
  down after failures, and a connection is closed after 5 failed attempts.
  Protocol traces mask passwords.
- **The sink SMTP server never relays mail.** It only files messages into the
  sender's own *Sent* folder.
- **The control socket** (`localimap.sock`) used by the CLI and dashboard is a Unix
  socket with mode `0600`, so only your user can control the server.
- **Mail is stored unencrypted** as Maildir files in your user folder, protected
  by your account's file permissions. Use FileVault (macOS) or full-disk
  encryption (Linux) to protect it at rest. Backup ZIPs are not encrypted
  either: store them somewhere safe.
- No telemetry and no network access other than the listeners you configure.

## Supported versions

Security fixes go into the latest release. Please upgrade before reporting.

## Reporting a vulnerability

Please **don't open a public issue** for security problems. Instead, use GitHub's
private reporting: **[Report a vulnerability](https://github.com/nikitaycs50/localimap/security/advisories/new)**
(repository *Security* tab → *Report a vulnerability*). You can also use the
email address on [localimap.com/contact/](https://localimap.com/contact/).

Include the LocalIMAP version (`localimap --version`), your OS, and steps to
reproduce. You'll get a reply within a few days, and credit in the release notes
if you'd like.
