# localimap.com

The LocalIMAP website: a static [Astro](https://astro.build) site deployed by
Cloudflare Pages. It has no UI framework and no client-side JavaScript apart from a
tiny copy-to-clipboard script, and uses system fonts.

```sh
npm install
npm run dev       # http://localhost:4774/
npm run build     # → dist/
npm run preview   # serve dist/ locally on http://localhost:4774/
```

Node version: see `.node-version` (Cloudflare Pages reads it too). The dev and
preview port is fixed at **4774** in `astro.config.mjs` (`server.port`), so it
doesn't clash with other local servers on Astro's default 4321.

## URLs: always a trailing slash

Every page lives at a URL ending in `/` (`/guides/`, `/guides/backup-gmail-locally/`).
Links, canonical tags, Open Graph URLs and the sitemap all use that form.

- **Production:** Cloudflare Pages serves `dist/guides/foo/index.html` at `/guides/foo/`
  and 308-redirects `/guides/foo` to it.
- **`npm run dev`:** `src/middleware.ts` 301-redirects slashless page URLs the same way.
- **`npm run preview`:** Astro's static preview serves both forms without
  redirecting. That's fine for a local check; canonicals still point to `/`.

When adding links, always write the trailing slash: `href="/guides/my-guide/"`.

## Layout

```
src/
  consts.ts              site facts: URL, repo, version, guide list  ← update on releases
  faq.ts                 FAQ entries (rendered + FAQPage JSON-LD from the same data)
  layouts/Base.astro     <head>: title, meta description, canonical, Open Graph, Twitter, JSON-LD
  layouts/Guide.astro    guide pages: TechArticle + BreadcrumbList + HowTo JSON-LD
  components/            header, footer, logo, copy-command box, terminal dashboard
  pages/index.astro      home: hero, how it works, features, comparison, backups, install, FAQ
  pages/guides/          SEO landing guides (one .astro file each)
  pages/contact.astro    contact page
  pages/llms.txt.ts      generates /llms.txt for AI search engines from consts.ts
  pages/sitemap.xml.ts   generates /sitemap.xml from every page in src/pages
  components/ContactEmail.astro   "Show email address" button (address stored encoded), used on /contact/
  middleware.ts          dev-only trailing-slash redirect
  styles/global.css      the only stylesheet
public/
  _headers, _redirects   Cloudflare Pages headers (security, caching, noindex on *.pages.dev) and short links
  robots.txt             crawler rules; points to /sitemap.xml
  og.jpg, icons          social preview and favicons (from ../assets)
```

### Adding a guide

1. Add an entry to `GUIDES` in `src/consts.ts` (slug, title ≤ 60 chars, description ≈ 150 chars).
2. Create `src/pages/guides/<slug>.astro` using the `Guide` layout (copy an existing one).
   Pass `howto` steps for HowTo structured data when the guide is a procedure.
3. The sitemap, `llms.txt`, guides index, footer and "More guides" pick it up automatically.

### Contact email

The contact address is never stored as plain text, neither in the built HTML nor
in this public repository. `src/consts.ts` holds an XOR + base64 encoded form, and
`ContactEmail.astro` (used on `/contact/`) renders a "Show email address" button that decodes it in the
browser on click. To change the address:

```sh
node -e 'const e=process.argv[1],k="localimap-contact";console.log(Buffer.from(e).map((c,i)=>c^k.charCodeAt(i%k.length)).toString("base64"))' new@address.example
```

and paste the output into `CONTACT.encoded`. Don't put the address in `llms.txt`,
JSON-LD or anywhere else as text.

Short links (`/github`, `/download`, `/backup`, `/migrate`, `/setup`, `/contacts`) are in `public/_redirects`.

## Deploying (Cloudflare Pages)

Root directory `website`, build command `npm run build`, output `dist`, build system v3.
Full steps in [`../docs/RELEASING.md`](../docs/RELEASING.md#website-localimapcom-on-cloudflare-pages).

## Launch & SEO checklist

After the first deploy:

- [ ] **Google Search Console**: add the `localimap.com` domain property (DNS TXT record in Cloudflare) and submit `https://localimap.com/sitemap.xml`.
- [ ] **Bing Webmaster Tools**: import from Search Console (Bing also powers DuckDuckGo and several AI search engines).
- [ ] Check structured data with the [Rich Results Test](https://search.google.com/test/rich-results) and social cards with [opengraph.xyz](https://www.opengraph.xyz).
- [ ] Run Lighthouse (aim for 100 on SEO and Best Practices; the site is static HTML with inline CSS).
- [ ] Cloudflare: turn on **Always Use HTTPS**, and the www → apex redirect rule.
- [ ] Analytics: Ahrefs Web Analytics is built in (cookieless). Paste the site's `data-key` into `ANALYTICS.ahrefsKey` in `src/consts.ts`; it's added to every page in production builds only.

Getting the word out (links from relevant places are what rank a new site):

- [ ] GitHub repo: set the website field to `https://localimap.com`, add topics (`imap`, `email-backup`, `email-migration`, `maildir`, `self-hosted`, `rust`, `tui`), and upload the social preview.
- [ ] Submit to [awesome-selfhosted](https://github.com/awesome-selfhosted/awesome-selfhosted) (Communication – Email section), [awesome-rust](https://github.com/rust-unofficial/awesome-rust) and [awesome-tuis](https://github.com/rothgar/awesome-tuis) via pull request.
- [ ] Add LocalIMAP to [AlternativeTo](https://alternativeto.net) as an alternative to MailStore Home and Google Takeout.
- [ ] Launch posts: Show HN ("Show HN: LocalIMAP – an IMAP server on your laptop for email backup and migration"), r/selfhosted, r/DataHoarder, r/rust, r/MacOS, Lobsters, Product Hunt.
- [ ] Answer existing questions (Reddit, Stack Exchange, Apple Community) about "how to back up Gmail locally" or "migrate email between providers" when LocalIMAP genuinely solves them, linking to the matching guide.
- [ ] Write more guides for high-intent searches: "back up iCloud Mail", "back up Outlook.com mail", "move email from Yahoo to Gmail", "Google Takeout alternative", "export Apple Mail to Maildir".
