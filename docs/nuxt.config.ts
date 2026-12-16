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
      // The logo's small mark (ADR-0058); the PNG is for browsers without SVG icons.
      link: [
        { rel: 'icon', type: 'image/svg+xml', href: '/mcp-hub/favicon.svg' },
        { rel: 'icon', type: 'image/png', sizes: '32x32', href: '/mcp-hub/favicon.png' },
      ],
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
