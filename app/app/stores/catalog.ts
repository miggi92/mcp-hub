import { listen } from '@tauri-apps/api/event'
import { defineStore } from 'pinia'
import type { TemplateUpdateView } from '~/types/generated/TemplateUpdateView'
import { hubInvoke } from '~/utils/hub'

/**
 * Servers whose template the catalog now carries newer (ADR-0049), by server
 * id. Read again when the catalog changes (`catalog:changed`), when a server
 * goes, and after the person takes or sets aside an update. Nothing polls.
 */
export const useCatalogStore = defineStore('catalog', () => {
  const updates = ref<Record<string, TemplateUpdateView>>({})
  let following: Promise<void> | null = null

  async function reload() {
    try {
      const list = await hubInvoke<TemplateUpdateView[]>('catalog_updates')
      updates.value = Object.fromEntries(list.map(u => [u.serverId, u]))
    }
    catch {
      // The hub is not running: no server, so no update either.
      updates.value = {}
    }
  }

  function follow(): Promise<void> {
    following ??= (async () => {
      await listen('catalog:changed', () => void reload())
      await listen('server:removed', () => void reload())
      await reload()
    })()
    return following
  }

  return { updates, follow, reload }
})
