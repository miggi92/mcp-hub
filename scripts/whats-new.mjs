// Writes whats-new.json for the app (ADR-0019, DATA-MODEL.md §11, ADR-0053):
// one entry per release tag up to the one being built, newest first, each
// with the `feat:` and `fix:` entries changelogen finds since the tag before,
// and the highlights from release-notes/<version>.md when that file exists.
//
//   node scripts/whats-new.mjs --tag v0.2.0 --out src-tauri/whats-new.json
//   node scripts/whats-new.mjs --check     only check every release-notes file
//
// A highlight is a `## Title` heading, the paragraph under it, and an
// optional `Link:` line: `app://<route>`, or `help://<page>` for a page of the
// bundled help that exists under docs/content (ADR-0054). Any other link
// fails: a dead link in a release note is found by users, not by us.
import { execFileSync } from 'node:child_process'
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { listPages } from '../docs/scripts/pages.mjs'

const root = join(dirname(fileURLToPath(import.meta.url)), '..')
const notesDir = join(root, 'release-notes')
const changelogen = join(root, 'node_modules', 'changelogen', 'dist', 'cli.mjs')
/** At most this many releases: the file is compiled into the app. */
const KEEP = 20
const LINK = /^app:\/\/[a-z0-9][a-z0-9/-]*$/
const HELP = /^help:\/\/([a-z0-9][a-z0-9/-]*)(?:#[a-z0-9-]+)?$/
const EMAIL = /[\w.+-]+@[\w-]+\.[\w.-]+/

let pages = null
/** The slugs of the help pages, read once when a release note links to one. */
function helpPages() {
  pages ??= new Set(listPages(join(root, 'docs', 'content')).map(p => p.slug))
  return pages
}

function arg(name) {
  const i = process.argv.indexOf(name)
  return i === -1 ? undefined : process.argv[i + 1]
}

function git(...args) {
  return execFileSync('git', args, { cwd: root, encoding: 'utf8' }).trim()
}

/** Highlights from release-notes/<version>.md, or [] without one. */
export function highlights(version) {
  const path = join(notesDir, `${version}.md`)
  if (!existsSync(path)) return []
  const problems = []
  const found = []
  let current = null
  for (const line of readFileSync(path, 'utf8').split(/\r?\n/)) {
    const heading = /^## (.+)$/.exec(line)
    const link = /^Link:\s*(\S+)\s*$/.exec(line)
    if (heading) {
      current = { title: heading[1].trim(), body: '', link: null }
      found.push(current)
    }
    else if (link) {
      if (!current) problems.push(`a Link before any ## heading`)
      else if (HELP.test(link[1])) {
        const slug = HELP.exec(link[1])[1]
        if (helpPages().has(slug)) current.link = link[1]
        else problems.push(`${current.title}: ${link[1]} names no page under docs/content`)
      }
      else if (!LINK.test(link[1])) problems.push(`${current.title}: ${link[1]} is neither app:// nor help://`)
      else current.link = link[1]
    }
    else if (line.trim() && current) {
      current.body = current.body ? `${current.body} ${line.trim()}` : line.trim()
    }
    else if (line.trim() && !line.startsWith('#')) {
      problems.push(`text before the first ## heading: ${line.trim()}`)
    }
  }
  if (!found.length) problems.push('no ## heading, so no highlight')
  for (const h of found) if (!h.body) problems.push(`${h.title}: no text under the heading`)
  if (EMAIL.test(readFileSync(path, 'utf8'))) problems.push('an email address')
  if (problems.length) {
    throw new Error(`release-notes/${version}.md: ${problems.join('; ')}`)
  }
  return found
}

/** Entries of one section of changelogen's Markdown, as plain text. */
function section(markdown, heading) {
  const lines = markdown.split(/\r?\n/)
  const start = lines.findIndex(l => l.startsWith('### ') && l.includes(heading))
  if (start === -1) return []
  const entries = []
  for (const line of lines.slice(start + 1)) {
    if (line.startsWith('#')) break
    const item = /^- (.*)$/.exec(line)
    if (!item) continue
    const text = item[1]
      // The commit links changelogen appends.
      .replace(/(?:\s*\(\[[0-9a-f]+\]\([^)]*\)\))+\s*$/, '')
      // A leading scope, **catalog:**.
      .replace(/^\*\*[^*]+:\*\*\s*/, '')
      .trim()
    if (text) entries.push(text)
  }
  return entries
}

function changes(from, to) {
  const raw = execFileSync(process.execPath, [changelogen, '--no-output', '--hideAuthorEmail', '--from', from, '--to', to], { cwd: root, encoding: 'utf8' })
  const stripped = execFileSync(process.execPath, [join(root, 'scripts', 'strip-gitmoji.mjs')], { cwd: root, encoding: 'utf8', input: raw })
  return { features: section(stripped, 'Enhancements'), fixes: section(stripped, 'Fixes') }
}

function compareVersions(a, b) {
  const parse = (v) => {
    const [core, pre] = v.replace(/^v/, '').split(/-(.*)/s)
    return { nums: core.split('.').map(Number), pre: pre ? pre.split('.') : [] }
  }
  const x = parse(a)
  const y = parse(b)
  for (let i = 0; i < 3; i++) if (x.nums[i] !== y.nums[i]) return x.nums[i] - y.nums[i]
  if (!x.pre.length || !y.pre.length) return y.pre.length - x.pre.length
  for (let i = 0; i < Math.max(x.pre.length, y.pre.length); i++) {
    if (x.pre[i] === undefined) return -1
    if (y.pre[i] === undefined) return 1
    const [p, q] = [x.pre[i], y.pre[i]]
    const numeric = /^\d+$/.test(p) && /^\d+$/.test(q)
    const order = numeric ? Number(p) - Number(q) : p.localeCompare(q)
    if (order) return order
  }
  return 0
}

if (process.argv.includes('--check')) {
  const files = existsSync(notesDir) ? readdirSync(notesDir).filter(f => f.endsWith('.md') && f !== 'README.md') : []
  let failed = 0
  for (const file of files) {
    try {
      highlights(file.replace(/\.md$/, ''))
    }
    catch (e) {
      failed += 1
      console.log(`::error::${e.message}`)
    }
  }
  console.log(`${files.length} release-notes file(s), ${failed} with problems`)
  process.exit(failed ? 1 : 0)
}

const tag = arg('--tag')
const out = arg('--out')
if (!tag || !out) {
  console.error('usage: node scripts/whats-new.mjs --tag vX.Y.Z --out <file> | --check')
  process.exit(2)
}
const tags = git('tag', '--list', 'v*').split('\n').filter(Boolean)
if (!tags.includes(tag)) tags.push(tag)
const upTo = tags
  .filter(t => /^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(t) && compareVersions(t, tag) <= 0)
  .sort(compareVersions)
const firstCommit = git('rev-list', '--max-parents=0', 'HEAD').split('\n').pop()
const releases = []
for (let i = upTo.length - 1; i >= 0 && releases.length < KEEP; i--) {
  const to = upTo[i]
  const from = i > 0 ? upTo[i - 1] : firstCommit
  const version = to.replace(/^v/, '')
  const ref = tags.includes(to) && to !== tag ? to : 'HEAD'
  releases.push({
    version,
    date: git('log', '-1', '--format=%cs', ref),
    highlights: highlights(version),
    ...changes(from, ref),
  })
}
const text = `${JSON.stringify({ schemaVersion: 1, releases }, null, 2)}\n`
if (EMAIL.test(text)) {
  console.error('::error::whats-new.json would carry an email address')
  process.exit(1)
}
writeFileSync(out, text)
console.log(`${out}: ${releases.length} release(s)`)
