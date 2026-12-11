// @ts-check
import withNuxt from './.nuxt/eslint.config.mjs'

export default withNuxt({
  // Written by ts-rs from the Rust DTOs; CI checks they are current.
  ignores: ['app/types/generated/**'],
})
