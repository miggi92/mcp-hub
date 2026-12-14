import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import Calls from '../app/pages/calls.vue'
import CallLog from '../app/components/CallLog.vue'
import type { CallDetail } from '../app/types/generated/CallDetail'
import type { CallLogStatus } from '../app/types/generated/CallLogStatus'
import type { CallRow } from '../app/types/generated/CallRow'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

function row(id: string, more: Partial<CallRow> = {}): CallRow {
  return {
    id,
    serverId: 'srv-sap',
    alias: 'sap',
    origin: { kind: 'client', clientName: 'claude-code' },
    kind: 'toolCall',
    method: 'tools/call',
    target: 'sap_GetTable',
    originalTarget: 'GetTable',
    startedAt: new Date().toISOString(),
    durationMs: 42,
    outcome: 'ok',
    requestBytes: 120,
    responseBytes: 4096,
    error: null,
    pinned: false,
    restored: false,
    ...more,
  }
}

const summary: CallLogStatus = {
  entries: 2, maxEntries: null, bytes: 2048, maxBytes: 67108864, pinned: 0, maxPinned: null,
  defaultLevel: 'summary', serverLevel: null, level: 'summary', disk: null,
}

describe('call log', () => {
  it('lists calls live, says that payloads are not recorded, and shows what was kept of one', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('servers_list', () => [])
    ipc.answers.set('calls_status', () => summary)
    ipc.answers.set('calls_list', () => [row('01A'), row('01B', { outcome: 'toolError', target: 'sap_Fail' })])
    ipc.answers.set('calls_set_capture_level', () => ({ ...summary, defaultLevel: 'full', level: 'full' }))
    const masked: CallDetail = {
      row: row('01C', { target: 'sap_Read' }),
      request: { json: { name: 'Read', arguments: { password: '[redacted]' } }, truncatedBytes: 0, redactions: 1 },
      response: { json: '{"content":[{"type":"text","text":"aaaa', truncatedBytes: 900, redactions: 0 },
      frames: [{ outgoing: true, at: new Date().toISOString(), method: 'tools/call', bytes: 80, message: { json: { id: 3 }, truncatedBytes: 0, redactions: 0 } }],
      droppedFrames: 2,
      curl: 'curl -X POST \'https://mcp.example.com/mcp\'',
    }
    ipc.answers.set('calls_get', () => masked)

    const page = await mountSuspended(Calls)
    await vi.waitFor(() => expect(page.findAll('[data-test="call-row"]')).toHaveLength(2))
    // Newest first; a tool error is not a failed round trip.
    expect(page.findAll('[data-test="call-row"]')[0]!.text()).toContain('Tool error')
    // At summary it says so, and offers the switch.
    expect(page.find('[data-test="payloads-not-recorded"]').text()).toContain('not being recorded')
    expect(page.find('[data-test="call-usage"]').text()).toContain('2 calls held')

    // A call starts and ends while the page is open.
    ipc.emit('call:started', row('01C', { target: 'sap_Read', outcome: 'inFlight', durationMs: null }))
    await vi.waitFor(() => expect(page.findAll('[data-test="call-row"]')).toHaveLength(3))
    expect(page.findAll('[data-test="call-row"]')[0]!.text()).toContain('Running')
    ipc.emit('call:finished', row('01C', { target: 'sap_Read' }))
    await vi.waitFor(() => expect(page.findAll('[data-test="call-row"]')[0]!.text()).toContain('OK'))
    expect(page.findAll('[data-test="call-row"]')).toHaveLength(3)

    // Filtering is by the words shown.
    await page.find('[data-test="call-search"] input, input[data-test="call-search"]').setValue('fail')
    await vi.waitFor(() => expect(page.findAll('[data-test="call-row"]')).toHaveLength(1))
    await page.find('[data-test="call-search"] input, input[data-test="call-search"]').setValue('')

    // The detail: masked and cut values are said, never silent.
    await vi.waitFor(() => expect(page.findAll('[data-test="call-row"]')).toHaveLength(3))
    await page.findAll('[data-test="call-row"]')[0]!.trigger('click')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="call-detail"] [data-test="request"]')).not.toBeNull())
    const detail = document.body.querySelector('[data-test="call-detail"]')!
    expect(detail.querySelector('[data-test="redactions"]')!.textContent).toContain('1 value masked')
    expect(detail.querySelector('[data-test="response"] [data-test="truncated"]')!.textContent).toContain('900 B not kept')
    expect(detail.textContent).toContain('cut here')
    expect(detail.querySelector('[data-test="dropped-frames"]')!.textContent).toContain('2 more frames')
    expect(detail.querySelector('[data-test="copy-curl"]')).not.toBeNull()
    expect(ipc.invoke).toHaveBeenCalledWith('calls_get', { callId: '01C' })

    // Turning content on is one step, and applies to the default.
    const action = [...page.find('[data-test="payloads-not-recorded"]').findAll('button')]
      .find(b => b.text().includes('Record arguments'))!
    await action.trigger('click')
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('calls_set_capture_level', { serverId: null, level: 'full' }))
    await vi.waitFor(() => expect(page.find('[data-test="payloads-not-recorded"]').exists()).toBe(false))
  })

  it('exports without payloads unless they are ticked', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('servers_list', () => [])
    ipc.answers.set('calls_status', () => summary)
    ipc.answers.set('calls_list', () => [row('01A')])
    ipc.answers.set('calls_export', () => 'C:/exports/calls.json')

    const page = await mountSuspended(Calls)
    await vi.waitFor(() => expect(page.find('[data-test="export"]').exists()).toBe(true))
    await page.find('[data-test="export"]').trigger('click')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="confirm-export"]')).not.toBeNull())
    expect(document.body.textContent).toContain('customer data')
    ;(document.body.querySelector('[data-test="confirm-export"]') as HTMLButtonElement).click()
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('calls_export', {
      query: { serverId: null, after: null, limit: null },
      includePayloads: false,
    }))
  })

  it('writes one server\'s calls to disk after a warning, and asks what happens to the files when it stops', async () => {
    ipc.invoke.mockClear()
    const disk = { writing: false, dir: 'C:/Users/someone/AppData/Local/mcp-hub/call-log', retentionDays: 7, maxBytes: 52428800, bytes: 0 }
    const status: CallLogStatus = { ...summary, maxEntries: 1000, maxPinned: 20, level: 'full', disk }
    ipc.answers.set('servers_list', () => [])
    ipc.answers.set('calls_status', () => status)
    ipc.answers.set('calls_stream', () => [])
    ipc.answers.set('calls_list', () => [row('01A', { restored: true }), row('01B')])
    ipc.answers.set('calls_set_persistence', args => ({
      ...status,
      disk: { ...disk, writing: args?.enabled === true, bytes: args?.deleteFiles ? 0 : 2048 },
    }))

    const log = await mountSuspended(CallLog, { props: { serverId: 'srv-sap' } })
    // The hub started anew, with calls read back from disk.
    ipc.emit('call:resync', null)
    // A call of an earlier run says so; this run's do not.
    await vi.waitFor(() => expect(log.findAll('[data-test="restored"]')).toHaveLength(1))
    expect(log.findAll('[data-test="call-row"]').length).toBeGreaterThan(1)

    await log.find('[data-test="call-disk"] button, button[data-test="call-disk"]').trigger('click')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="confirm-disk-on"]')).not.toBeNull())
    expect(document.body.textContent).toContain(disk.dir)
    expect(document.body.textContent).toContain('7 days')
    expect(ipc.invoke.mock.calls.some(([command]) => command === 'calls_set_persistence')).toBe(false)
    document.body.querySelector<HTMLButtonElement>('[data-test="confirm-disk-on"]')!.click()
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('calls_set_persistence', { serverId: 'srv-sap', enabled: true, deleteFiles: false }))
    await vi.waitFor(() => expect(log.find('[data-test="call-disk-note"]').text()).toContain('kept for 7 days'))

    await log.find('[data-test="call-disk"] button, button[data-test="call-disk"]').trigger('click')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="disk-off-delete"]')).not.toBeNull())
    document.body.querySelector<HTMLButtonElement>('[data-test="disk-off-delete"]')!.click()
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('calls_set_persistence', { serverId: 'srv-sap', enabled: false, deleteFiles: true }))
  })
})
