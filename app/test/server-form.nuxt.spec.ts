import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import ServerForm from '../app/components/ServerForm.vue'
import type { DraftCheck } from '../app/types/generated/DraftCheck'
import type { ServerDraft } from '../app/types/generated/ServerDraft'
import type { ServerForm as Form } from '../app/types/generated/ServerForm'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

/** Made up at run time: a literal that looks like a password would be reported by secret scanners. */
const madeUp = () => crypto.randomUUID()

function field(page: Awaited<ReturnType<typeof mountSuspended>>, name: string) {
  return page.find(`[data-test="${name}"] input, input[data-test="${name}"], [data-test="${name}"] textarea, textarea[data-test="${name}"]`)
}

describe('server form', () => {
  it('checks as the person types, offers a credential to the store, and sends secrets only once', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('servers_check', (args) => {
      const draft = (args as { draft: ServerDraft }).draft
      const check: DraftCheck = { issues: [], credentialLiterals: [] }
      if (draft.alias === 'hub') check.issues.push({ path: 'alias', message: 'this alias is reserved for the hub\'s own tools' })
      for (const v of draft.values) {
        if (v.name === 'API_KEY' && v.value.kind === 'literal') check.credentialLiterals.push('API_KEY')
      }
      return check
    })
    ipc.answers.set('servers_add', () => 'new-id')

    const page = await mountSuspended(ServerForm)
    await field(page, 'alias').setValue('hub')
    await vi.waitFor(() => expect(page.text()).toContain('reserved for the hub'), { timeout: 3000 })
    expect(page.find('[data-test="save"]').attributes('disabled')).toBeDefined()

    await field(page, 'alias').setValue('sap')
    await field(page, 'command').setValue('npx')
    await field(page, 'args').setValue('-y\n@example/server')
    await page.find('[data-test="add-value"]').trigger('click')
    await field(page, 'value-name').setValue('API_KEY')
    const key = madeUp()
    await field(page, 'value-text').setValue(key)

    // A literal named like a credential gets the offer to keep it secret.
    await vi.waitFor(() => expect(page.find('[data-test="credential-advice"]').exists()).toBe(true), { timeout: 3000 })
    await page.find('[data-test="credential-advice"] button').trigger('click')
    await vi.waitFor(() => expect(page.find('[data-test="credential-advice"]').exists()).toBe(false), { timeout: 3000 })
    expect(field(page, 'value-text').attributes('type')).toBe('password')

    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(page.emitted('saved')).toEqual([['new-id']]))
    const [, args] = ipc.invoke.mock.calls.find(([command]) => command === 'servers_add')!
    const draft = (args as { draft: ServerDraft }).draft
    expect(draft.alias).toBe('sap')
    expect(draft.transport).toEqual({ type: 'stdio', command: 'npx', args: ['-y', '@example/server'], cwd: null })
    expect(draft.values).toEqual([{ name: 'API_KEY', value: { kind: 'secret', value: key } }])
    // The typed secret is gone from the page once it was sent.
    await vi.waitFor(() => expect((field(page, 'value-text').element as HTMLInputElement).value).toBe(''))
  })

  it('turns signing in with OAuth on for a remote server, with optional scopes and client ID', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('servers_check', () => ({ issues: [], credentialLiterals: [] }))
    ipc.answers.set('servers_update', () => null)
    const server: Form = {
      id: 'id-far',
      alias: 'far',
      displayName: null,
      description: null,
      enabled: true,
      startPolicy: 'eager',
      transport: { type: 'http', url: 'https://mcp.example.com/mcp', urlMasked: false, auth: { kind: 'none', scopes: [], clientId: null, signedIn: false, tokenSet: false } },
      values: [],
      hint: null,
    }
    const page = await mountSuspended(ServerForm, { props: { server } })
    expect(page.find('[data-test="scopes"]').exists()).toBe(false)
    await page.find('[data-test="oauth"] button, button[data-test="oauth"]').trigger('click')
    await vi.waitFor(() => expect(page.find('[data-test="scopes"]').exists()).toBe(true))
    await field(page, 'scopes').setValue('mcp:tools  offline_access')
    await field(page, 'client-id').setValue(' app-1 ')
    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(ipc.invoke.mock.calls.some(([command]) => command === 'servers_update')).toBe(true))
    const [, args] = ipc.invoke.mock.calls.find(([command]) => command === 'servers_update')!
    const draft = (args as { draft: ServerDraft }).draft
    expect(draft.transport).toEqual({
      type: 'http',
      url: 'https://mcp.example.com/mcp',
      auth: { oauth: true, scopes: ['mcp:tools', 'offline_access'], clientId: 'app-1' },
    })
  })

  it('keeps a bearer token unless a new one is typed (ADR-0068)', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('servers_check', () => ({ issues: [], credentialLiterals: [] }))
    ipc.answers.set('servers_update', () => null)
    const server: Form = {
      id: 'id-adt',
      alias: 'adt',
      displayName: null,
      description: null,
      enabled: true,
      startPolicy: 'lazy',
      transport: { type: 'http', url: 'http://localhost:2234/mcp', urlMasked: false, auth: { kind: 'bearer', scopes: [], clientId: null, signedIn: false, tokenSet: true } },
      values: [],
      hint: null,
    }
    const sent = async (page: Awaited<ReturnType<typeof mountSuspended>>) => {
      ipc.invoke.mockClear()
      await page.find('form').trigger('submit')
      await vi.waitFor(() => expect(ipc.invoke.mock.calls.some(([command]) => command === 'servers_update')).toBe(true))
      const [, args] = ipc.invoke.mock.calls.find(([command]) => command === 'servers_update')!
      return (args as { draft: ServerDraft }).draft
    }

    const page = await mountSuspended(ServerForm, { props: { server } })
    expect(page.find('[data-test="bearer-state"]').text()).toContain('set')
    expect(page.find('[data-test="bearer-token"]').exists()).toBe(false)
    const kept = await sent(page)
    expect(kept.bearer).toEqual({ kind: 'keep' })
    expect(kept.transport).toEqual({ type: 'http', url: 'http://localhost:2234/mcp', auth: null })

    await page.find('[data-test="bearer-replace"]').trigger('click')
    const token = madeUp()
    await field(page, 'bearer-token').setValue(token)
    expect(field(page, 'bearer-token').attributes('type')).toBe('password')
    expect((await sent(page)).bearer).toEqual({ kind: 'secret', value: token })
  })

  it('keeps what it was never shown, and warns before an alias changes', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('servers_check', () => ({ issues: [], credentialLiterals: [] }))
    ipc.answers.set('servers_update', () => null)
    const server: Form = {
      id: 'id-sap',
      alias: 'sap',
      displayName: null,
      description: null,
      enabled: true,
      startPolicy: 'eager',
      transport: { type: 'stdio', command: 'node', args: ['server.js', '--token=•••'], argsMasked: true, cwd: null },
      values: [
        { name: 'SAP_PASSWORD', literal: null, secret: true, set: true, credential: false, account: null },
        { name: 'API_KEY', literal: null, secret: false, set: true, credential: true, account: null },
        { name: 'SAP_HOST', literal: 'sap.example.com', secret: false, set: true, credential: false, account: null },
      ],
      hint: null,
    }

    const page = await mountSuspended(ServerForm, { props: { server } })
    expect(page.text()).toContain('secret, set')
    expect(page.text()).not.toContain('•••')
    expect(field(page, 'args').attributes('disabled')).toBeDefined()

    await field(page, 'alias').setValue('sap-dev')
    expect(page.find('[data-test="alias-warning"]').exists()).toBe(true)
    const rows = page.findAll('[data-test="value-row"]')
    await rows[1]!.find('[data-test="to-secret"]').trigger('click')

    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(page.emitted('saved')).toEqual([['id-sap']]))
    const [, args] = ipc.invoke.mock.calls.find(([command]) => command === 'servers_update')!
    const draft = (args as { id: string, draft: ServerDraft }).draft
    expect(draft.transport).toEqual({ type: 'stdio', command: 'node', args: null, cwd: null })
    expect(draft.values).toEqual([
      { name: 'SAP_PASSWORD', value: { kind: 'keep' } },
      { name: 'API_KEY', value: { kind: 'toSecret' } },
      { name: 'SAP_HOST', value: { kind: 'literal', text: 'sap.example.com' } },
    ])
  })

  it('shows values that come from an account as linked, and keeps them linked (ADR-0061)', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('servers_check', () => ({ issues: [], credentialLiterals: [] }))
    ipc.answers.set('servers_update', () => null)
    ipc.answers.set('accounts_list', () => [
      { id: 'acc_01SAP', name: 'SAP account', kind: 'sap-id', user: 'S0012345678', passwordSet: true, usedBy: ['sap-notes'], updatedAt: '2026-12-16T10:00:00Z' },
    ])
    const server: Form = {
      id: 'id-notes',
      alias: 'sap-notes',
      displayName: null,
      description: null,
      enabled: true,
      startPolicy: 'lazy',
      transport: { type: 'stdio', command: 'npx', args: ['-y', 'sap-note-search-mcp'], argsMasked: false, cwd: null },
      values: [
        { name: 'SAP_USERNAME', literal: 'S0012345678', secret: false, set: true, credential: false, account: 'acc_01SAP' },
        { name: 'SAP_PASSWORD', literal: null, secret: true, set: true, credential: false, account: 'acc_01SAP' },
        { name: 'HEADFUL', literal: 'false', secret: false, set: true, credential: false, account: null },
      ],
      hint: null,
    }

    const page = await mountSuspended(ServerForm, { props: { server } })
    await vi.waitFor(() => expect(page.findAll('[data-test="value-account"]')).toHaveLength(2))
    // A linked password is not a secret of the server's own to replace.
    expect(page.find('[data-test="replace"]').exists()).toBe(false)

    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(page.emitted('saved')).toEqual([['id-notes']]))
    const [, args] = ipc.invoke.mock.calls.find(([command]) => command === 'servers_update')!
    expect((args as { draft: ServerDraft }).draft.values).toEqual([
      { name: 'SAP_USERNAME', value: { kind: 'account', account: 'acc_01SAP', field: 'user' } },
      { name: 'SAP_PASSWORD', value: { kind: 'account', account: 'acc_01SAP', field: 'password' } },
      { name: 'HEADFUL', value: { kind: 'literal', text: 'false' } },
    ])
  })
})
