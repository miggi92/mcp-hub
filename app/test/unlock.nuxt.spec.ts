import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import UnlockDialog from '../app/components/UnlockDialog.vue'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

describe('unlock dialog', () => {
  it('says plainly when the password is wrong, and keeps it nowhere', async () => {
    ipc.answers.set('secrets_status', () => ({
      backend: 'fileVault', state: 'locked', vaultExists: true, vaultPath: 'C:/vault.json',
    }))
    ipc.answers.set('secrets_unlock', () => {
      throw { code: 'wrongPassword', message: 'that is not the vault\'s master password', detail: null }
    })

    await mountSuspended(UnlockDialog)
    useUnlockDialog().show()
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="password"] input, input[type="password"]')).not.toBeNull())

    // Made up at run time: a literal that looks like a password would be
    // reported by secret scanners.
    const typed = crypto.randomUUID()
    const input = document.body.querySelector<HTMLInputElement>('input[type="password"]')!
    input.value = typed
    input.dispatchEvent(new Event('input'))
    input.form!.dispatchEvent(new Event('submit'))

    await vi.waitFor(() => expect(document.body.textContent).toContain('That is not the vault\'s master password.'))
    expect(ipc.invoke).toHaveBeenCalledWith('secrets_unlock', { password: typed })
    expect(input.value).toBe('')
  })
})
