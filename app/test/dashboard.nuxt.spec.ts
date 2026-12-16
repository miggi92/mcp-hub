import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import Dashboard from '../app/pages/index.vue'
import ServerStateBadge from '../app/components/ServerStateBadge.vue'
import type { ServerStatus } from '../app/types/generated/ServerStatus'
import type { ServerSummary } from '../app/types/generated/ServerSummary'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

function server(alias: string, status: ServerStatus, more: Partial<ServerSummary> = {}): ServerSummary {
  return {
    id: `id-${alias}`,
    alias,
    displayName: null,
    description: null,
    enabled: true,
    startPolicy: 'eager',
    transport: 'stdio',
    target: 'node.exe',
    status,
    statusSince: new Date().toISOString(),
    counts: status === 'ready' ? { tools: 4, resources: 0, resourceTemplates: 0, prompts: 0 } : null,
    consecutiveFailures: 0,
    nextRetryAt: null,
    lastError: null,
    login: null,
    probe: null,
    recentStderr: [],
    signingIn: false,
    ...more,
  }
}

describe('dashboard', () => {
  it('shows every server, follows their events, and acts on them', async () => {
    const blocked = server('sap-notes', 'authBlocked', {
      login: { failedAttempts: 1, blockedSince: new Date().toISOString(), reason: 'HTTP 401', accountLocksAfter: 5 },
      recentStderr: ['login refused'],
    })
    ipc.answers.set('servers_list', () => [server('sap-apihub', 'ready'), blocked])
    ipc.answers.set('hub_runtime_info', () => ({
      version: '0.1.0', state: 'degraded', endpoint: 'pipe', servers: 2, serving: 1,
      needsAttention: 1, clients: 0, configIssue: null, problem: null,
    }))
    ipc.answers.set('servers_clear_auth_block', () => null)

    const page = await mountSuspended(Dashboard)
    await vi.waitFor(() => expect(page.findAll('[data-test="server-card"]')).toHaveLength(2))
    expect(page.text()).toContain('4 tools')
    // The logo is decoration: screen readers hear only the heading.
    expect(page.find('h1 [data-test="logo"]').attributes('aria-hidden')).toBe('true')

    // A blocked server says why, what the target system allows, and offers
    // trying again only as spending an attempt.
    const notice = page.find('[data-test="auth-block"]')
    expect(notice.text()).toContain('Stopped after 1 failed login')
    expect(notice.text()).toContain('locks the account after 5 failed attempts')
    expect(notice.find('[data-test="fix-login"]').attributes('href')).toBe('/servers/id-sap-notes/edit')
    expect(notice.text()).toContain('spends one attempt')
    await page.find('[data-test="try-again"]').trigger('click')
    expect(ipc.invoke).toHaveBeenCalledWith('servers_clear_auth_block', { id: 'id-sap-notes' })

    // Events keep it current; nothing is read again.
    ipc.emit('server:state', server('sap-notes', 'ready'))
    await vi.waitFor(() => expect(page.find('[data-test="auth-block"]').exists()).toBe(false))
    ipc.emit('server:removed', { id: 'id-sap-apihub' })
    await vi.waitFor(() => expect(page.findAll('[data-test="server-card"]')).toHaveLength(1))
    expect(ipc.invoke.mock.calls.filter(([command]) => command === 'servers_list')).toHaveLength(1)

    // A failed server shows its error and stderr verbatim, under a reading.
    ipc.emit('server:state', server('broken', 'failed', {
      consecutiveFailures: 5,
      lastError: { message: 'spawn ENOENT: npx', at: new Date().toISOString() },
      recentStderr: ['npm ERR! 404 Not Found'],
    }))
    await vi.waitFor(() => expect(page.find('[data-test="failure"]').exists()).toBe(true))
    const failure = page.find('[data-test="failure"]').text()
    expect(failure).toContain('not retried any more')
    expect(failure).toContain('spawn ENOENT: npx')
    expect(failure).toContain('npm ERR! 404 Not Found')
  })

  it('signs a server in with OAuth and shows the address to copy while it waits', async () => {
    ipc.invoke.mockClear()
    const waiting = server('remote', 'needsAuth', {
      transport: 'http',
      target: 'https://mcp.example.com/mcp',
      lastError: { message: 'This server signs in with OAuth, and nobody has signed in yet', at: new Date().toISOString() },
    })
    ipc.answers.set('servers_list', () => [waiting])
    ipc.answers.set('hub_runtime_info', () => ({
      version: '0.1.0', state: 'degraded', endpoint: 'pipe', servers: 1, serving: 0,
      needsAttention: 1, clients: 0, configIssue: null, problem: null,
    }))
    const address = 'https://as.example.com/authorize?state=s1'
    ipc.answers.set('servers_sign_in', () => ({ authUrl: address, opened: false }))
    ipc.answers.set('servers_sign_in_cancel', () => true)

    const page = await mountSuspended(Dashboard)
    // The store already follows the hub (the test before): the server arrives as an event.
    ipc.emit('server:state', waiting)
    await vi.waitFor(() => expect(page.find('[data-test="sign-in-notice"]').exists()).toBe(true))
    expect(page.find('[data-test="sign-in-reason"]').text()).toContain('nobody has signed in yet')
    await page.find('[data-test="sign-in"]').trigger('click')
    expect(ipc.invoke).toHaveBeenCalledWith('servers_sign_in', { id: 'id-remote' })

    // The hub says a sign-in is under way: the address, to copy, and a way out.
    ipc.emit('server:state', { ...waiting, signingIn: true })
    await vi.waitFor(() => expect(page.find('[data-test="sign-in-address"]').exists()).toBe(true))
    expect(page.find('[data-test="sign-in-address"]').text()).toBe(address)
    expect(page.find('[data-test="sign-in-notice"]').text()).toContain('No browser could be opened')
    await page.find('[data-test="sign-in-cancel"]').trigger('click')
    expect(ipc.invoke).toHaveBeenCalledWith('servers_sign_in_cancel', { id: 'id-remote' })

    // Signed in: the server starts, and the notice goes.
    ipc.emit('server:state', server('remote', 'ready', { transport: 'http' }))
    await vi.waitFor(() => expect(page.find('[data-test="sign-in-notice"]').exists()).toBe(false))
  })

  it('gives every state a label of its own', async () => {
    const states: ServerStatus[] = [
      'disabled', 'stopped', 'probing', 'unreachable', 'starting', 'ready', 'degraded',
      'failed', 'needsAuth', 'authBlocked', 'needsUnlock', 'stopping',
    ]
    const labels = new Set<string>()
    for (const status of states) {
      const badge = await mountSuspended(ServerStateBadge, { props: { status } })
      const label = badge.text()
      expect(label).not.toContain('server.state')
      labels.add(label)
    }
    expect(labels.size).toBe(states.length)
  })
})
