import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import CatalogList from '../app/components/CatalogList.vue'
import EntryPage from '../app/pages/catalog/[source]/[id].vue'
import type { CatalogEntryDetail } from '../app/types/generated/CatalogEntryDetail'
import type { CatalogEntryView } from '../app/types/generated/CatalogEntryView'
import type { InstallPreview } from '../app/types/generated/InstallPreview'
import type { RenderedView } from '../app/types/generated/RenderedView'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

const sapEntry: CatalogEntryView = {
  sourceId: 'official', id: 'sap-abap-adt', version: '1.0.0', name: 'SAP ABAP (ADT)',
  summary: 'Read ABAP objects.', categories: ['sap'], trusted: true, installed: 1,
}

const detail: CatalogEntryDetail = {
  entry: sapEntry,
  description: 'Reads ABAP objects.\n\nOnce per system.',
  homepage: 'https://github.com/example/mcp-abap-adt',
  license: 'MIT',
  maintainer: 'example',
  requires: [{ name: 'node', minVersion: '20' }],
  parameters: [
    { key: 'alias', label: 'Alias', kind: 'alias', required: false, default: 'sap-${systemId|lower}', pattern: null, help: null, placeholder: null, secret: false, options: [] },
    { key: 'systemId', label: 'System ID', kind: 'string', required: true, default: null, pattern: '[A-Z0-9]{3}', help: null, placeholder: 'DEV', secret: false, options: [] },
    { key: 'client', label: 'Client', kind: 'string', required: true, default: '100', pattern: null, help: null, placeholder: null, secret: false, options: [] },
    { key: 'password', label: 'Password', kind: 'string', required: true, default: null, pattern: null, help: null, placeholder: null, secret: true, options: [] },
  ],
  aliasKey: 'alias',
  multiple: true,
  hint: 'VPN only.',
  lockoutAfterAttempts: 3,
}

const rendered: RenderedView = {
  alias: 'sap-dev',
  command: 'npx',
  args: ['-y', 'mcp-abap-adt'],
  cwd: null,
  url: null,
  values: [
    { name: 'SAP_CLIENT', value: '100', secret: false },
    { name: 'SAP_PASSWORD', value: null, secret: true },
  ],
  probe: 'tls sap-dev.example.com:44300',
  hint: 'VPN only.',
  failurePatterns: 4,
  lockoutAfterAttempts: 3,
  startPolicy: 'lazy',
  callTimeoutMs: 180000,
  sourceId: 'official',
  trusted: true,
  templateId: 'sap-abap-adt',
  templateVersion: '1.0.0',
}

function type(page: Awaited<ReturnType<typeof mountSuspended>>, key: string, value: string) {
  const input = page.find(`[data-test="param-${key}"] input`)
  return input.setValue(value)
}

describe('catalog', () => {
  it('lists entries with their trust and searches them', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('catalog_entries', args => ({
      entries: args?.query === 'nothing' ? [] : [sapEntry],
      skipped: 1,
    }))
    const list = await mountSuspended(CatalogList)
    await vi.waitFor(() => expect(list.findAll('[data-test="catalog-entry"]')).toHaveLength(1))
    expect(list.text()).toContain('Official')
    expect(list.text()).toContain('Installed once')
    expect(list.find('[data-test="catalog-skipped"]').text()).toContain('1 catalog entry needs a newer mcp-hub')
    await list.find('[data-test="catalog-search"] input, input[data-test="catalog-search"]').setValue('nothing')
    await vi.waitFor(() => expect(list.findAll('[data-test="catalog-entry"]')).toHaveLength(0))
  })

  it('shows the hub\'s problems by field, then exactly what runs, and installs only after the confirmation', async () => {
    ipc.invoke.mockClear()
    const password = crypto.randomUUID()
    ipc.answers.set('catalog_entry', () => detail)
    let previews = 0
    ipc.answers.set('catalog_preview', (): InstallPreview => {
      previews += 1
      return previews === 1
        ? { issues: [{ path: 'systemId', message: 'does not match [A-Z0-9]{3}' }], freeAlias: null, rendered: null }
        : { issues: [], freeAlias: null, rendered }
    })
    ipc.answers.set('catalog_instantiate', () => 'srv_01NEW')

    const page = await mountSuspended(EntryPage, { route: '/catalog/official/sap-abap-adt' })
    await vi.waitFor(() => expect(page.find('[data-test="catalog-description"]').text()).toContain('Once per system'))
    expect(page.text()).toContain('locks the user after 3 wrong logins')
    // The alias's default is a hint, the client's a value.
    expect(page.find('[data-test="param-alias"] input').attributes('placeholder')).toBe('sap-${systemId|lower}')
    expect((page.find('[data-test="param-client"] input').element as HTMLInputElement).value).toBe('100')
    expect(page.find('[data-test="param-password"] input').attributes('type')).toBe('password')

    await type(page, 'systemId', 'dev')
    await type(page, 'password', password)
    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(page.find('[data-test="param-systemId"]').text()).toContain('does not match'))
    expect(document.body.querySelector('[data-test="install-confirmation"]')).toBeNull()

    await type(page, 'systemId', 'DEV')
    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="install-confirmation"]')).not.toBeNull())
    const shown = document.body.querySelector('[data-test="install-confirmation"]')!.textContent!
    expect(shown).toContain('mcp-abap-adt')
    expect(shown).toContain('tls sap-dev.example.com:44300')
    expect(shown).toContain('(secret, from the secret store)')
    expect(shown).not.toContain(password)
    expect(ipc.invoke.mock.calls.some(([command]) => command === 'catalog_instantiate')).toBe(false)

    document.body.querySelector<HTMLButtonElement>('[data-test="confirm-install"]')!.click()
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('catalog_instantiate', {
      sourceId: 'official',
      entryId: 'sap-abap-adt',
      values: { alias: '', systemId: 'DEV', client: '100', password },
    }))
  })

  it('offers the next free alias when the alias is taken', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('catalog_entry', () => detail)
    ipc.answers.set('catalog_preview', (args): InstallPreview => {
      const values = args?.values as Record<string, unknown>
      return values.alias === 'sap-dev-2'
        ? { issues: [], freeAlias: null, rendered: { ...rendered, alias: 'sap-dev-2' } }
        : { issues: [{ path: 'alias', message: 'sap-dev is taken; sap-dev-2 is free' }], freeAlias: 'sap-dev-2', rendered: null }
    })
    const page = await mountSuspended(EntryPage, { route: '/catalog/official/sap-abap-adt' })
    await vi.waitFor(() => expect(page.find('[data-test="param-systemId"]').exists()).toBe(true))
    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(page.find('[data-test="free-alias"]').exists()).toBe(true))
    await page.find('[data-test="use-free-alias"]').trigger('click')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="install-confirmation"]')?.textContent).toContain('sap-dev-2'))
  })
})
