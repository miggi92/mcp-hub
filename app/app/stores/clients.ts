import { listen } from '@tauri-apps/api/event'
import { defineStore } from 'pinia'
import type { CallRow } from '~/types/generated/CallRow'
import type { ConnectedClientView } from '~/types/generated/ConnectedClientView'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/** Calls finish in bursts: their counts are read again at most this often. */
const RECOUNT_MS = 500

/**
 * The clients connected right now (ADR-0044): read once, then kept current by
 * `clients:changed`. A call does not send that event, so the counts are read
 * again shortly after a client's call finishes. Nothing polls.
 */
export const useClientsStore = defineStore('clients', () => {
  const connected = ref<ConnectedClientView[]>([])
  const loaded = ref(false)
  const error = ref<HubError | null>(null)
  let following: Promise<void> | null = null
  let recount: ReturnType<typeof setTimeout> | null = null

  async function load() {
    try {
      connected.value = await hubInvoke<ConnectedClientView[]>('clients_connected')
      loaded.value = true
      error.value = null
    }
    catch (e) {
      error.value = toHubError(e)
    }
  }

  function follow(): Promise<void> {
    following ??= (async () => {
      // Listening first, so a change during the first read is not lost.
      await listen<ConnectedClientView[]>('clients:changed', (event) => {
        connected.value = event.payload
        loaded.value = true
      })
      await listen<CallRow>('call:finished', (event) => {
        if (event.payload.origin.kind !== 'client' || recount) return
        recount = setTimeout(() => {
          recount = null
          void load()
        }, RECOUNT_MS)
      })
      await load()
    })()
    return following
  }

  return { connected, loaded, error, follow, load }
})
