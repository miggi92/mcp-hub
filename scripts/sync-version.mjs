#!/usr/bin/env node
/**
 * Keep the version in step across the three places it lives (ADR-0018):
 *   package.json              — what changelogen bumps, the source of truth
 *   Cargo.toml                — [workspace.package] version
 *   src-tauri/tauri.conf.json — what the bundle and the updater report
 *
 *   node scripts/sync-version.mjs            propagate package.json everywhere
 *   node scripts/sync-version.mjs --check    verify only; exit 1 on a mismatch
 *
 * The check runs in CI before the release build, because a mismatch found
 * after artifacts are signed is far more annoying to undo.
 */

import { readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { dirname, join } from 'node:path'

const root = join(dirname(fileURLToPath(import.meta.url)), '..')
const checkOnly = process.argv.includes('--check')

const read = (p) => readFileSync(join(root, p), 'utf8')
const write = (p, s) => writeFileSync(join(root, p), s)

const source = JSON.parse(read('package.json')).version
if (!/^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(source)) {
  console.error(`package.json version is not semver: ${source}`)
  process.exit(1)
}

/** Only the version inside [workspace.package], not any dependency pin. */
function cargoVersion(text) {
  const section = text.match(/^\[workspace\.package\]$([\s\S]*?)(?=^\[|\Z)/m)
  if (!section) return null
  const line = section[1].match(/^\s*version\s*=\s*"([^"]+)"/m)
  return line ? line[1] : null
}

function setCargoVersion(text, version) {
  return text.replace(
    /^(\[workspace\.package\]$[\s\S]*?^\s*version\s*=\s*)"[^"]+"/m,
    `$1"${version}"`,
  )
}

const targets = [
  {
    file: 'Cargo.toml',
    get: cargoVersion,
    set: setCargoVersion,
  },
  {
    file: 'src-tauri/tauri.conf.json',
    get: (t) => JSON.parse(t).version ?? null,
    set: (t, v) => {
      const parsed = JSON.parse(t)
      parsed.version = v
      return `${JSON.stringify(parsed, null, 2)}\n`
    },
  },
]

let failed = false

for (const { file, get, set } of targets) {
  const text = read(file)
  const current = get(text)

  if (current === null) {
    console.error(`${file}: could not find a version to compare`)
    failed = true
    continue
  }

  if (current === source) {
    console.log(`${file}: ${current}`)
    continue
  }

  if (checkOnly) {
    console.error(`${file}: ${current} does not match package.json ${source}`)
    failed = true
    continue
  }

  write(file, set(text, source))
  console.log(`${file}: ${current} -> ${source}`)
}

if (failed) {
  console.error(
    checkOnly
      ? '\nVersions disagree. Run `pnpm sync-version` and commit the result.'
      : '\nCould not synchronise every file.',
  )
  process.exit(1)
}

console.log(checkOnly ? '\nAll versions agree.' : '\nAll versions synchronised.')
