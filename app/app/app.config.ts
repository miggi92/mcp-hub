// Nuxt UI's semantic colours, taken from the logo (ADR-0058). The palettes
// live in assets/css/theme.css, which the docs site shares.
export default defineAppConfig({
  ui: {
    colors: {
      // The hub's blue: actions, focus, selection.
      primary: 'hub',
      // The mint of the logo's servers means a server is up, so it is
      // `success` and nothing else: a ready server and a button must not
      // look alike (FRONTEND.md §6).
      success: 'mint',
      // Sky instead of the default blue, so a server that is starting does
      // not read as a primary action.
      info: 'sky',
      neutral: 'ink',
    },
  },
})
