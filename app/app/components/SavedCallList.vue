<script setup lang="ts">
import type { Capabilities } from '~/types/generated/Capabilities'
import type { RunResult } from '~/types/generated/RunResult'
import type { SavedCallView } from '~/types/generated/SavedCallView'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'
import { relativeTime } from '~/utils/time'

/**
 * A server's saved calls (DATA-MODEL.md §10): each with how its last run
 * ended, run one or all of them. Run all goes one at a time and stops when
 * the server stops taking calls, a refused login for one, so a server that
 * locks accounts is not asked again and again (ADR-0043).
 */
const props = defineProps<{
  serverId: string
  capabilities: Capabilities
}>()
const emit = defineEmits<{ load: [saved: SavedCallView] }>()
const { t, locale } = useI18n()

const saved = ref<SavedCallView[]>([])
const problem = ref<HubError | null>(null)
const results = ref<Record<string, RunResult>>({})
const running = ref<{ savedId: string, runId: string } | null>(null)
const stopping = ref(false)

async function refresh() {
  try {
    saved.value = await hubInvoke<SavedCallView[]>('saved_calls_list', { id: props.serverId })
    problem.value = null
  }
  catch (e) {
    problem.value = toHubError(e)
  }
}
defineExpose({ refresh })
onMounted(refresh)

/** Tools the server does not call read-only, among `calls`. */
function unconfirmed(calls: SavedCallView[]): string[] {
  return calls
    .filter(c => c.kind === 'toolCall')
    .filter(c => props.capabilities.tools.find(x => x.name === c.target)?.readOnly !== true)
    .map(c => c.name)
}

async function runOne(call: SavedCallView): Promise<RunResult | null> {
  const runId = crypto.randomUUID()
  running.value = { savedId: call.id, runId }
  try {
    const result = await hubInvoke<RunResult>('saved_calls_run', { id: props.serverId, savedCallId: call.id, runId })
    results.value = { ...results.value, [call.id]: result }
    return result
  }
  catch (e) {
    problem.value = toHubError(e)
    return null
  }
  finally {
    running.value = null
  }
}

const confirming = ref<{ calls: SavedCallView[], names: string[] } | null>(null)

function ask(calls: SavedCallView[]) {
  const names = unconfirmed(calls)
  if (names.length) confirming.value = { calls, names }
  else go(calls)
}

async function go(calls: SavedCallView[]) {
  confirming.value = null
  stopping.value = false
  for (const call of calls) {
    if (stopping.value) break
    const result = await runOne(call)
    // A server that stopped taking calls takes none of the rest either.
    if (!result || result.outcome === 'notServing') break
  }
  stopping.value = false
  await refresh()
}

async function stop() {
  stopping.value = true
  if (running.value) await hubInvoke('servers_cancel_run', { runId: running.value.runId })
}

const removing = ref<SavedCallView | null>(null)

async function remove() {
  const call = removing.value
  removing.value = null
  if (!call) return
  try {
    await hubInvoke('saved_calls_remove', { id: props.serverId, savedCallId: call.id })
    const { [call.id]: _gone, ...rest } = results.value
    results.value = rest
    await refresh()
  }
  catch (e) {
    problem.value = toHubError(e)
  }
}
</script>

<template>
  <section class="space-y-3">
    <div class="flex flex-wrap items-center gap-2">
      <h2 class="font-semibold">
        {{ t('saved.title') }}
      </h2>
      <UButton
        v-if="saved.length && !running"
        size="sm"
        color="neutral"
        variant="outline"
        icon="i-lucide-list-checks"
        class="ms-auto"
        data-test="saved-run-all"
        @click="ask(saved)"
      >
        {{ t('saved.runAll') }}
      </UButton>
      <UButton
        v-else-if="running"
        size="sm"
        color="neutral"
        variant="outline"
        icon="i-lucide-square"
        class="ms-auto"
        data-test="saved-stop"
        @click="stop"
      >
        {{ t('saved.stop') }}
      </UButton>
    </div>
    <UAlert
      v-if="problem"
      color="error"
      variant="subtle"
      :title="problem.message"
      :description="problem.detail ?? undefined"
    />
    <p
      v-if="!saved.length"
      class="text-sm text-[var(--ui-text-muted)]"
    >
      {{ t('saved.empty') }}
    </p>
    <ul class="divide-y divide-[var(--ui-border)]">
      <li
        v-for="call in saved"
        :key="call.id"
        class="space-y-2 py-2"
        data-test="saved-call"
      >
        <div class="flex flex-wrap items-center gap-2 text-sm">
          <span class="font-medium">{{ call.name }}</span>
          <code class="font-mono text-xs text-[var(--ui-text-muted)]">{{ t(`saved.kind.${call.kind}`) }} · {{ call.target }}</code>
          <RunOutcomeBadge
            v-if="call.lastOutcome"
            :outcome="call.lastOutcome"
          />
          <span
            v-if="call.lastRunAt"
            class="text-xs text-[var(--ui-text-muted)]"
          >{{ relativeTime(call.lastRunAt, locale) }}</span>
          <div class="ms-auto flex gap-1">
            <UButton
              size="xs"
              icon="i-lucide-play"
              :loading="running?.savedId === call.id"
              :disabled="running !== null"
              data-test="saved-run"
              @click="ask([call])"
            >
              {{ t('saved.run') }}
            </UButton>
            <UButton
              size="xs"
              color="neutral"
              variant="ghost"
              icon="i-lucide-pencil"
              :disabled="running !== null"
              data-test="saved-load"
              @click="emit('load', call)"
            >
              {{ t('saved.load') }}
            </UButton>
            <UButton
              size="xs"
              color="neutral"
              variant="ghost"
              icon="i-lucide-trash-2"
              :disabled="running !== null"
              :aria-label="t('saved.remove')"
              data-test="saved-remove"
              @click="removing = call"
            />
          </div>
        </div>
        <RunResultView
          v-if="results[call.id]"
          :result="results[call.id]!"
        />
      </li>
    </ul>

    <UModal
      :open="confirming !== null"
      :title="t('saved.confirmTitle')"
      @update:open="(open: boolean) => { if (!open) confirming = null }"
    >
      <template #body>
        <div
          class="space-y-2 text-sm"
          data-test="saved-confirm"
        >
          <p>{{ t('saved.confirmText') }}</p>
          <ul class="list-inside list-disc">
            <li
              v-for="name in confirming?.names ?? []"
              :key="name"
            >
              {{ name }}
            </li>
          </ul>
          <p class="text-[var(--ui-text-muted)]">
            {{ t('runner.confirmHints') }}
          </p>
        </div>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="confirming = null"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            icon="i-lucide-play"
            data-test="saved-confirm-run"
            @click="go(confirming?.calls ?? [])"
          >
            {{ t('runner.runAnyway') }}
          </UButton>
        </div>
      </template>
    </UModal>

    <UModal
      :open="removing !== null"
      :title="t('saved.removeTitle', { name: removing?.name ?? '' })"
      :description="t('saved.removeText')"
      @update:open="(open: boolean) => { if (!open) removing = null }"
    >
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="removing = null"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            color="error"
            icon="i-lucide-trash-2"
            data-test="saved-remove-confirm"
            @click="remove"
          >
            {{ t('saved.remove') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </section>
</template>
