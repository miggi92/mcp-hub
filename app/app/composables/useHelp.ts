/** A help element: `[tag, attributes, ...children]`; text is a plain string. */
export type HelpNode = string | [string, Record<string, string>, ...HelpNode[]]

export interface HelpHeading { id: string, text: string, depth: number }
export interface HelpPageEntry { slug: string, title: string, section: string | null, summary: string, headings: HelpHeading[] }
export interface HelpSection { slug: string, anchor: string | null, title: string, excerpt: string, tokens: string[] }
export interface HelpIndex { schemaVersion: number, pages: HelpPageEntry[], sections: HelpSection[] }
export interface HelpMeta { schemaVersion: number, version: string, commit: string, date: string, site: string }
export interface HelpPage { slug: string, title: string, summary: string, body: HelpNode[] }

/**
 * The offline help (DOCS.md §5, ADR-0054): files in the app's own bundle,
 * read from the same origin. Nothing comes from the network. A development
 * build without `pnpm help` has none, and says so.
 */
export function useHelp() {
  const index = useState<HelpIndex | null>('help-index', () => null)
  const meta = useState<HelpMeta | null>('help-meta', () => null)
  const missing = useState('help-missing', () => false)

  async function read<T>(path: string): Promise<T | null> {
    try {
      const response = await fetch(path)
      if (!response.ok) return null
      return await response.json() as T
    }
    catch {
      return null
    }
  }

  async function load() {
    if (index.value || missing.value) return
    const [i, m] = await Promise.all([read<HelpIndex>('/help/index.json'), read<HelpMeta>('/help/meta.json')])
    if (!i || i.schemaVersion !== 1) {
      missing.value = true
      return
    }
    index.value = i
    meta.value = m
  }

  async function page(slug: string): Promise<HelpPage | null> {
    if (!/^[a-z0-9-]+(?:\/[a-z0-9-]+)*$/.test(slug)) return null
    return read<HelpPage>(`/help/pages/${slug}.json`)
  }

  /** Sections whose words start with every word of the query, best first. */
  function search(query: string): HelpSection[] {
    const words = query.toLowerCase().match(/[\p{L}\p{N}][\p{L}\p{N}_-]*/gu) ?? []
    if (!words.length || !index.value) return []
    const scored: { section: HelpSection, score: number }[] = []
    for (const section of index.value.sections) {
      const title = section.title.toLowerCase()
      let score = 0
      let all = true
      for (const word of words) {
        if (!section.tokens.some(t => t.startsWith(word))) {
          all = false
          break
        }
        score += title.includes(word) ? 3 : 1
      }
      if (all) scored.push({ section, score })
    }
    return scored.sort((a, b) => b.score - a.score).slice(0, 20).map(s => s.section)
  }

  function has(slug: string): boolean {
    return !!index.value?.pages.some(p => p.slug === slug)
  }

  return { index, meta, missing, load, page, search, has }
}
