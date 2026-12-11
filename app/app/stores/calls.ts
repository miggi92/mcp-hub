import { listen } from '@tauri-apps/api/event'
import { defineStore } from 'pinia'
import type { CallRow } from '~/types/generated/CallRow'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * Rows the window keeps. The hub holds at most `maxEntriesPerServer` per
 * server; a call it pushed out stays here until the list is read again, and
 * its detail then says it is gone.
 */
export const KEPT_ROWS = 2000

/**
 * The call log as rows without payloads: read once by `calls_list`, then kept
 * current by `call:started` and `call:finished`; `call:resync` reads it again
 * (BACKEND.md §3). Payloads are fetched one call at a time with `calls_get`.
 */
export const useCallsStore = defineStore('calls', () => {
  const byId = ref<Record<string, CallRow>>({})
  const loaded = ref(false)
  const error = ref<HubError | null>(null)
  /** Bumped on every change, so a status line knows to read again. */
  const changes = ref(0)
  let following: Promise<void> | null = null

  /** Newest first: ids are ULIDs, so they sort by time. */
  const rows = computed(() =>
    Object.values(byId.value).sort((a, b) => (a.id < b.id ? 1 : a.id > b.id ? -1 : 0)),
  )

  function put(row: CallRow) {
    byId.value[row.id] = row
    const ids = Object.keys(byId.value)
    if (ids.length > KEPT_ROWS) {
      const dropped = new Set(ids.sort().slice(0, ids.length - KEPT_ROWS))
      byId.value = Object.fromEntries(Object.entries(byId.value)
        .filter(([id, kept]) => kept.pinned || !dropped.has(id)))
    }
    changes.value++
  }

  async function load() {
    try {
      const rows = await hubInvoke<CallRow[]>('calls_list', { query: { serverId: null, after: null, limit: KEPT_ROWS } })
      byId.value = Object.fromEntries(rows.map(r => [r.id, r]))
      loaded.value = true
      error.value = null
      changes.value++
    }
    catch (e) {
      error.value = toHubError(e)
    }
  }

  function follow(): Promise<void> {
    following ??= (async () => {
      // Listening first, so a call during the first read is not lost.
      await listen<CallRow>('call:started', event => put(event.payload))
      await listen<CallRow>('call:finished', event => put(event.payload))
      await listen<null>('call:resync', () => load())
      await load()
    })()
    return following
  }

  async function pin(id: string, pinned: boolean) {
    put(await hubInvoke<CallRow>('calls_pin', { callId: id, pinned }))
  }

  /** Forget unpinned calls, of one server or of all; read the rest again. */
  async function clear(serverId: string | null) {
    await hubInvoke('calls_clear', { serverId })
    await load()
  }

  return { byId, rows, loaded, error, changes, follow, load, pin, clear }
})
