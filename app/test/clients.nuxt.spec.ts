import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import { setActivePinia, createPinia } from 'pinia'
import ClientsPage from '../app/pages/clients.vue'
import ImportServers from '../app/components/ImportServers.vue'
import type { ClientPlan } from '../app/types/generated/ClientPlan'
import type { ClientView } from '../app/types/generated/ClientView'
import type { ConnectedClientView } from '../app/types/generated/ConnectedClientView'
import type { ImportCandidate } from '../app/types/generated/ImportCandidate'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

function client(overrides: Partial<ClientView> = {}): ClientView {
  return {
    id: 'claude-code',
    name: 'Claude Code',
    installed: true,
    file: 'C:\\Users\\someone\\.claude.json',
    fileExists: true,
    entry: 'absent',
    entryCommand: null,
    problem: null,
    otherBridges: [],
    servers: 2,
    bridge: 'C:\\app\\mcp-hub-bridge.exe',
    ...overrides,
  }
}

function connected(name: string | null, calls: number): ConnectedClientView {
  return { id: String(calls), name, version: name ? '2.1.0' : null, connectedAt: new Date().toISOString(), calls }
}

describe('clients page', () => {
  it('lists the clients connected now and follows them', async () => {
    setActivePinia(createPinia())
    ipc.answers.set('clients_connected', () => [connected('claude-code', 3)])
    ipc.answers.set('clients_detect', () => [client()])
    const page = await mountSuspended(ClientsPage)

    await vi.waitFor(() => expect(page.findAll('[data-test="connected"]')).toHaveLength(1))
    expect(page.text()).toContain('claude-code')
    expect(page.text()).toContain('3 calls')

    ipc.emit('clients:changed', [connected('claude-code', 3), connected(null, 0)])
    await vi.waitFor(() => expect(page.findAll('[data-test="connected"]')).toHaveLength(2))
    expect(page.text()).toContain('A client that did not give its name')

    ipc.emit('clients:changed', [])
    await vi.waitFor(() => expect(page.find('[data-test="connected-none"]').exists()).toBe(true))
  })

  it('installs only after showing the change, and hands back the fingerprint', async () => {
    setActivePinia(createPinia())
    const plan: ClientPlan = {
      clientId: 'claude-code',
      action: 'install',
      file: 'C:\\Users\\someone\\.claude.json',
      createsFile: false,
      before: null,
      after: '"mcp-hub": {\n  "type": "stdio",\n  "command": "C:\\\\app\\\\mcp-hub-bridge.exe",\n  "args": []\n}',
      otherServers: ['sap-notes'],
      fingerprint: '120-abc',
      changes: true,
    }
    let detected = [client()]
    ipc.answers.set('clients_connected', () => [])
    ipc.answers.set('clients_detect', () => detected)
    ipc.answers.set('clients_plan', () => plan)
    ipc.answers.set('clients_apply', () => {
      detected = [client({ entry: 'current' })]
      return true
    })
    const page = await mountSuspended(ClientsPage)

    await vi.waitFor(() => expect(page.find('[data-test="client-install"]').exists()).toBe(true))
    await page.find('[data-test="client-install"]').trigger('click')
    expect(ipc.invoke).toHaveBeenCalledWith('clients_plan', { clientId: 'claude-code', action: 'install' })
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="config-diff"]')).not.toBeNull())
    expect(document.body.querySelector('[data-test="diff-after"]')!.textContent).toContain('mcp-hub-bridge.exe')
    expect(document.body.querySelector('[data-test="diff-others"]')!.textContent).toContain('sap-notes')
    expect(ipc.invoke).not.toHaveBeenCalledWith('clients_apply', expect.anything())

    ;(document.body.querySelector('[data-test="client-apply"]') as HTMLButtonElement).click()
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('clients_apply', {
      clientId: 'claude-code', action: 'install', expected: '120-abc',
    }))
    await vi.waitFor(() => expect(page.find('[data-test="client-state"]').text()).toBe('mcp-hub set up'))
    expect(page.find('[data-test="client-restart"]').exists()).toBe(true)
  })

  it('says when the bridge is missing and offers no install', async () => {
    setActivePinia(createPinia())
    ipc.answers.set('clients_connected', () => [])
    ipc.answers.set('clients_detect', () => [client({ bridge: null, otherBridges: ['mcp-hub-dev'] })])
    const page = await mountSuspended(ClientsPage)

    await vi.waitFor(() => expect(page.find('[data-test="no-bridge"]').exists()).toBe(true))
    expect(page.find('[data-test="client-install"]').exists()).toBe(false)
    expect(page.find('[data-test="client-twice"]').text()).toContain('mcp-hub-dev')
  })
})

describe('import', () => {
  it('lists entries by name, never values, and imports the picked ones under their aliases', async () => {
    const candidates: ImportCandidate[] = [
      {
        key: 'SAP Notes', alias: 'sap-notes', transport: 'stdio', command: 'npx',
        args: ['-y', 'sap', '--password', '[hidden]'], cwd: null, url: null,
        values: [{ name: 'SAP_HOST', secret: false }, { name: 'SAP_PASSWORD', secret: true }],
        hiddenArgs: true, problem: null,
      },
      {
        key: 'old', alias: 'old', transport: null, command: null, args: [], cwd: null, url: null,
        values: [], hiddenArgs: false, problem: 'SSE servers cannot be imported yet; the form does not take them',
      },
    ]
    ipc.answers.set('clients_detect', () => [client()])
    ipc.answers.set('servers_import_scan', () => candidates)
    ipc.answers.set('servers_import', () => [{ key: 'SAP Notes', id: 'srv-1', problems: [] }])
    const view = await mountSuspended(ImportServers, { props: { from: 'claude-code' } })

    // Coming from a client reads its file at once.
    await vi.waitFor(() => expect(view.find('[data-test="candidate-SAP Notes"]').exists()).toBe(true))
    expect(ipc.invoke).toHaveBeenCalledWith('servers_import_scan', { source: { clientId: 'claude-code', text: null } })
    expect(view.text()).toContain('SAP_PASSWORD')
    expect(view.find('[data-test="candidate-hidden-args"]').exists()).toBe(true)
    expect(view.find('[data-test="candidate-old"] [data-test="candidate-problem"]').text()).toContain('SSE')

    await view.find('[data-test="alias-SAP Notes"] input, input[data-test="alias-SAP Notes"]').setValue('notes')
    await view.find('[data-test="import-run"]').trigger('click')
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('servers_import', {
      source: { clientId: 'claude-code', text: null },
      picks: [{ key: 'SAP Notes', alias: 'notes' }],
    }))
    await vi.waitFor(() => expect(view.find('[data-test="candidate-added"]').exists()).toBe(true))
  })
})
