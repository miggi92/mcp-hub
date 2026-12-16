/**
 * Links into the offline help (DOCS.md §5, ADR-0054). The help is built from
 * docs/content into the app's bundle under /help; a page is addressed by its
 * slug, a section by its heading's anchor.
 */

import type { HelpNode } from '~/composables/useHelp'
import type { NoteNode } from '~/types/generated/NoteNode'

/** `needsAuth` → `needs-auth`: the anchors troubleshooting.md has (src-tauri/src/help.rs). */
export function kebab(name: string): string {
  return name.replace(/[A-Z]/g, c => `-${c.toLowerCase()}`)
}

/** The app route of a help page, and of a section in it. */
export function helpRoute(slug: string, anchor?: string | null): string {
  const path = slug === 'index' ? '/help' : `/help/${slug}`
  return anchor ? `${path}#${anchor}` : path
}

/** The troubleshooting entry for an error code. */
export function errorHelp(code: string): string {
  return helpRoute('guides/troubleshooting', `error-${kebab(code)}`)
}

/** The server states that have a troubleshooting entry (src-tauri/src/help.rs). */
const HELPED = new Set(['unreachable', 'failed', 'degraded', 'needsAuth', 'authBlocked', 'needsUnlock'])

/** The troubleshooting entry for a server state, if it has one. */
export function stateHelp(status: string): string | null {
  return HELPED.has(status) ? helpRoute('guides/troubleshooting', `state-${kebab(status)}`) : null
}

/**
 * A link from release notes: `app://calls` → `/calls`, `help://guides/x#y` →
 * the help page. Anything else is not a link.
 */
export function noteRoute(link: string | null): string | null {
  if (!link) return null
  if (link.startsWith('app://')) return `/${link.slice('app://'.length)}`
  if (link.startsWith('help://')) {
    const [slug, anchor] = link.slice('help://'.length).split('#')
    return slug ? helpRoute(slug, anchor) : null
  }
  return null
}

/** A link inside a help page: another page of the docs, or a heading. */
export function docsLinkRoute(href: string, currentSlug: string): string | null {
  const match = /^(\/[a-z0-9/-]*)?(?:#([a-z0-9-]+))?$/.exec(href)
  if (!match || href === '') return null
  const [, path, anchor] = match
  const slug = path === undefined ? currentSlug : path === '/' ? 'index' : path.slice(1)
  return helpRoute(slug, anchor)
}

/**
 * An update's release notes, as parsed by the backend (ADR-0059), in the
 * shape the help renderer takes. The renderer still allows only its own
 * tags and attributes, so nothing here can become markup it does not know.
 */
export function noteNodes(nodes: NoteNode[]): HelpNode[] {
  const one = (node: NoteNode): HelpNode =>
    typeof node === 'string' ? node : [node.tag, node.attrs, ...node.children.map(one)]
  return nodes.map(one)
}
