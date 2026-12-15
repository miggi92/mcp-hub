import { listen } from '@tauri-apps/api/event'
import { defineStore } from 'pinia'
import type { UpdateChannelView } from '~/types/generated/UpdateChannelView'
import type { UpdateStatusView } from '~/types/generated/UpdateStatusView'
import { hubInvoke } from '~/utils/hub'

/**
 * The updater (UPDATES.md §3, ADR-0053): what was found, the download, and
 * the settings. The shell sends `update:changed` whenever any of it moves;
 * nothing polls. Checking happens in Rust; the WebView makes no network call.
 */
export const useUpdatesStore = defineStore('updates', () => {
  const status = ref<UpdateStatusView | null>(null)
  let following: Promise<void> | null = null

  async function reload() {
    try {
      status.value = await hubInvoke<UpdateStatusView>('update_status')
    }
    catch {
      status.value = null
    }
  }

  function follow(): Promise<void> {
    following ??= (async () => {
      await listen<UpdateStatusView>('update:changed', (event) => {
        status.value = event.payload
      })
      await reload()
    })()
    return following
  }

  async function check() {
    status.value = await hubInvoke<UpdateStatusView>('update_check')
  }

  async function download() {
    await hubInvoke('update_download')
  }

  async function installNow() {
    await hubInvoke('update_install_now')
  }

  async function set(patch: { channel?: UpdateChannelView, autoCheck?: boolean }) {
    status.value = await hubInvoke<UpdateStatusView>('update_settings_set', {
      patch: { channel: patch.channel ?? null, autoCheck: patch.autoCheck ?? null },
    })
  }

  return { status, follow, reload, check, download, installNow, set }
})
