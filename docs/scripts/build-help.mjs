// The app's offline help (DOCS.md §3, §5, ADR-0054), from the same Markdown
// as the site:
//
//   help/index.json   every page: slug, title, section, summary, headings,
//                     and the sections the help search looks through
//   help/pages/<slug>.json  a page's body as a tree of allowed elements only
//   help/meta.json    the version, commit and date it was built from
//
//   node docs/scripts/build-help.mjs [--out <dir>]
//
// Default output: app/public/help, so the help ships inside the app's static
// bundle. The page bodies are data, never HTML: the app renders them with a
// component that knows only the tags allowed here, so there is no raw-HTML
// sink to get wrong.
//
// The build fails on anything the help could not show: a tag outside the
// list, an internal link to a missing page or heading, a link that is not
// https, or a catalog entry whose docsSlug names no page. The same Markdown
// gives the same bytes.
import { execFileSync } from 'node:child_process'
import { mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseMarkdown } from '@nuxtjs/mdc/runtime'
import { listPages } from './pages.mjs'

const docs = join(dirname(fileURLToPath(import.meta.url)), '..')
const root = join(docs, '..')
const content = join(docs, 'content')
const SITE = 'https://miggi92.github.io/mcp-hub/'
const SCHEMA_VERSION = 1

/** Allowed elements, and the attributes each may keep. */
const ALLOWED = {
  p: [], h2: ['id'], h3: ['id'], h4: ['id'],
  ul: [], ol: ['start'], li: [],
  a: ['href'], strong: [], em: [], del: [], code: [], pre: ['language'],
  blockquote: [], hr: [], br: [],
  table: [], thead: [], tbody: [], tr: [], th: ['align'], td: ['align'],
}

function arg(name, fallback) {
  const i = process.argv.indexOf(name)
  return i === -1 ? fallback : process.argv[i + 1]
}

const out = arg('--out', join(root, 'app', 'public', 'help'))
const problems = []

/** A parsed node as a compact tree: text is a string, an element `[tag, attrs, ...children]`. */
function clean(node, page) {
  if (node.type === 'text') return node.value
  if (node.type === 'comment') return null
  if (node.type !== 'element') {
    problems.push(`${page}: a ${node.type} node the help cannot show`)
    return null
  }
  // The page title is the frontmatter's; an h1 in the body would repeat it.
  if (node.tag === 'h1') {
    problems.push(`${page}: a # heading; the title comes from the frontmatter`)
    return null
  }
  const keep = ALLOWED[node.tag]
  if (!keep) {
    problems.push(`${page}: <${node.tag}> is not allowed in the help`)
    return null
  }
  const attrs = {}
  for (const key of keep) {
    const value = node.props?.[key]
    if (value !== undefined && value !== null && value !== '') attrs[key] = String(value)
  }
  const children = (node.children ?? []).map(c => clean(c, page)).filter(c => c !== null)
  return [node.tag, attrs, ...children]
}

function text(node) {
  if (typeof node === 'string') return node
  return node.slice(2).map(text).join('')
}

/** Every link in a cleaned tree. */
function links(node, found = []) {
  if (typeof node === 'string') return found
  if (node[0] === 'a') found.push(node[1].href ?? '')
  for (const child of node.slice(2)) links(child, found)
  return found
}

/** Sections for the search: the text from one h2/h3 to the next. */
function sections(slug, title, body) {
  const result = [{ slug, anchor: null, title, text: '' }]
  for (const node of body) {
    if (Array.isArray(node) && (node[0] === 'h2' || node[0] === 'h3')) {
      result.push({ slug, anchor: node[1].id ?? null, title: text(node), text: '' })
    }
    else {
      const last = result.at(-1)
      last.text = `${last.text} ${text(node)}`.trim()
    }
  }
  return result.map(s => ({
    ...s,
    excerpt: s.text.length > 160 ? `${s.text.slice(0, 157).trimEnd()}…` : s.text,
    tokens: [...new Set(`${s.title} ${s.text}`.toLowerCase().match(/[\p{L}\p{N}][\p{L}\p{N}_-]*/gu) ?? [])].sort(),
  })).map(({ text: _text, ...s }) => s)
}

const pages = []
for (const page of listPages(content)) {
  const markdown = readFileSync(join(content, page.file), 'utf8')
  const parsed = await parseMarkdown(markdown, { highlight: false, toc: { depth: 3, searchDepth: 3 } })
  const title = parsed.data?.title
  if (!title) problems.push(`${page.file}: no title in the frontmatter`)
  const body = (parsed.body?.children ?? []).map(n => clean(n, page.file)).filter(n => n !== null)
  const headings = []
  const collect = (node) => {
    if (typeof node === 'string') return
    if (['h2', 'h3', 'h4'].includes(node[0]) && node[1].id) {
      headings.push({ id: node[1].id, text: text(node), depth: Number(node[0][1]) })
    }
    node.slice(2).forEach(collect)
  }
  body.forEach(collect)
  pages.push({ ...page, title: title ?? page.slug, summary: parsed.data?.description ?? '', body, headings })
}

// Links resolve, or the build fails: a dead link is found by users, not by us.
const bySlug = new Map(pages.map(p => [p.slug, p]))
for (const page of pages) {
  for (const href of page.body.flatMap(n => links(n))) {
    if (href.startsWith('https://')) continue
    const internal = /^(\/[a-z0-9/-]*)?(?:#([a-z0-9-]+))?$/.exec(href)
    if (!internal || href === '') {
      problems.push(`${page.file}: ${href || 'an empty link'} is neither https nor a page of these docs`)
      continue
    }
    const [, path, anchor] = internal
    const target = path === undefined ? page : bySlug.get(path === '/' ? 'index' : path.slice(1))
    if (!target) problems.push(`${page.file}: ${href} names no page`)
    else if (anchor && !target.headings.some(h => h.id === anchor)) {
      problems.push(`${page.file}: ${href} names no heading of ${target.file}`)
    }
  }
}

// A catalog entry's docsSlug names a page (CATALOG.md §7, ADR-0051).
const catalog = JSON.parse(readFileSync(join(root, 'catalog', 'index.json'), 'utf8'))
for (const entry of catalog.entries ?? []) {
  if (entry.docsSlug && !bySlug.has(entry.docsSlug)) {
    problems.push(`catalog entry ${entry.id}: docsSlug ${entry.docsSlug} names no page under docs/content`)
  }
}

if (problems.length) {
  for (const p of problems) console.error(`::error::${p}`)
  process.exit(1)
}

function git(...args) {
  return execFileSync('git', args, { cwd: root, encoding: 'utf8' }).trim()
}

const json = value => `${JSON.stringify(value)}\n`
rmSync(out, { recursive: true, force: true })
mkdirSync(out, { recursive: true })
for (const page of pages) {
  const file = join(out, 'pages', `${page.slug}.json`)
  mkdirSync(dirname(file), { recursive: true })
  writeFileSync(file, json({ slug: page.slug, title: page.title, summary: page.summary, body: page.body }))
}
writeFileSync(join(out, 'index.json'), json({
  schemaVersion: SCHEMA_VERSION,
  pages: pages.map(({ slug, title, section, summary, headings }) => ({ slug, title, section, summary, headings })),
  sections: pages.flatMap(p => sections(p.slug, p.title, p.body)),
}))
writeFileSync(join(out, 'meta.json'), json({
  schemaVersion: SCHEMA_VERSION,
  version: JSON.parse(readFileSync(join(root, 'package.json'), 'utf8')).version,
  commit: git('rev-parse', '--short=12', 'HEAD'),
  date: git('log', '-1', '--format=%cs'),
  site: SITE,
}))
console.log(`help: ${pages.length} pages in ${out}`)
