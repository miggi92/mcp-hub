import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import ToolRunner from '../app/components/ToolRunner.vue'
import type { Capabilities } from '../app/types/generated/Capabilities'
import type { RunResult } from '../app/types/generated/RunResult'
import type { SavedCallView } from '../app/types/generated/SavedCallView'
import { buildArguments, fieldsOf, valuesFrom } from '../app/utils/schemaForm'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

function field(page: Awaited<ReturnType<typeof mountSuspended>>, name: string) {
  return page.find(`[data-test="${name}"] input, input[data-test="${name}"], [data-test="${name}"] textarea, textarea[data-test="${name}"]`)
}

const capabilities: Capabilities = {
  tools: [
    {
      exposed: 'sap_GetTable', name: 'GetTable', title: null, description: 'Reads rows of a table.',
      readOnly: true, destructive: null,
      inputSchema: {
        type: 'object',
        required: ['table'],
        properties: { table: { type: 'string' }, rows: { type: 'integer', default: 100 } },
      },
    },
    {
      exposed: 'sap_DeleteRow', name: 'DeleteRow', title: null, description: null,
      readOnly: null, destructive: true,
      inputSchema: { type: 'object', properties: { key: { type: 'string' } } },
    },
  ],
  resources: [],
  resourceTemplates: [],
  prompts: [],
}

const ok: RunResult = {
  outcome: 'ok',
  durationMs: 12,
  result: { json: { content: [{ type: 'text', text: 'T000 rows' }] }, truncatedBytes: 0, redactions: 0 },
  message: null,
  issues: [],
}

function saved(id: string, name: string, target: string): SavedCallView {
  return {
    id, serverId: 'srv-sap', name, kind: 'toolCall', target, arguments: { key: '1' },
    createdAt: new Date().toISOString(), lastRunAt: null, lastOutcome: null,
  }
}

describe('schema form', () => {
  it('shows the fields a form can take, fills in nothing and leaves the rest to JSON', () => {
    const fields = fieldsOf({
      type: 'object',
      required: ['table'],
      properties: {
        table: { type: 'string', description: 'Table name' },
        rows: { type: 'integer', default: 100 },
        exact: { type: 'boolean' },
        mode: { enum: ['fast', 'exact'] },
        filters: { type: 'array' },
      },
    })!
    expect(fields.map(f => [f.name, f.kind, f.required])).toEqual([
      ['table', 'string', true],
      ['rows', 'integer', false],
      ['exact', 'boolean', false],
      ['mode', 'enum', false],
      ['filters', 'json', false],
    ])
    expect(fields[1]!.hint).toBe('100')
    expect(buildArguments(fields, {})).toEqual({ ok: true, args: {} })
    const built = buildArguments(fields, { table: 'T000', rows: '5', exact: 'false', mode: '"fast"', filters: '[1]' })
    expect(built).toEqual({ ok: true, args: { table: 'T000', rows: 5, exact: false, mode: 'fast', filters: [1] } })
    // A number that is not one goes as typed: the hub's check names it.
    expect(buildArguments(fields, { rows: 'many' })).toEqual({ ok: true, args: { rows: 'many' } })
    expect(buildArguments(fields, { filters: '[' })).toEqual({ ok: false, field: 'filters' })
    expect(valuesFrom(fields, { table: 'T000', rows: 5, mode: 'fast' })).toMatchObject({ table: 'T000', rows: '5', mode: '"fast"' })

    for (const unusable of [null, 'x', { type: 'array' }, { properties: [] }]) {
      expect(fieldsOf(unusable)).toBeNull()
    }
  })
})

describe('tool runner', () => {
  it('runs a read-only tool at once, confirms one that is not, and cancels a run', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('saved_calls_list', () => [])
    ipc.answers.set('servers_call_tool', () => ok)

    const page = await mountSuspended(ToolRunner, { props: { serverId: 'srv-sap', capabilities } })
    await field(page, 'field-table').setValue('T000')
    await page.find('[data-test="runner-run"]').trigger('click')
    await vi.waitFor(() => expect(page.find('[data-test="run-result"]').exists()).toBe(true))
    expect(page.find('[data-test="run-result"]').text()).toContain('OK')
    const [, args] = ipc.invoke.mock.calls.find(([command]) => command === 'servers_call_tool')!
    // Nothing filled in for the person: the default is a hint only.
    expect(args).toMatchObject({ id: 'srv-sap', name: 'GetTable', arguments: { table: 'T000' } })
    expect(typeof (args as { runId: string }).runId).toBe('string')

    // Not read-only: confirmed first, and not sent before.
    const component = page.vm as unknown as { load: (s: SavedCallView) => void }
    component.load(saved('call_1', 'Delete one', 'DeleteRow'))
    await vi.waitFor(() => expect(field(page, 'field-key').element).toBeDefined())
    ipc.invoke.mockClear()
    let release: (r: RunResult) => void = () => {}
    ipc.answers.set('servers_call_tool', () => new Promise<RunResult>((resolve) => {
      release = resolve
    }))
    ipc.answers.set('servers_cancel_run', () => null)
    await page.find('[data-test="runner-run"]').trigger('click')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="runner-confirm"]')).not.toBeNull())
    expect(document.body.textContent).toContain('destructive')
    expect(ipc.invoke.mock.calls.some(([command]) => command === 'servers_call_tool')).toBe(false)
    ;(document.body.querySelector('[data-test="runner-confirm-run"]') as HTMLButtonElement).click()
    await vi.waitFor(() => expect(page.find('[data-test="runner-cancel"]').exists()).toBe(true))
    const [, sent] = ipc.invoke.mock.calls.find(([command]) => command === 'servers_call_tool')!
    expect(sent).toMatchObject({ name: 'DeleteRow', arguments: { key: '1' } })

    await page.find('[data-test="runner-cancel"]').trigger('click')
    await vi.waitFor(() => expect(ipc.invoke.mock.calls.some(([command]) => command === 'servers_cancel_run')).toBe(true))
    const [, cancel] = ipc.invoke.mock.calls.find(([command]) => command === 'servers_cancel_run')!
    expect(cancel).toEqual({ runId: (sent as { runId: string }).runId })
    release({ ...ok, outcome: 'cancelled', result: null, message: 'cancelled' })
    await vi.waitFor(() => expect(page.find('[data-test="run-result"]').text()).toContain('Cancelled'))
  })

  it('says where arguments do not fit, and shows the hub refusing to save a secret', async () => {
    ipc.invoke.mockClear()
    ipc.answers.set('saved_calls_list', () => [])
    ipc.answers.set('servers_call_tool', () => ({
      outcome: 'invalid', durationMs: 0, result: null, message: null,
      issues: [{ path: 'table', message: 'is required' }],
    } satisfies RunResult))
    ipc.answers.set('saved_calls_save', () => {
      throw { code: 'invalid', message: 'the argument table holds a credential; saved calls are kept in a plain file, so it is not saved', detail: null }
    })

    const page = await mountSuspended(ToolRunner, { props: { serverId: 'srv-sap', capabilities } })
    await page.find('[data-test="runner-run"]').trigger('click')
    await vi.waitFor(() => expect(page.find('[data-test="run-issues"]').exists()).toBe(true))
    expect(page.find('[data-test="run-issues"]').text()).toContain('table is required')

    await field(page, 'field-table').setValue(crypto.randomUUID())
    await field(page, 'runner-save-name').setValue('Read it')
    await page.find('[data-test="runner-save"]').trigger('click')
    await vi.waitFor(() => expect(page.find('[data-test="runner-save-problem"]').exists()).toBe(true))
    expect(page.find('[data-test="runner-save-problem"]').text()).toContain('holds a credential')
  })
})

describe('saved calls', () => {
  it('runs all one at a time after one confirmation, and stops when the server stops taking calls', async () => {
    ipc.invoke.mockClear()
    const calls = [saved('call_1', 'First', 'DeleteRow'), saved('call_2', 'Second', 'GetTable'), saved('call_3', 'Third', 'GetTable')]
    ipc.answers.set('saved_calls_list', () => calls)
    let n = 0
    ipc.answers.set('saved_calls_run', () => {
      n += 1
      return n === 1 ? ok : { ...ok, outcome: 'notServing', result: null, message: 'the login was refused' }
    })

    const page = await mountSuspended(ToolRunner, { props: { serverId: 'srv-sap', capabilities } })
    await vi.waitFor(() => expect(page.findAll('[data-test="saved-call"]')).toHaveLength(3))
    await page.find('[data-test="saved-run-all"]').trigger('click')
    // DeleteRow is not read-only: named in the one confirmation.
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="saved-confirm"]')).not.toBeNull())
    expect(document.body.querySelector('[data-test="saved-confirm"]')!.textContent).toContain('First')
    expect(document.body.querySelector('[data-test="saved-confirm"]')!.textContent).not.toContain('Second')
    ;(document.body.querySelector('[data-test="saved-confirm-run"]') as HTMLButtonElement).click()

    await vi.waitFor(() => expect(page.text()).toContain('the login was refused'))
    const runs = ipc.invoke.mock.calls.filter(([command]) => command === 'saved_calls_run')
    expect(runs.map(([, args]) => (args as { savedCallId: string }).savedCallId)).toEqual(['call_1', 'call_2'])
  })
})
