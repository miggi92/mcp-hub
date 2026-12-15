// Writes latest.json, the manifest tauri-plugin-updater reads (UPDATES.md §2,
// ADR-0053), from the signed bundles in one directory.
//
//   node scripts/updater-manifest.mjs --dir out --tag v0.2.0 --notes changes.md
//
// Each platform's installer needs its .sig next to it. A platform missing
// fails the release rather than leaving those installs without updates.
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

function arg(name) {
  const i = process.argv.indexOf(name)
  return i === -1 ? undefined : process.argv[i + 1]
}

const dir = arg('--dir')
const tag = arg('--tag')
const notesFile = arg('--notes')
const repo = process.env.GITHUB_REPOSITORY ?? 'miggi92/mcp-hub'
if (!dir || !tag) {
  console.error('usage: node scripts/updater-manifest.mjs --dir <dir> --tag vX.Y.Z [--notes file]')
  process.exit(2)
}

const files = readdirSync(dir)
const problems = []

/** The one file matching `test`, with its signature. */
function signed(label, test, required = true) {
  const found = files.filter(f => test(f) && !f.endsWith('.sig'))
  if (found.length !== 1) {
    if (required || found.length > 1) problems.push(`${label}: expected one file, found ${found.length}`)
    return null
  }
  const [name] = found
  if (!existsSync(join(dir, `${name}.sig`))) {
    problems.push(`${label}: ${name} has no .sig`)
    return null
  }
  return {
    signature: readFileSync(join(dir, `${name}.sig`), 'utf8').trim(),
    url: `https://github.com/${repo}/releases/download/${tag}/${encodeURIComponent(name)}`,
  }
}

const nsis = signed('Windows (NSIS)', f => f.endsWith('-setup.exe'))
const msi = signed('Windows (MSI)', f => f.endsWith('.msi'), false)
const mac = signed('macOS', f => f.endsWith('.app.tar.gz'))
const appimage = signed('Linux (AppImage)', f => f.endsWith('.AppImage'))

if (problems.length) {
  for (const p of problems) console.error(`::error::${p}`)
  process.exit(1)
}

// The updater looks for `<os>-<arch>-<installer>` first, then `<os>-<arch>`.
// A .deb install finds neither of its own and is sent to the release page by
// the app instead (ADR-0053).
const platforms = {
  'windows-x86_64': nsis,
  'windows-x86_64-nsis': nsis,
  'darwin-aarch64': mac,
  'darwin-x86_64': mac,
  'darwin-aarch64-app': mac,
  'darwin-x86_64-app': mac,
  'linux-x86_64': appimage,
  'linux-x86_64-appimage': appimage,
}
if (msi) platforms['windows-x86_64-msi'] = msi

const manifest = {
  version: tag.replace(/^v/, ''),
  notes: notesFile ? readFileSync(notesFile, 'utf8').trim() : '',
  pub_date: new Date().toISOString().replace(/\.\d{3}Z$/, 'Z'),
  platforms,
}
writeFileSync(join(dir, 'latest.json'), `${JSON.stringify(manifest, null, 2)}\n`)
console.log(`latest.json for ${manifest.version}: ${Object.keys(platforms).join(', ')}`)
