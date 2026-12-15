import { afterEach, describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import HelpBody from '../app/components/HelpBody'
import HelpIndexPage from '../app/pages/help/index.vue'
import type { HelpIndex, HelpNode } from '../app/composables/useHelp'
import { docsLinkRoute, errorHelp, noteRoute, stateHelp } from '../app/utils/help'

const index: HelpIndex = {
  schemaVersion: 1,
  pages: [
    { slug: 'index', title: 'mcp-hub', section: null, summary: 'One MCP server.', headings: [] },
    { slug: 'guides/updating', title: 'Updating', section: 'Guides', summary: 'How mcp-hub updates itself.', headings: [{ id: 'channels', text: 'Channels', depth: 2 }] },
    { slug: 'guides/troubleshooting', title: 'Troubleshooting', section: 'Guides', summary: 'Every error.', headings: [] },
  ],
  sections: [
    { slug: 'guides/updating', anchor: 'channels', title: 'Channels', excerpt: 'Stable gets finished versions.', tokens: ['beta', 'channels', 'finished', 'stable', 'versions'] },
    { slug: 'guides/troubleshooting', anchor: 'state-unreachable', title: 'State: unreachable', excerpt: 'The VPN is off.', tokens: ['off', 'state', 'unreachable', 'vpn'] },
  ],
}
const meta = { schemaVersion: 1, version: '0.2.0', commit: 'abc', date: '2027-01-10', site: 'https://miggi92.github.io/mcp-hub/' }

function serve(files: Record<string, unknown>) {
  vi.stubGlobal('fetch', vi.fn(async (path: string) => {
    const body = files[path]
    return body === undefined
      ? new Response('not found', { status: 404 })
      : new Response(JSON.stringify(body), { status: 200 })
  }))
}

afterEach(() => {
  vi.unstubAllGlobals()
  useState('help-index').value = null
  useState('help-meta').value = null
  useState('help-missing').value = false
})

describe('help links', () => {
  it('points errors and states at their troubleshooting entries', () => {
    expect(errorHelp('hubStopped')).toBe('/help/guides/troubleshooting#error-hub-stopped')
    expect(errorHelp('config')).toBe('/help/guides/troubleshooting#error-config')
    expect(stateHelp('authBlocked')).toBe('/help/guides/troubleshooting#state-auth-blocked')
    expect(stateHelp('ready')).toBeNull()
  })

  it('maps release-note links and docs links into the app, and nothing else', () => {
    expect(noteRoute('app://calls')).toBe('/calls')
    expect(noteRoute('help://guides/updating#channels')).toBe('/help/guides/updating#channels')
    expect(noteRoute('https://example.com')).toBeNull()
    expect(noteRoute('javascript:alert(1)')).toBeNull()
    expect(docsLinkRoute('/guides/credentials', 'index')).toBe('/help/guides/credentials')
    expect(docsLinkRoute('#channels', 'guides/updating')).toBe('/help/guides/updating#channels')
    expect(docsLinkRoute('/', 'guides/updating')).toBe('/help')
    expect(docsLinkRoute('javascript:alert(1)', 'index')).toBeNull()
  })
})

describe('help body', () => {
  it('renders only the allowed elements and attributes, never markup from the data', async () => {
    const nodes: HelpNode[] = [
      ['h2', { id: 'channels', onclick: 'x()' }, 'Channels'],
      ['p', { style: 'color:red' }, 'See ', ['a', { href: '/guides/credentials' }, 'Credentials'], '.'],
      ['script', {}, 'alert(1)'],
      ['p', {}, '<img src=x onerror=alert(1)>'],
      ['p', {}, ['a', { href: 'https://github.com/miggi92/mcp-hub' }, 'GitHub']],
      ['p', {}, ['a', { href: 'javascript:alert(1)' }, 'bad']],
    ]
    const body = await mountSuspended(HelpBody, { props: { nodes, slug: 'guides/updating' } })
    const html = body.html()
    expect(body.find('h2#channels').exists()).toBe(true)
    expect(html).not.toContain('onclick')
    expect(html).not.toContain('style=')
    expect(body.find('script').exists()).toBe(false)
    expect(body.text()).toContain('alert(1)')
    expect(body.find('img').exists()).toBe(false)
    expect(body.find('a[href="/help/guides/credentials"]').exists()).toBe(true)
    // Nothing on the web is a link the WebView could follow.
    expect(body.find('a[href^="https:"]').exists()).toBe(false)
    expect(body.find('a[href^="javascript:"]').exists()).toBe(false)
    await body.find('button[aria-label="https://github.com/miggi92/mcp-hub"]').trigger('click')
    expect(body.emitted('copy')).toEqual([['https://github.com/miggi92/mcp-hub']])
  })
})

describe('help page', () => {
  it('lists the pages, searches the sections, and names the version it describes', async () => {
    serve({ '/help/index.json': index, '/help/meta.json': meta })
    const page = await mountSuspended(HelpIndexPage)
    await vi.waitFor(() => expect(page.findAll('[data-test="help-page-link"]')).toHaveLength(2))
    expect(page.find('[data-test="help-banner"]').text()).toContain('0.2.0')

    await page.find('input').setValue('vpn')
    await vi.waitFor(() => expect(page.findAll('[data-test="help-result"]')).toHaveLength(1))
    expect(page.find('[data-test="help-result"]').attributes('href')).toBe('/help/guides/troubleshooting#state-unreachable')

    await page.find('input').setValue('sta ver')
    await vi.waitFor(() => expect(page.find('[data-test="help-result"]').text()).toContain('Channels'))
  })

  it('says when this build carries no help', async () => {
    serve({})
    const page = await mountSuspended(HelpIndexPage)
    await vi.waitFor(() => expect(page.find('[data-test="help-missing"]').exists()).toBe(true))
  })
})
