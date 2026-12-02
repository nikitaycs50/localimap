// Generates /llms.txt (https://llmstxt.org) from the same data as the site,
// so new guides appear here automatically. Never put the contact email here.
import type { APIRoute } from 'astro';
import { SITE, INSTALL, GUIDES } from '../consts';

export const GET: APIRoute = () => {
  const body = `# ${SITE.name}

> ${SITE.name} is a free, open-source (${SITE.license}) IMAP mail server written in Rust that runs on the user's own macOS or Linux computer. People add it to Apple Mail, Thunderbird, Outlook or any IMAP client as a normal account and drag folders from Gmail, iCloud, Outlook.com, Microsoft 365, Yahoo or any other provider into it, to keep an offline backup or to stage a migration between providers.

Key facts:
- Current version: ${SITE.version}.
- Install: \`${INSTALL.brew}\` (macOS & Linux), prebuilt binaries on GitHub Releases, or \`${INSTALL.cargo}\`.
- Default ports: IMAP 1143, IMAPS 1993 (optional TLS), sink SMTP 1025 (never relays). Listens on 127.0.0.1 only by default.
- Storage: plain Maildir files plus a SQLite index; multiple accounts.
- Includes a terminal dashboard (TUI) and CLI; runs as a background service (launchd, systemd, brew services).
- Backups: \`localimap backup\` writes \`localimap-<account>-YYYYMMDDHHMMSS-back.zip\`; \`localimap restore\` restores it.
- LocalIMAP does not fetch mail itself: the user's mail client copies messages into it.
- Windows is not supported yet.
- Made by ${SITE.author} (${SITE.authorUrl}).

## Docs
- [Home and FAQ](${SITE.url}/)
${GUIDES.map((g) => `- [${g.title}](${SITE.url}/guides/${g.slug}/): ${g.description}`).join('\n')}
- [Contact](${SITE.url}/contact/)
- [Source code and README](${SITE.repo})
`;
  return new Response(body, { headers: { 'Content-Type': 'text/plain; charset=utf-8' } });
};
