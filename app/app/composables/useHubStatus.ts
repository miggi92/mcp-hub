import { invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { HubInfo } from '~/types/generated/HubInfo'

/**
 * The hub as a whole: read once, then kept current by the `hub:status` event
 * (FRONTEND.md §3). Nothing polls.
 */
export function useHubStatus() {
  const info = ref<HubInfo | null>(null)
  const error = ref<string | null>(null)
  let unlisten: UnlistenFn | null = null

  onMounted(async () => {
    try {
      // Listening first, so a change between the two is not lost.
      unlisten = await listen<HubInfo>('hub:status', (event) => {
        info.value = event.payload
      })
      info.value = await invoke<HubInfo>('hub_runtime_info')
      error.value = null
    }
    catch (e) {
      // Kept verbatim: errors are never swallowed (FRONTEND.md §4).
      error.value = e instanceof Error ? e.message : String(e)
    }
  })

  onBeforeUnmount(() => {
    unlisten?.()
  })

  return { info, error }
}
