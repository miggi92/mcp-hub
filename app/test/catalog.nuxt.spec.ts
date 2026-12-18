import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import CatalogList from '../app/components/CatalogList.vue'
import CatalogSources from '../app/components/CatalogSources.vue'
import InstallConfirmation from '../app/components/InstallConfirmation.vue'
import EntryPage from '../app/pages/catalog/[source]/[id].vue'
import type { CatalogEntryDetail } from '../app/types/generated/CatalogEntryDetail'
import type { CatalogEntryView } from '../app/types/generated/CatalogEntryView'
import type { InstallPreview } from '../app/types/generated/InstallPreview'
import type { CatalogSourceView } from '../app/types/generated/CatalogSourceView'
import type { RenderedView } from '../app/types/generated/RenderedView'
import type { UpdatePreviewView } from '../app/types/generated/UpdatePreviewView'
import type { UpdateStart } from '../app/types/generated/UpdateStart'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

const sapEntry: CatalogEntryView = {
  sourceId: 'official', id: 'sap-abap-adt', version: '1.0.0', name: 'SAP ABAP (ADT)',
  summary: 'Read ABAP objects.', categories: ['sap'], group: 'sap', trusted: true, installed: 1,
}

const filesEntry: CatalogEntryView = {
  sourceId: 'official', id: 'filesystem', version: '1.0.0', name: 'Filesystem',
  summary: 'Read one directory.', categories: ['local', 'files'], group: 'local', trusted: true, installed: 0,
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
  account: null,
}

const rendered: RenderedView = {
  alias: 'sap-dev',
  command: 'npx',
  args: ['-y', 'mcp-abap-adt'],
  cwd: null,
  url: null,
  bearer: null,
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
      entries: args?.query === 'nothing' ? [] : [sapEntry, filesEntry],
      groups: args?.query === 'nothing' ? [] : ['sap', 'local'],
      skipped: 1,
    }))
    const list = await mountSuspended(CatalogList)
    await vi.waitFor(() => expect(list.findAll('[data-test="catalog-entry"]')).toHaveLength(2))
    // Grouped, in the backend's order, each under its name (ADR-0060).
    expect(list.find('[data-test="catalog-section-sap"]').text()).toContain('SAP ABAP (ADT)')
    expect(list.find('[data-test="catalog-section-local"] h2').text()).toBe('This computer')
    await list.find('[data-test="group-local"]').trigger('click')
    await vi.waitFor(() => expect(list.findAll('[data-test="catalog-entry"]')).toHaveLength(1))
    expect(list.find('[data-test="catalog-section-sap"]').exists()).toBe(false)
    await list.find('[data-test="group-all"]').trigger('click')
    await vi.waitFor(() => expect(list.findAll('[data-test="catalog-entry"]')).toHaveLength(2))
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
      account: null,
    }))
  })

  it('offers an account of the entry\'s kind, and asks for no user or password with it (ADR-0061)', async () => {
    ipc.invoke.mockClear()
    const notes: CatalogEntryDetail = {
      ...detail,
      entry: { ...sapEntry, id: 'sap-notes', name: 'SAP Notes', installed: 0 },
      parameters: [
        { key: 'alias', label: 'Alias', kind: 'alias', required: false, default: 'sap-notes', pattern: null, help: null, placeholder: null, secret: false, options: [] },
        { key: 'username', label: 'SAP user', kind: 'string', required: true, default: null, pattern: null, help: null, placeholder: null, secret: false, options: [] },
        { key: 'password', label: 'Password', kind: 'string', required: true, default: null, pattern: null, help: null, placeholder: null, secret: true, options: [] },
        { key: 'headful', label: 'Show the browser at sign-in', kind: 'boolean', required: false, default: false, pattern: null, help: null, placeholder: null, secret: false, options: [] },
      ],
      lockoutAfterAttempts: null,
      account: { kind: 'sap-id', user: 'username', password: 'password' },
    }
    ipc.answers.set('catalog_entry', () => notes)
    ipc.answers.set('accounts_list', () => [
      { id: 'acc_01OTHER', name: 'GitHub', kind: 'github', user: 'octo', passwordSet: true, usedBy: [], updatedAt: '2026-12-16T10:00:00Z' },
      { id: 'acc_01SAP', name: 'SAP account', kind: 'sap-id', user: 'S0012345678', passwordSet: true, usedBy: ['sap-apihub'], updatedAt: '2026-12-16T10:00:00Z' },
    ])
    ipc.answers.set('catalog_preview', (): InstallPreview => ({ issues: [], freeAlias: null, rendered: { ...rendered, alias: 'sap-notes' } }))
    ipc.answers.set('catalog_instantiate', () => 'srv_01NOTES')

    const page = await mountSuspended(EntryPage, { route: '/catalog/official/sap-notes' })
    await vi.waitFor(() => expect(page.find('[data-test="install-account"]').exists()).toBe(true))
    await vi.waitFor(() => expect(page.find('[data-test="param-password"]').exists()).toBe(false))
    expect(page.find('[data-test="param-username"]').exists()).toBe(false)
    expect(page.find('[data-test="param-headful"]').exists()).toBe(true)

    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="install-confirmation"]')).not.toBeNull())
    document.body.querySelector<HTMLButtonElement>('[data-test="confirm-install"]')!.click()
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('catalog_instantiate', expect.objectContaining({
      entryId: 'sap-notes',
      account: { kind: 'existing', id: 'acc_01SAP' },
    })))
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

  it('updates a server to a newer template: its values prefilled, the stored password kept, the change shown first', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('catalog_entry', () => detail)
    ipc.answers.set('catalog_updates', () => [])
    const start: UpdateStart = {
      update: { serverId: 'srv_01SAP', alias: 'sap-dev', sourceId: 'official', entryId: 'sap-abap-adt', from: '1.0.0', to: '1.1.0' },
      values: { alias: 'sap-dev', systemId: 'DEV', client: '200' },
      kept: ['password'],
    }
    ipc.answers.set('catalog_update_start', () => start)
    ipc.answers.set('catalog_update_preview', (): UpdatePreviewView => ({
      issues: [],
      freeAlias: null,
      rendered: { ...rendered, args: ['-y', 'mcp-abap-adt@2'], templateVersion: '1.1.0' },
      changes: [
        { field: 'args[1]', before: { value: 'mcp-abap-adt', secret: false }, after: { value: 'mcp-abap-adt@2', secret: false } },
        { field: 'env.SAP_PASSWORD', before: { value: null, secret: true }, after: { value: null, secret: true } },
      ],
    }))
    ipc.answers.set('catalog_update_apply', () => null)

    const page = await mountSuspended(EntryPage, { route: '/catalog/official/sap-abap-adt?server=srv_01SAP' })
    await vi.waitFor(() => expect(page.find('[data-test="update-banner"]').exists()).toBe(true))
    expect(page.find('[data-test="update-banner"]').text()).toContain('1.0.0 to 1.1.0')
    expect((page.find('[data-test="param-systemId"] input').element as HTMLInputElement).value).toBe('DEV')
    expect((page.find('[data-test="param-client"] input').element as HTMLInputElement).value).toBe('200')
    expect(page.find('[data-test="param-password"] input').attributes('placeholder')).toBe('Leave empty to keep the stored value')

    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="template-changes"]')).not.toBeNull())
    const changes = document.body.querySelectorAll('[data-test="template-change"]')
    expect(changes).toHaveLength(2)
    expect(changes[0]!.textContent).toContain('mcp-abap-adt@2')
    expect(changes[1]!.textContent).toContain('(secret, from the secret store)')
    expect(ipc.invoke.mock.calls.some(([command]) => command === 'catalog_preview')).toBe(false)
    expect(ipc.invoke.mock.calls.some(([command]) => command === 'catalog_update_apply')).toBe(false)

    // The dialog this page opened: the last one in the document.
    Array.from(document.body.querySelectorAll<HTMLButtonElement>('[data-test="confirm-install"]')).at(-1)!.click()
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('catalog_update_apply', {
      serverId: 'srv_01SAP',
      values: { alias: 'sap-dev', systemId: 'DEV', client: '200', password: '' },
    }))
    expect(ipc.invoke.mock.calls.some(([command]) => command === 'catalog_instantiate')).toBe(false)
  })

  it('shows that a bearer token is sent, by the label of its parameter (ADR-0068)', async () => {
    const remote: RenderedView = {
      ...rendered, alias: 'adt', command: null, args: [], url: 'http://localhost:2234/mcp',
      bearer: 'Token', values: [], failurePatterns: 0, lockoutAfterAttempts: null,
    }
    const page = await mountSuspended(InstallConfirmation, { props: { rendered: remote } })
    const line = page.find('[data-test="rendered-bearer"]').text()
    expect(line).toContain('Authorization')
    expect(line).toContain('Bearer')
    expect(line).toContain('Token')
    const plain = await mountSuspended(InstallConfirmation, { props: { rendered } })
    expect(plain.find('[data-test="rendered-bearer"]').exists()).toBe(false)
  })

  it('lists the sources with their trust and adds one by URL', async () => {
    ipc.invoke.mockClear()
    const official: CatalogSourceView = {
      id: 'official', url: 'https://miggi92.github.io/mcp-hub/catalog/index.json', official: true, trusted: true,
      enabled: true, from: 'bundled', fetchedAt: null, updatedAt: '2026-12-14T00:00:00Z', entries: 2, skipped: 0, problem: null,
    }
    const company: CatalogSourceView = {
      id: 'catalog-example-com', url: 'https://catalog.example.com/index.json', official: false, trusted: false,
      enabled: true, from: 'nothing', fetchedAt: null, updatedAt: null, entries: 0, skipped: 0,
      problem: 'https://catalog.example.com/index.json answered 404 Not Found',
    }
    let sources = [official]
    ipc.answers.set('catalog_sources_list', () => sources)
    ipc.answers.set('catalog_sources_add', () => {
      sources = [official, company]
      return company.id
    })
    const card = await mountSuspended(CatalogSources)
    await vi.waitFor(() => expect(card.findAll('[data-test="catalog-source"]')).toHaveLength(1))
    expect(card.text()).toContain('Built into this version of mcp-hub')
    expect(card.find('[data-test="remove-source-official"]').exists()).toBe(false)

    await card.find('[data-test="source-url"] input, input[data-test="source-url"]').setValue(company.url)
    await card.find('form').trigger('submit')
    await vi.waitFor(() => expect(card.findAll('[data-test="catalog-source"]')).toHaveLength(2))
    expect(ipc.invoke).toHaveBeenCalledWith('catalog_sources_add', { url: company.url })
    expect(card.findAll('[data-test="catalog-source"]')[1]!.text()).toContain('Untrusted source')
    expect(card.find('[data-test="source-problem"]').text()).toContain('404')
    expect(card.find('[data-test="remove-source-catalog-example-com"]').exists()).toBe(true)
  })
})
