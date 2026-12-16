import { describe, expect, it, vi } from 'vitest'
import { mountSuspended } from '@nuxt/test-utils/runtime'
import TemplatesPage from '../app/pages/templates.vue'
import SaveAsPage from '../app/pages/servers/[id]/template.vue'
import type { TemplateList } from '../app/types/generated/TemplateList'
import type { TemplateProposalView } from '../app/types/generated/TemplateProposalView'

const ipc = await vi.hoisted(async () => {
  const { tauriMock } = await import('./tauri-mock')
  return tauriMock()
})
vi.mock('@tauri-apps/api/core', () => ({ invoke: ipc.invoke }))
vi.mock('@tauri-apps/api/event', () => ({ listen: ipc.listen }))

const ourSap = {
  sourceId: 'local', id: 'our-sap', version: '1.0.0', name: 'Our SAP',
  summary: 'The company systems.', categories: [], group: 'other', trusted: false, installed: 2,
}

describe('local templates', () => {
  it('lists them, names a file that could not be read, and imports pasted JSON only when the hub accepts it', async () => {
    ipc.invoke.mockClear()
    let list: TemplateList = { entries: [ourSap], skipped: [{ id: 'broken', reason: 'is not JSON: EOF' }] }
    ipc.answers.set('templates_list', () => list)
    let imports = 0
    ipc.answers.set('templates_import', () => {
      imports += 1
      if (imports === 1) {
        throw { code: 'invalid', message: 'the template cannot be kept like this', detail: 'transport.env.API_TOKEN: looks like a credential' }
      }
      list = { entries: [ourSap, { ...ourSap, id: 'pasted', name: 'Pasted' }], skipped: [] }
      return 'pasted'
    })
    const page = await mountSuspended(TemplatesPage)
    await vi.waitFor(() => expect(page.findAll('[data-test="template"]')).toHaveLength(1))
    expect(page.text()).toContain('Installed 2 times')
    expect(page.find('[data-test="template-skipped"]').text()).toContain('is not JSON')

    await page.find('[data-test="import-paste"]').trigger('click')
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="paste-text"]')).not.toBeNull())
    const area = document.body.querySelector<HTMLTextAreaElement>('[data-test="paste-text"] textarea, textarea[data-test="paste-text"]')!
    area.value = '{"id":"pasted"}'
    area.dispatchEvent(new Event('input'))
    await vi.waitFor(() => expect(document.body.querySelector<HTMLButtonElement>('[data-test="confirm-paste"]')!.disabled).toBe(false))
    document.body.querySelector<HTMLButtonElement>('[data-test="confirm-paste"]')!.click()
    await vi.waitFor(() => expect(document.body.querySelector('[data-test="paste-problem"]')?.textContent).toContain('looks like a credential'))
    expect(page.findAll('[data-test="template"]')).toHaveLength(1)

    document.body.querySelector<HTMLButtonElement>('[data-test="confirm-paste"]')!.click()
    await vi.waitFor(() => expect(page.findAll('[data-test="template"]')).toHaveLength(2))
    expect(ipc.invoke).toHaveBeenCalledWith('templates_import', { text: '{"id":"pasted"}' })
  })

  it('saves a server as a template: secrets always parameters, without their value', async () => {
    ipc.invoke.mockClear()
    const proposal: TemplateProposalView = {
      id: 'sap-dev',
      version: '1.0.0',
      name: 'sap-dev',
      description: 'Saved from the server sap-dev.',
      candidates: [
        { place: { kind: 'arg', index: 1 }, path: 'args[1]', value: 'mcp-abap-adt', forced: null, suggested: false, key: 'arg2', label: 'Argument 2', kind: 'string' },
        { place: { kind: 'value', name: 'SAP_URL' }, path: 'env.SAP_URL', value: 'https://sap-dev.example.com', forced: null, suggested: true, key: 'sap_url', label: 'SAP_URL', kind: 'url' },
        { place: { kind: 'value', name: 'SAP_PASSWORD' }, path: 'env.SAP_PASSWORD', value: null, forced: 'secret', suggested: true, key: 'sap_password', label: 'SAP_PASSWORD', kind: 'string' },
      ],
    }
    ipc.answers.set('templates_proposal', () => proposal)
    ipc.answers.set('templates_save_as', () => 'our-sap')
    ipc.answers.set('templates_list', () => ({ entries: [], skipped: [] }))

    const page = await mountSuspended(SaveAsPage, { route: '/servers/srv_01SAP/template' })
    await vi.waitFor(() => expect(page.find('[data-test="candidate-env.SAP_PASSWORD"]').exists()).toBe(true))
    const password = page.find('[data-test="candidate-env.SAP_PASSWORD"]')
    expect(password.text()).toContain('(secret, never saved)')
    expect(password.find('button[role="checkbox"]').attributes('disabled')).toBeDefined()

    await page.find('[data-test="template-id"] input, input[data-test="template-id"]').setValue('our-sap')
    await page.find('form').trigger('submit')
    await vi.waitFor(() => expect(ipc.invoke).toHaveBeenCalledWith('templates_save_as', {
      serverId: 'srv_01SAP',
      request: {
        id: 'our-sap',
        version: '1.0.0',
        name: 'sap-dev',
        description: 'Saved from the server sap-dev.',
        parameters: [
          { place: { kind: 'value', name: 'SAP_URL' }, key: 'sap_url', label: 'SAP_URL' },
          { place: { kind: 'value', name: 'SAP_PASSWORD' }, key: 'sap_password', label: 'SAP_PASSWORD' },
        ],
      },
    }))
  })
})
