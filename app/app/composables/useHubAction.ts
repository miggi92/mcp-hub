import { errorHelp } from '~/utils/help'
import { toHubError } from '~/utils/hub'

/**
 * Run an action the user asked for. A failure is never swallowed: it shows
 * as a toast with the core's message, and the verbatim detail under it
 * (FRONTEND.md §3, §4). Returns whether it worked.
 */
export function useHubAction() {
  const toast = useToast()
  const { t } = useI18n()
  const busy = ref(false)

  async function run(action: () => Promise<unknown>, done?: string): Promise<boolean> {
    busy.value = true
    try {
      await action()
      if (done) toast.add({ title: done, color: 'success' })
      return true
    }
    catch (e) {
      const error = toHubError(e)
      toast.add({
        title: error.message || t('errors.unexpected'),
        description: error.detail ?? undefined,
        color: 'error',
        // Every code has a troubleshooting entry (DOCS.md §6).
        actions: error.code === 'unexpected'
          ? undefined
          : [{ label: t('help.what'), color: 'neutral', variant: 'outline', onClick: () => void navigateTo(errorHelp(error.code)) }],
      })
      return false
    }
    finally {
      busy.value = false
    }
  }

  return { run, busy }
}
