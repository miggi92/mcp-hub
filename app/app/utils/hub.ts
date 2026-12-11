import { invoke } from '@tauri-apps/api/core'
import type { CommandError } from '~/types/generated/CommandError'
import type { ErrorCode } from '~/types/generated/ErrorCode'

/**
 * A command's error in the `{ code, message, detail }` shape (BACKEND.md §3).
 * `unexpected` is anything that did not come in that shape: the IPC channel
 * failing, say.
 */
export class HubError extends Error {
  constructor(
    readonly code: ErrorCode | 'unexpected',
    message: string,
    readonly detail: string | null = null,
  ) {
    super(message)
    this.name = 'HubError'
  }
}

export function toHubError(e: unknown): HubError {
  if (e instanceof HubError) return e
  if (typeof e === 'object' && e !== null && 'code' in e && 'message' in e) {
    const error = e as CommandError
    return new HubError(error.code, error.message, error.detail)
  }
  return new HubError('unexpected', e instanceof Error ? e.message : String(e))
}

/** `invoke`, with the error mapped to a [`HubError`]. */
export async function hubInvoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args)
  }
  catch (e) {
    throw toHubError(e)
  }
}
