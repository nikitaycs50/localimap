// Site-wide facts. Keep these in sync with the app (Cargo.toml / README).

export const SITE = {
  name: 'LocalIMAP',
  url: 'https://localimap.com',
  title: 'LocalIMAP – Free local IMAP server for email backup & migration',
  description:
    'Free, open-source IMAP server for your Mac or Linux PC. Back up or migrate Gmail, iCloud and Outlook email by dragging folders in your mail client.',
  tagline: 'Your own IMAP server, right on your computer.',
  repo: 'https://github.com/nikitaycs50/localimap',
  releases: 'https://github.com/nikitaycs50/localimap/releases',
  issues: 'https://github.com/nikitaycs50/localimap/issues',
  version: '0.1.0',
  license: 'MIT',
  licenseUrl: 'https://github.com/nikitaycs50/localimap/blob/main/LICENSE',
  ogImage: '/og.jpg',
  themeColor: '#0B1220',
  updated: '2026-12-02',
  author: 'NikitaY',
  authorUrl: 'https://nikitay.com/',
  copyrightYear: 2026,
} as const;

/**
 * Contact address, stored only in encoded form so crawlers and scrapers
 * (of this site and of the public repo) can't harvest it. ContactEmail.astro
 * decodes it in the browser after a click. To change it, see website/README.md.
 */
export const CONTACT = {
  encoded: 'BAoPDQMpAQ4TTA8GAxURTRcDAg==',
  key: 'localimap-contact',
} as const;

/**
 * Ahrefs Web Analytics (cookieless). Paste the site's data-key from
 * Ahrefs → Web Analytics → (site) → Install: the value of data-key="…".
 * It is public (it appears in every page's HTML). Empty = no analytics script.
 * The script is only added to production builds, never to `npm run dev`.
 */
export const ANALYTICS = {
  ahrefsKey: 'NIDLDWcGhtBBe/wCwwK+7A',
} as const;

export const INSTALL = {
  brew: 'brew install nikitaycs50/localimap/localimap',
  cargo: 'cargo install --git https://github.com/nikitaycs50/localimap',
  start: 'localimap',
} as const;

export type Guide = {
  slug: string;
  title: string;
  short: string;
  description: string;
};

export const GUIDES: Guide[] = [
  {
    slug: 'backup-gmail-locally',
    title: 'How to back up Gmail to your computer (and keep your labels)',
    short: 'Back up Gmail to your Mac',
    description:
      'Make a complete, browsable offline copy of your Gmail or Google Workspace mailbox on your Mac or Linux PC, with labels, read state and dates intact.',
  },
  {
    slug: 'migrate-email-between-providers',
    title: 'How to migrate email from one provider to another',
    short: 'Migrate to a new provider',
    description:
      'Move years of email from Gmail, iCloud, Outlook, Yahoo or any IMAP provider to a new one, using a local staging server as a safety net.',
  },
  {
    slug: 'archive-old-email-account',
    title: 'How to archive an old email account before closing it',
    short: 'Archive an old account',
    description:
      'Closing a work, school or old personal address? Keep every message readable in your mail client forever, as plain files you own.',
  },
  {
    slug: 'mail-client-setup',
    title: 'Connect Apple Mail, Thunderbird or Outlook to LocalIMAP',
    short: 'Set up your mail client',
    description:
      'Step-by-step settings for adding LocalIMAP to Apple Mail, Thunderbird, Outlook for Mac and any other IMAP mail client.',
  },
];
