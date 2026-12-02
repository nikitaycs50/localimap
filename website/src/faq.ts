// FAQ entries: rendered on the home page AND emitted as FAQPage JSON-LD,
// so the structured data always matches the visible text.

export type Faq = { q: string; a: string };

export const FAQ: Faq[] = [
  {
    q: 'What is LocalIMAP?',
    a: 'LocalIMAP is a small IMAP mail server that runs on your own Mac or Linux computer. You add it to Apple Mail, Thunderbird, Outlook or any other mail client like a normal email account, then drag folders from Gmail, iCloud, Outlook.com or any other provider into it to keep a complete offline copy or to stage a migration.',
  },
  {
    q: 'Is LocalIMAP free?',
    a: 'Yes. LocalIMAP is free and open source under the MIT license. There is no account to create, no subscription and no telemetry.',
  },
  {
    q: 'Does LocalIMAP download my mail from Gmail or iCloud by itself?',
    a: 'No. Your mail client does the copying when you drag folders into the LocalIMAP account. That works with every provider, including ones that require app passwords or OAuth sign-in, and LocalIMAP never needs your provider password.',
  },
  {
    q: 'Which email providers can I back up or migrate?',
    a: 'Any account your mail client can open: Gmail and Google Workspace, iCloud Mail, Outlook.com, Microsoft 365 and Exchange, Yahoo Mail, Fastmail, Zoho, GMX, Proton Mail through Proton Mail Bridge, and any standard IMAP server.',
  },
  {
    q: 'Which mail clients work with LocalIMAP?',
    a: 'Any IMAP mail client. Step-by-step instructions are included for Apple Mail, Thunderbird and Outlook for Mac; Evolution, Mailspring, Spark, mutt and others work with the same settings: server 127.0.0.1, port 1143, normal password.',
  },
  {
    q: 'Does my mail leave my computer?',
    a: 'No. By default LocalIMAP only listens on 127.0.0.1, so it is not reachable from the network, and its SMTP server is a sink that never relays mail to the internet. You can optionally open it to your local network with TLS encryption, for example to reach it from a phone.',
  },
  {
    q: 'How is my mail stored?',
    a: 'Every message is a plain file in the standard Maildir format, one folder per mailbox, with a small SQLite index for speed. You can read the files with other tools, back them up with Time Machine, and the index can be rebuilt at any time.',
  },
  {
    q: 'How do I back up LocalIMAP itself?',
    a: 'Run "localimap backup" or press Enter on the Backup tab of the dashboard. LocalIMAP writes one ZIP archive per account named localimap-<account>-YYYYMMDDHHMMSS-back.zip and shows a progress bar. "localimap restore" brings an archive back on any computer and skips messages that already exist.',
  },
  {
    q: 'How is this different from exporting mailboxes to .mbox or .pst files?',
    a: 'An export is a one-time snapshot that you have to import again before you can read it, and it is tied to the program that made it. LocalIMAP keeps your folders live in your mail client: you can browse, search and reply from them, add more mail at any time, and move them to another provider later.',
  },
  {
    q: 'Does LocalIMAP run on Windows?',
    a: 'Not yet. LocalIMAP runs on macOS (Apple Silicon and Intel) and Linux (x86_64 and ARM64). It is written in portable Rust, and Windows support is planned.',
  },
  {
    q: 'Is there a size limit?',
    a: 'Only your disk space. LocalIMAP handles folders with tens of thousands of messages and large attachments; the largest single message it accepts is configurable and defaults to 200 MB.',
  },
];
