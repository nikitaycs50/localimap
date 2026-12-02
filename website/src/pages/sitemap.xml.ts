// Generates a single classic /sitemap.xml. Every .astro page under src/pages
// is included automatically (except 404 and dynamic [param] routes), at its
// trailing-slash URL.
import type { APIRoute } from 'astro';
import { SITE } from '../consts';

const pages = Object.keys(import.meta.glob('./**/*.astro'))
  .filter((f) => !f.includes('[') && !/\/404\.astro$/.test(f))
  .map((f) => {
    const route = f.replace(/^\.\//, '').replace(/\.astro$/, '').replace(/(^|\/)index$/, '');
    return route ? `/${route}/` : '/';
  })
  .sort((a, b) => (a === '/' ? -1 : b === '/' ? 1 : a.localeCompare(b)));

export const GET: APIRoute = () => {
  const urls = pages
    .map((p) => `  <url>\n    <loc>${SITE.url}${p}</loc>\n    <lastmod>${SITE.updated}</lastmod>\n  </url>`)
    .join('\n');
  const body = `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${urls}\n</urlset>\n`;
  return new Response(body, { headers: { 'Content-Type': 'application/xml; charset=utf-8' } });
};
