import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import AccountList from '../app/components/AccountList.vue'
import type { AccountView } from '../app/types/generated/AccountView'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

/** Made up at run time: a literal that looks like a password would be reported by secret scanners. */
const madeUp = () => crypto.randomUUID()

const sap: AccountView = {
  id: 'acc_01SAP',
  name: 'SAP account',
  kind: 'sap-id',
  user: 'S0012345678',
  passwordSet: true,
  usedBy: ['sap-notes', 'sap-apihub'],
  updatedAt: '2026-12-16T10:00:00Z',
}

function field(page: Awaited<ReturnType<typeof mountSuspended>>, name: string) {
  return page.find(`[data-test="${name}"] input, input[data-test="${name}"]`)
}

describe('accounts (ADR-0061)', () => {
  it('lists each account with the servers that use it, and refuses to delete one in use', async () => {
    ipc.answers.set('accounts_list', () => [sap, { ...sap, id: 'acc_01FREE', name: 'Spare', usedBy: [] }])
    const page = await mountSuspended(AccountList)
    await vi.waitFor(() => expect(page.findAll('[data-test="account"]')).toHaveLength(2))
    expect(page.text()).toContain('Used by sap-notes, sap-apihub')
    expect(page.text()).toContain('Not used by any server')
    expect(page.find('[data-test="account-delete-acc_01SAP"]').attributes('disabled')).toBeDefined()
    expect(page.find('[data-test="account-delete-acc_01FREE"]').attributes('disabled')).toBeUndefined()
  })

  it('adds an account with its password, and saves a new password once for every server', async () => {
    ipc.invoke.mockClear()
    let listed: AccountView[] = []
    ipc.answers.set('accounts_list', () => listed)
    ipc.answers.set('accounts_create', () => {
      listed = [sap]
      return sap.id
    })
    ipc.answers.set('accounts_update', () => 2)
    const page = await mountSuspended(AccountList)
    await vi.waitFor(() => expect(page.find('[data-test="accounts-none"]').exists()).toBe(true))

    const password = madeUp()
    await page.find('[data-test="account-add"]').trigger('click')
    await field(page, 'account-name').setValue('SAP account')
    await field(page, 'account-user').setValue('S0012345678')
    await field(page, 'account-password').setValue(password)
    await page.find('[data-test="account-form"]').trigger('submit')
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('accounts_create', {
      account: { name: 'SAP account', kind: 'sap-id', user: 'S0012345678', password },
    }))
    await vi.waitFor(() => expect(page.findAll('[data-test="account"]')).toHaveLength(1))
    expect(page.text()).not.toContain(password)

    const next = madeUp()
    await page.find('[data-test="account-edit-acc_01SAP"]').trigger('click')
    expect((field(page, 'account-password').element as HTMLInputElement).value).toBe('')
    await field(page, 'account-password').setValue(next)
    await page.find('[data-test="account-form"]').trigger('submit')
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('accounts_update', {
      id: 'acc_01SAP',
      patch: { name: 'SAP account', user: 'S0012345678', password: next },
    }))
  })
})
