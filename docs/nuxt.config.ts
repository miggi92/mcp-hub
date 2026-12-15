// The public documentation site (DOCS.md §2): Markdown under content/,
// rendered by Nuxt Content into a static site for GitHub Pages. The same
// Markdown becomes the app's offline help through scripts/build-help.mjs
// (ADR-0013, ADR-0054).
export default defineNuxtConfig({
  modules: ['@nuxt/ui', '@nuxt/content'],
  css: ['~/assets/css/main.css'],

  // Served from https://miggi92.github.io/mcp-hub/, next to the catalog.
  app: {
    baseURL: process.env.NUXT_APP_BASE_URL ?? '/mcp-hub/',
    head: {
      htmlAttrs: { lang: 'en' },
      link: [{ rel: 'icon', type: 'image/png', href: '/mcp-hub/favicon.png' }],
    },
  },

  content: {
    // node:sqlite, built into Node 22.5+: no native module to compile.
    experimental: { sqliteConnector: 'native' },
    build: { markdown: { toc: { depth: 3 } } },
  },

  // The icons ship with the site; nothing is fetched from an icon API.
  icon: {
    provider: 'none',
    fallbackToApi: false,
    clientBundle: { scan: true },
  },

  nitro: {
    preset: 'static',
    prerender: { crawlLinks: true, routes: ['/'], failOnError: true },
  },

  compatibilityDate: '2026-12-08',
})
