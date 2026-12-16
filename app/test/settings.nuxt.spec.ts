import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import Settings from '../app/pages/settings.vue'
import type { SettingsView } from '../app/types/generated/SettingsView'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

const view: SettingsView = {
  secretBackend: 'keychain',
  defaultCallTimeoutMs: 120000,
  probeTimeoutMs: 3000,
  reprobeIntervalSeconds: 60,
  defaultCaptureLevel: 'summary',
  notifications: { updateAvailable: true, loginBlocked: true, signInNeeded: true },
  waitsForRestart: false,
}

describe('settings', () => {
  it('says what waits for a restart, and moves the secrets with a new vault password typed twice', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('settings_get', () => view)
    ipc.answers.set('settings_set', () => ({ ...view, defaultCallTimeoutMs: 30000, waitsForRestart: true }))
    ipc.answers.set('secrets_status', () => ({
      backend: 'keychain', state: 'unlocked', vaultExists: false, vaultPath: 'C:/mcp-hub/secrets.vault',
    }))
    ipc.answers.set('secrets_migrate', () => ({ moved: 3, backend: 'fileVault' }))

    const page = await mountSuspended(Settings)
    await vi.waitFor(() => expect(page.find('[data-test="backend"]').text()).toContain('the OS keychain'))
    expect(page.find('[data-test="waits-for-restart"]').exists()).toBe(false)

    // A number field takes its value when it loses focus.
    const timeout = page.find('[data-test="call-timeout"] input, input[data-test="call-timeout"]')
    await timeout.setValue('30')
    await timeout.trigger('blur')
    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(page.find('[data-test="waits-for-restart"]').exists()).toBe(true))
    expect(ipc.invoke).toHaveBeenCalledWith('settings_set', {
      patch: { defaultCallTimeoutMs: 30000, probeTimeoutMs: 3000, reprobeIntervalSeconds: 60, defaultCaptureLevel: 'summary' },
    })

    await page.find('[data-test="move-secrets"]').trigger('click')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="move-password"] input, input[data-test="move-password"]')).not.toBeNull())
    expect(document.body.textContent).toContain('There is no vault yet')
    const inputs = document.body.querySelectorAll<HTMLInputElement>('input[type="password"]')
    const typed = crypto.randomUUID()
    inputs[0]!.value = typed
    inputs[0]!.dispatchEvent(new Event('input'))
    inputs[1]!.value = `${typed}-other`
    inputs[1]!.dispatchEvent(new Event('input'))
    inputs[0]!.form!.dispatchEvent(new Event('submit'))
    await vi.waitFor(() => expect(document.body.textContent).toContain('do not match'))
    expect(ipc.invoke.mock.calls.some(([command]) => command === 'secrets_migrate')).toBe(false)

    inputs[0]!.value = typed
    inputs[0]!.dispatchEvent(new Event('input'))
    inputs[1]!.value = typed
    inputs[1]!.dispatchEvent(new Event('input'))
    inputs[0]!.form!.dispatchEvent(new Event('submit'))
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('secrets_migrate', { target: 'fileVault', password: typed }))
  })

  it('turns one kind of notification off at once, keeping the others', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('settings_get', () => view)
    ipc.answers.set('settings_set', () => ({ ...view, notifications: { ...view.notifications, updateAvailable: false } }))
    ipc.answers.set('secrets_status', () => ({
      backend: 'keychain', state: 'unlocked', vaultExists: false, vaultPath: null,
    }))

    const page = await mountSuspended(Settings)
    const update = () => page.find('[data-test="notify-updateAvailable"] button[role="switch"], button[data-test="notify-updateAvailable"]')
    await vi.waitFor(() => expect(update().exists()).toBe(true))
    expect(update().attributes('aria-checked')).toBe('true')

    await update().trigger('click')
    await vi.waitFor(() => expect(update().attributes('aria-checked')).toBe('false'))
    expect(ipc.invoke).toHaveBeenCalledWith('settings_set', { patch: { notifications: { updateAvailable: false } } })
    const blocked = page.find('[data-test="notify-loginBlocked"] button[role="switch"], button[data-test="notify-loginBlocked"]')
    expect(blocked.attributes('aria-checked')).toBe('true')
  })
})
