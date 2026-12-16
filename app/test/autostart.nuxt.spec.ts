import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import { setActivePinia, createPinia } from 'pinia'
import AutostartOffer from '../app/components/AutostartOffer.vue'
import Settings from '../app/pages/settings.vue'
import type { AutostartStatus } from '../app/types/generated/AutostartStatus'
import type { ConnectedClientView } from '../app/types/generated/ConnectedClientView'
import type { DiagnosticsSection } from '../app/types/generated/DiagnosticsSection'
import type { SettingsView } from '../app/types/generated/SettingsView'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

function connected(name: string | null): ConnectedClientView {
  return { id: name ?? 'anonymous', name, version: null, connectedAt: new Date().toISOString(), calls: 0 }
}

const offerButton = () => document.body.querySelector<HTMLButtonElement>('[data-test="autostart-yes"]')

describe('autostart', () => {
  it('is offered once a client that gave its name connects, and the answer is sent', async () => {
    setActivePinia(createPinia())
    ipc.invoke.mockClear()
    let status: AutostartStatus = { available: true, offered: false, enabled: false }
    ipc.answers.set('autostart_status', () => status)
    ipc.answers.set('clients_connected', () => [connected(null)])
    ipc.answers.set('autostart_answer', (args) => {
      status = { available: true, offered: true, enabled: args?.enable === true }
      return status
    })

    await mountSuspended(AutostartOffer)
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('clients_connected', undefined))
    // A client without a name is no reason to ask.
    expect(offerButton()).toBeNull()

    ipc.emit('clients:changed', [connected('Claude Code')])
    await vi.waitFor(() => expect(offerButton()).not.toBeNull())
    expect(document.body.textContent).toContain('Claude Code uses mcp-hub now')
    offerButton()!.click()
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('autostart_answer', { enable: true }))
    await vi.waitFor(() => expect(offerButton()).toBeNull())
    expect(ipc.invoke.mock.calls.filter(([command]) => command === 'autostart_answer')).toHaveLength(1)
  })

  it('is never offered by a development build, or a second time', async () => {
    for (const status of [
      { available: false, offered: false, enabled: false },
      { available: true, offered: true, enabled: false },
    ]) {
      setActivePinia(createPinia())
      ipc.invoke.mockClear()
      ipc.answers.set('autostart_status', () => status)
      ipc.answers.set('clients_connected', () => [connected('Claude Code')])
      await mountSuspended(AutostartOffer)
      await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('autostart_status', undefined))
      await new Promise(resolve => setTimeout(resolve, 20))
      expect(ipc.invoke.mock.calls.some(([command]) => command === 'clients_connected')).toBe(false)
      expect(offerButton()).toBeNull()
    }
  })
})

describe('settings: starting and diagnostics', () => {
  const view: SettingsView = {
    secretBackend: 'keychain',
    defaultCallTimeoutMs: 120000,
    probeTimeoutMs: 3000,
    reprobeIntervalSeconds: 60,
    defaultCaptureLevel: 'summary',
    notifications: { updateAvailable: true, loginBlocked: true, signInNeeded: true },
    waitsForRestart: false,
  }

  it('turns autostart off in a development build, and shows the manifest before saving', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('settings_get', () => view)
    ipc.answers.set('secrets_status', () => ({ backend: 'keychain', state: 'unlocked', vaultExists: false, vaultPath: null }))
    ipc.answers.set('autostart_status', () => ({ available: false, offered: false, enabled: false }))
    ipc.answers.set('diagnostics_manifest', (args): DiagnosticsSection[] => [
      { name: 'config', contains: 'config.json, redacted' },
      { name: 'calls', contains: args?.includePayloads ? 'with payloads' : 'rows only' },
    ])
    ipc.answers.set('diagnostics_save', () => 'C:/tmp/mcp-hub-diagnostics.json')

    const page = await mountSuspended(Settings)
    await vi.waitFor(() => expect(page.find('[data-test="manifest"]').text()).toContain('rows only'))
    expect(page.text()).toContain('A development build does not start at login')
    expect(page.find('[data-test="autostart"] button, button[data-test="autostart"]').attributes('disabled')).toBeDefined()

    await page.find('[data-test="include-payloads"] button, button[data-test="include-payloads"]').trigger('click')
    await vi.waitFor(() => expect(page.find('[data-test="manifest"]').text()).toContain('with payloads'))
    await page.find('[data-test="save-diagnostics"]').trigger('click')
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('diagnostics_save', { includePayloads: true }))
  })
})
