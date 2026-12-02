// @ts-check
import { defineConfig } from 'astro/config';
import sitemap from '@astrojs/sitemap';

export default defineConfig({
  site: 'https://localimap.com',
  // Every page URL ends with "/": links, canonicals and the sitemap all use it, and
  // Cloudflare Pages 308-redirects /guides/foo to /guides/foo/ in production.
  // 'ignore' lets the dev server match /guides/foo so src/middleware.ts can
  // redirect it the same way ('always' would answer 404 before middleware runs).
  trailingSlash: 'ignore',
  // Fixed local port for `npm run dev` / `npm run preview`, away from Astro's default 4321.
  server: { port: 4774 },
  build: {
    format: 'directory',
    // One small stylesheet: inlining it saves a request and speeds up first paint.
    inlineStylesheets: 'always',
  },
  integrations: [
    sitemap({
      filter: (page) => !page.includes('/404'),
      changefreq: 'weekly',
    }),
  ],
});
