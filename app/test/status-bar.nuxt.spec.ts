import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import HubStatusBar from '../app/components/HubStatusBar.vue'
import type { HubInfo } from '../app/types/generated/HubInfo'

// vi.hoisted and vi.mock are lifted above the imports by Vitest's transform,
// so the mocks are in place before the component pulls in @tauri-apps/api.
const { invoke, listen, handlers } = vi.hoisted(() => {
  const handlers = new Map<string, (event: { payload: unknown }) => void>()
  return {
    handlers,
    invoke: vi.fn(),
    listen: vi.fn(async (name: string, handler: (event: { payload: unknown }) => void) => {
      handlers.set(name, handler)
      return () => {}
    }),
  }
})
vi.mock('@tauri-apps/api/core', () => ({ invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen }))

const ready: HubInfo = {
  version: '0.1.0',
  state: 'ready',
  endpoint: '\\\\.\\pipe\\mcp-hub-test',
  servers: 3,
  serving: 2,
  needsAttention: 0,
  clients: 1,
  configIssue: null,
  problem: null,
}

describe('status bar', () => {
  it('shows what the hub reported, and follows its events', async () => {
    invoke.mockResolvedValueOnce(ready)
    const bar = await mountSuspended(HubStatusBar)

    expect(invoke).toHaveBeenCalledWith('hub_runtime_info')
    expect(listen).toHaveBeenCalledWith('hub:status', expect.any(Function))
    await vi.waitFor(() => expect(bar.text()).toContain('Ready'))
    expect(bar.text()).toContain('2 of 3 servers serving')
    expect(bar.text()).toContain('mcp-hub-test')
    expect(bar.find('[data-test="status-clients"]').text()).toBe('1 client connected')

    handlers.get('hub:status')!({ payload: { ...ready, state: 'degraded', serving: 1, needsAttention: 1 } })
    await vi.waitFor(() => expect(bar.text()).toContain('Needs attention'))
    expect(bar.text()).toContain('1 server needs you')
  })

  it('says why the hub is not running, verbatim', async () => {
    invoke.mockResolvedValueOnce({
      ...ready,
      state: 'stopped',
      endpoint: null,
      problem: 'another mcp-hub is already serving \\\\.\\pipe\\mcp-hub; quit it first',
    })
    const bar = await mountSuspended(HubStatusBar)

    await vi.waitFor(() => expect(bar.text()).toContain('Stopped'))
    expect(bar.text()).toContain('another mcp-hub is already serving')
  })

  it('shows a failed IPC call verbatim instead of swallowing it', async () => {
    invoke.mockRejectedValueOnce(new Error('ipc channel closed'))
    const bar = await mountSuspended(HubStatusBar)

    await vi.waitFor(() => expect(bar.text()).toContain('ipc channel closed'))
  })
})
