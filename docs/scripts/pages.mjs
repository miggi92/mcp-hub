// The pages under docs/content/ and the slug each is reached by, as Nuxt
// Content names them: an ordering prefix such as `2.` is dropped from every
// segment, and `index` stands for its folder. No dependencies, so the release
// scripts can use it too (scripts/whats-new.mjs).
import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join, relative, sep } from 'node:path'

const PREFIX = /^\d+\./

/** `2.guides/99.troubleshooting.md` → `guides/troubleshooting`; the root index → `index`. */
export function slugOf(file) {
  const parts = file.replace(/\.md$/, '').split('/').map(p => p.replace(PREFIX, ''))
  if (parts.at(-1) === 'index') parts.pop()
  return parts.length ? parts.join('/') : 'index'
}

/** The title a folder's `.navigation.yml` gives it, or the folder's name. */
function folderTitle(dir) {
  try {
    const line = readFileSync(join(dir, '.navigation.yml'), 'utf8').split(/\r?\n/).find(l => l.startsWith('title:'))
    if (line) return line.slice('title:'.length).trim().replace(/^['"]|['"]$/g, '')
  }
  catch {
    // No .navigation.yml: the folder's own name.
  }
  return null
}

/** Every page, sorted as the site's navigation sorts them. */
export function listPages(contentDir) {
  const pages = []
  const walk = (dir) => {
    for (const name of readdirSync(dir).sort()) {
      const path = join(dir, name)
      if (statSync(path).isDirectory()) walk(path)
      else if (name.endsWith('.md')) {
        const file = relative(contentDir, path).split(sep).join('/')
        const top = file.includes('/') ? file.split('/')[0] : null
        pages.push({
          file,
          slug: slugOf(file),
          section: top ? (folderTitle(join(contentDir, top)) ?? top.replace(PREFIX, '')) : null,
        })
      }
    }
  }
  walk(contentDir)
  return pages
}
