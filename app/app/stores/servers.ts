import { listen } from '@tauri-apps/api/event'
import { defineStore } from 'pinia'
import type { ServerRemoved } from '~/types/generated/ServerRemoved'
import type { ServerSummary } from '~/types/generated/ServerSummary'
import type { SignInStarted } from '~/types/generated/SignInStarted'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * Every server, read once by `servers_list` and then kept current by the
 * `server:state` and `server:removed` events (FRONTEND.md §3). Nothing polls,
 * and no action re-fetches the list.
 */
export const useServersStore = defineStore('servers', () => {
  const byId = ref<Record<string, ServerSummary>>({})
  const loaded = ref(false)
  const error = ref<HubError | null>(null)
  let following: Promise<void> | null = null

  const list = computed(() =>
    Object.values(byId.value).sort((a, b) => a.alias.localeCompare(b.alias)),
  )

  function follow(): Promise<void> {
    following ??= (async () => {
      // Listening first, so a change during the first read is not lost.
      await listen<ServerSummary>('server:state', (event) => {
        byId.value[event.payload.id] = event.payload
      })
      await listen<ServerRemoved>('server:removed', (event) => {
        const gone = event.payload.id
        byId.value = Object.fromEntries(Object.entries(byId.value).filter(([id]) => id !== gone))
      })
      try {
        const servers = await hubInvoke<ServerSummary[]>('servers_list')
        byId.value = Object.fromEntries(servers.map(s => [s.id, s]))
        loaded.value = true
        error.value = null
      }
      catch (e) {
        error.value = toHubError(e)
      }
    })()
    return following
  }

  /** Optimistic: a toggle the core confirms within moments (FRONTEND.md §3). */
  async function setEnabled(id: string, enabled: boolean) {
    const server = byId.value[id]
    const before = server?.enabled
    if (server) server.enabled = enabled
    try {
      await hubInvoke('servers_set_enabled', { id, enabled })
    }
    catch (e) {
      if (server && before !== undefined) server.enabled = before
      throw e
    }
  }

  const restart = (id: string) => hubInvoke('servers_restart', { id })
  const tryAgain = (id: string) => hubInvoke('servers_clear_auth_block', { id })
  // OAuth (ADR-0055): the outcome arrives with the server's state.
  const signIn = (id: string) => hubInvoke<SignInStarted>('servers_sign_in', { id })
  const cancelSignIn = (id: string) => hubInvoke<boolean>('servers_sign_in_cancel', { id })

  return { byId, list, loaded, error, follow, setEnabled, restart, tryAgain, signIn, cancelSignIn }
})
