import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import UpdateCard from '../app/components/UpdateCard.vue'
import WhatsNewOffer from '../app/components/WhatsNewOffer.vue'
import WhatsNewPage from '../app/pages/whats-new.vue'
import type { UpdateStatusView } from '../app/types/generated/UpdateStatusView'
import type { ReleaseNotesView } from '../app/types/generated/ReleaseNotesView'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

/** Whether `command` was invoked, whatever its arguments. */
function called(command: string): boolean {
  return ipc.invoke.mock.calls.some(c => c[0] === command)
}

function status(overrides: Partial<UpdateStatusView> = {}): UpdateStatusView {
  return {
    current: '0.1.0-alpha.2',
    channel: 'stable',
    autoCheck: true,
    checking: false,
    lastChecked: '2026-12-15T10:00:00Z',
    available: {
      version: '0.1.0',
      date: '2026-12-20',
      notes: [
        { tag: 'h3', attrs: {}, children: ['Safer'] },
        { tag: 'p', attrs: {}, children: ['Updates ', { tag: 'strong', attrs: {}, children: ['itself'] }, '.'] },
        { tag: 'script', attrs: {}, children: ['not run'] },
        { tag: 'a', attrs: { href: 'https://github.com/miggi92/mcp-hub/releases' }, children: ['the release'] },
      ],
      pageUrl: 'https://github.com/miggi92/mcp-hub/releases/tag/v0.1.0',
      installable: true,
    },
    downloading: false,
    downloaded: null,
    total: null,
    ready: false,
    problem: null,
    ...overrides,
  }
}

const notes: ReleaseNotesView[] = [
  {
    version: '0.2.0',
    date: '2027-01-10',
    highlights: [{ title: 'Updates itself', body: 'Signed by this project.', link: 'app://settings' }],
    features: ['updater'],
    fixes: ['a fix'],
  },
  { version: '0.1.0', date: '2026-12-20', highlights: [], features: ['first feature'], fixes: [] },
]

describe('updates', () => {
  it('downloads only when asked, installs on quit by default, and restarts only on the second button', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('update_status', () => status())
    ipc.answers.set('update_download', () => undefined)
    ipc.answers.set('update_install_now', () => undefined)
    ipc.answers.set('update_settings_set', args => status({ channel: (args?.patch as { channel: 'beta' }).channel }))
    const card = await mountSuspended(UpdateCard)
    await vi.waitFor(() => expect(card.find('[data-test="update-available"]').exists()).toBe(true))
    expect(card.text()).toContain('Version 0.1.0 is available')
    // The notes as elements, never their Markdown or a tag the renderer does
    // not know (ADR-0059).
    const notes = card.find('[data-test="update-notes"]')
    expect(notes.find('h3').text()).toBe('Safer')
    expect(notes.find('strong').text()).toBe('itself')
    expect(notes.find('script').exists()).toBe(false)
    expect(notes.text()).toContain('not run')
    expect(notes.find('a').exists()).toBe(false)
    expect(notes.text()).toContain('the release')
    expect(card.text()).toContain('Claude has to reconnect')
    expect(card.find('[data-test="update-install-now"]').exists()).toBe(false)

    await card.find('[data-test="update-download"]').trigger('click')
    await vi.waitFor(() => expect(called('update_download')).toBe(true))
    ipc.emit('update:changed', status({ downloading: true, downloaded: 512, total: 1024 }))
    await vi.waitFor(() => expect(card.find('[data-test="update-progress"]').exists()).toBe(true))
    ipc.emit('update:changed', status({ ready: true }))
    await vi.waitFor(() => expect(card.find('[data-test="update-ready"]').text()).toContain('installs when mcp-hub quits'))
    expect(called('update_install_now')).toBe(false)

    await card.find('[data-test="update-install-now"]').trigger('click')
    await vi.waitFor(() => expect(called('update_install_now')).toBe(true))
  })

  it('sends an install it cannot update to the release page', async () => {
    ipc.answers.set('update_status', () => status({ available: { ...status().available!, installable: false } }))
    const card = await mountSuspended(UpdateCard)
    const store = useUpdatesStore()
    await store.reload()
    await vi.waitFor(() => expect(card.find('[data-test="update-manual"]').exists()).toBe(true))
    expect(card.text()).toContain('releases/tag/v0.1.0')
    expect(card.find('[data-test="update-download"]').exists()).toBe(false)
  })

  it('shows a failed check that was asked for', async () => {
    ipc.answers.set('update_status', () => status({ available: null }))
    ipc.answers.set('update_check', () => status({ available: null, problem: 'the release list answered 403' }))
    const card = await mountSuspended(UpdateCard)
    await useUpdatesStore().reload()
    await vi.waitFor(() => expect(card.find('[data-test="up-to-date"]').exists()).toBe(true))
    await card.find('[data-test="update-check"]').trigger('click')
    await vi.waitFor(() => expect(card.find('[data-test="update-problem"]').text()).toContain('403'))
  })
})

describe("what's new", () => {
  it('shows highlights with their link, features otherwise, and counts as seen', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('whats_new_all', () => notes)
    ipc.answers.set('whats_new_seen', () => undefined)
    const page = await mountSuspended(WhatsNewPage)
    await vi.waitFor(() => expect(page.findAll('[data-test="release"]')).toHaveLength(2))
    expect(page.find('[data-test="highlight"]').text()).toContain('Updates itself')
    expect(page.find('[data-test="highlight"] a').attributes('href')).toBe('/settings')
    expect(page.findAll('[data-test="features"]')).toHaveLength(1)
    expect(page.text()).toContain('first feature')
    expect(page.text()).not.toContain('updater')
    await vi.waitFor(() => expect(called('whats_new_seen')).toBe(true))
  })

  it('offers itself after an update without blocking anything, and is waved away', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('whats_new_pending', () => notes)
    ipc.answers.set('whats_new_seen', () => undefined)
    const offer = await mountSuspended(WhatsNewOffer)
    await vi.waitFor(() => expect(offer.find('[data-test="whats-new-offer"]').exists()).toBe(true))
    expect(offer.text()).toContain('updated to 0.2.0')
    expect(offer.text()).toContain('2 versions')
    expect(offer.find('[role="dialog"]').exists()).toBe(false)
    await offer.find('[data-test="whats-new-dismiss"]').trigger('click')
    await vi.waitFor(() => expect(called('whats_new_seen')).toBe(true))
    expect(offer.find('[data-test="whats-new-offer"]').exists()).toBe(false)
  })

  it('says nothing after a fresh install', async () => {
    ipc.answers.set('whats_new_pending', () => [])
    const offer = await mountSuspended(WhatsNewOffer)
    await new Promise(r => setTimeout(r, 20))
    expect(offer.find('[data-test="whats-new-offer"]').exists()).toBe(false)
  })
})
