# Contributing to LocalIMAP

Thanks for helping! Bug reports, client-compatibility notes and pull requests
are all welcome.

## Reporting a problem with a mail client

Please include:

- the mail client and version (e.g. *Apple Mail 18 on macOS 26*),
- `localimap --version`,
- a protocol trace: enable **Settings → Protocol trace** (or
  `localimap config set log.protocol_trace true`), reproduce the problem and
  attach the relevant part of `localimap.log` (Logs tab → `o`). Passwords are
  masked, but message contents may appear – review before posting.

## Development

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release && tests/run_e2e.sh target/release/localimap
```

Use `LOCALIMAP_HOME=/tmp/something` to run an isolated instance that doesn't
touch your real data.

### Website

The site for localimap.com lives in `website/` (Astro, static). It is
independent of the Rust code:

```sh
cd website
npm install
npm run dev        # http://localhost:4774/
npm run build      # must pass before merging; CI runs it for website/ changes
```

Keep page URLs ending in `/`, and keep claims on the site in line with what
the app actually does. See [website/README.md](website/README.md).

Guidelines:

- Keep the IMAP behaviour RFC 3501 compliant; add a unit test in
  `src/imap/parser.rs` / `src/mime.rs` or a check in `tests/e2e_imaplib.py`
  for protocol changes.
- Never change files in a user's mail directory in a way that loses data;
  storage changes need a test in `src/store.rs`.
- The TUI should stay usable at 80×24 and with keyboard only.
