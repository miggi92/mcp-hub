import { vi } from 'vitest'

type Handler = (event: { payload: unknown }) => void

/**
 * A stand-in for the Tauri IPC: `answers` per command, and `emit` to play an
 * event from the shell. Use with `vi.mock` in each test file.
 */
export function tauriMock() {
  const handlers = new Map<string, Handler[]>()
  const answers = new Map<string, (args?: Record<string, unknown>) => unknown>()
  const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    const answer = answers.get(command)
    if (!answer) throw new Error(`no answer for ${command}`)
    return answer(args)
  })
  const listen = vi.fn(async (name: string, handler: Handler) => {
    handlers.set(name, [...(handlers.get(name) ?? []), handler])
    return () => {}
  })
  const emit = (name: string, payload: unknown) => {
    for (const handler of handlers.get(name) ?? []) handler({ payload })
  }
  return { invoke, listen, emit, answers }
}
