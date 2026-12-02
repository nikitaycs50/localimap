import { defineMiddleware } from 'astro:middleware';

/**
 * Dev server only: redirect page URLs without a trailing slash to the slash
 * version, exactly like Cloudflare Pages does in production. (The static
 * build is unaffected: every generated page already lives at a "/" URL.)
 */
export const onRequest = defineMiddleware((ctx, next) => {
  if (!import.meta.env.DEV) return next();
  const url = new URL(ctx.request.url);
  if (!url.pathname.endsWith('/') && !/\.[a-z0-9]+$/i.test(url.pathname)) {
    return ctx.redirect(`${url.pathname}/${url.search}`, 301);
  }
  return next();
});
