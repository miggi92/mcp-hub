import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import IndexPage from '../app/pages/index.vue'

// vi.hoisted and vi.mock are lifted above the imports by Vitest's transform,
// so the mock is in place before index.vue pulls in @tauri-apps/api/core.
const invoke = vi.hoisted(() => vi.fn())
vi.mock('@tauri-apps/api/core', () => ({ invoke }))

describe('index page', () => {
  it('shows what the backend reported', async () => {
    invoke.mockResolvedValueOnce({ version: '0.1.0', milestone: 'M0', ready: false })

    const page = await mountSuspended(IndexPage)

    expect(invoke).toHaveBeenCalledWith('hub_runtime_info')
    await vi.waitFor(() => {
      expect(page.text()).toContain('0.1.0')
    })
    expect(page.text()).toContain('M0')
    // The hub is not ready in M0 and the UI must not suggest otherwise.
    expect(page.text()).toContain('not yet')
  })

  it('shows a failed IPC call verbatim instead of swallowing it', async () => {
    // FRONTEND.md: errors are never swallowed, and the original message is kept.
    invoke.mockRejectedValueOnce(new Error('ipc channel closed'))

    const page = await mountSuspended(IndexPage)

    await vi.waitFor(() => {
      expect(page.text()).toContain('ipc channel closed')
    })
  })
})
