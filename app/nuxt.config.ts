// https://nuxt.com/docs/api/configuration/nuxt-config
export default defineNuxtConfig({
  // ADR-0003: the app is a static SPA served by Tauri from the bundle.
  // There is no Node server at runtime, so no SSR and no server routes.
  ssr: false,

  modules: ['@nuxt/ui', '@nuxt/eslint', '@nuxtjs/i18n', '@pinia/nuxt'],

  // Icons ship inside the bundle (@iconify-json/lucide) and are never
  // fetched: the CSP forbids remote connections (FRONTEND.md §1, ADR-0040).
  // The list names the ones Nuxt UI's own components use; the scan finds
  // ours.
  icon: {
    provider: 'none',
    fallbackToApi: false,
    clientBundle: {
      scan: true,
      icons: [
        'lucide:check', 'lucide:chevron-down', 'lucide:chevron-left', 'lucide:chevron-right',
        'lucide:chevron-up', 'lucide:circle-alert', 'lucide:circle-check', 'lucide:circle-x',
        'lucide:copy', 'lucide:copy-check', 'lucide:ellipsis', 'lucide:eye', 'lucide:eye-off',
        'lucide:info', 'lucide:loader-circle', 'lucide:minus', 'lucide:search',
        'lucide:triangle-alert', 'lucide:x',
      ],
    },
  },
  css: ['~/assets/css/main.css'],

  devtools: { enabled: true },
  compatibilityDate: '2026-12-08',

  typescript: {
    strict: true,
    typeCheck: false, // run explicitly via `pnpm typecheck`, not on every dev reload
  },

  // Tauri drives this dev server; a shifting port would break its devUrl.
  devServer: { port: 3000 },

  vite: {
    clearScreen: false,
    server: { strictPort: true },
  },

  // FRONTEND.md §7: every user-facing string goes through i18n from the
  // start, so German is a translation file later, not a refactor. The
  // messages are compiled at build time: the CSP allows no eval.
  i18n: {
    defaultLocale: 'en',
    strategy: 'no_prefix',
    locales: [{ code: 'en', language: 'en', file: 'en.json' }],
  },

  nitro: {
    // `nuxt generate` writes the static client build Tauri bundles.
    preset: 'static',
  },

  app: {
    // Served from the bundle, not from a web root.
    baseURL: '/',
    head: {
      title: 'mcp-hub',
      meta: [{ name: 'viewport', content: 'width=device-width, initial-scale=1' }],
    },
  },
})
