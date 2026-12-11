<script setup lang="ts">
import type { CallDetail } from '~/types/generated/CallDetail'
import { formatBytes } from '~/utils/bytes'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * One call with what was kept of it: request and response side by side, the
 * raw frames at `trace`, and what was not kept said plainly (FRONTEND.md §4).
 */
const props = defineProps<{ callId: string }>()
const { t, locale } = useI18n()
const toast = useToast()
const calls = useCallsStore()
const { run, busy } = useHubAction()

const detail = ref<CallDetail | null>(null)
const problem = ref<HubError | null>(null)

async function load() {
  try {
    detail.value = await hubInvoke<CallDetail>('calls_get', { callId: props.callId })
    problem.value = null
  }
  catch (e) {
    detail.value = null
    problem.value = toHubError(e)
  }
}

watch(() => props.callId, load, { immediate: true })
// In flight when opened: read again once it ends.
watch(() => calls.byId[props.callId]?.outcome, (now, before) => {
  if (before === 'inFlight' && now !== 'inFlight') load()
})

const row = computed(() => calls.byId[props.callId] ?? detail.value?.row ?? null)

async function pin() {
  if (!row.value) return
  const pinned = !row.value.pinned
  await run(() => calls.pin(props.callId, pinned))
}

async function copyCurl() {
  if (!detail.value?.curl) return
  await navigator.clipboard.writeText(detail.value.curl)
  toast.add({ title: t('calls.copied'), description: t('calls.curlNote'), color: 'success' })
}
</script>

<template>
  <div
    class="space-y-4 text-sm"
    data-test="call-detail"
  >
    <UAlert
      v-if="problem"
      color="warning"
      variant="subtle"
      :title="problem.message"
      :description="problem.detail ?? undefined"
    />

    <template v-if="row">
      <div class="flex flex-wrap items-center gap-2">
        <code class="font-mono text-base">{{ row.target ?? row.method }}</code>
        <CallOutcomeBadge :outcome="row.outcome" />
        <UButton
          size="xs"
          color="neutral"
          :variant="row.pinned ? 'subtle' : 'ghost'"
          :icon="row.pinned ? 'i-lucide-pin-off' : 'i-lucide-pin'"
          :loading="busy"
          class="ms-auto"
          data-test="pin"
          @click="pin"
        >
          {{ row.pinned ? t('calls.unpin') : t('calls.pin') }}
        </UButton>
      </div>

      <dl class="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1">
        <dt>{{ t('calls.server') }}</dt>
        <dd>{{ row.alias }}</dd>
        <dt>{{ t('calls.method') }}</dt>
        <dd><code class="font-mono">{{ row.method }}</code></dd>
        <template v-if="row.originalTarget && row.originalTarget !== row.target">
          <dt>{{ t('calls.routedTo') }}</dt>
          <dd><code class="font-mono">{{ row.originalTarget }}</code></dd>
        </template>
        <dt>{{ t('calls.origin.label') }}</dt>
        <dd>{{ row.origin.kind === 'client' ? (row.origin.clientName ?? t('calls.origin.client')) : t(`calls.origin.${row.origin.kind}`) }}</dd>
        <dt>{{ t('calls.started') }}</dt>
        <dd>{{ new Date(row.startedAt).toLocaleString(locale) }}</dd>
        <dt>{{ t('calls.duration') }}</dt>
        <dd>{{ row.durationMs === null ? t('calls.running') : t('calls.ms', { ms: row.durationMs }) }}</dd>
        <dt>{{ t('calls.sizes') }}</dt>
        <dd>{{ t('calls.sizesValue', { sent: formatBytes(row.requestBytes, locale), received: formatBytes(row.responseBytes, locale) }) }}</dd>
      </dl>

      <UAlert
        v-if="row.error"
        color="error"
        variant="subtle"
        icon="i-lucide-circle-x"
        :title="t('calls.error')"
        :description="row.error.message"
        data-test="call-error"
      />

      <template v-if="detail">
        <p
          v-if="!detail.request && !detail.response"
          class="text-[var(--ui-text-muted)]"
          data-test="not-recorded"
        >
          {{ t('calls.notRecorded') }}
        </p>
        <div
          v-else
          class="grid gap-4 lg:grid-cols-2"
        >
          <section class="min-w-0 space-y-1">
            <h3 class="font-semibold">
              {{ t('calls.request') }}
            </h3>
            <JsonView
              v-if="detail.request"
              :payload="detail.request"
              data-test="request"
            />
            <p
              v-else
              class="text-[var(--ui-text-muted)]"
            >
              {{ t('calls.none') }}
            </p>
          </section>
          <section class="min-w-0 space-y-1">
            <h3 class="font-semibold">
              {{ t('calls.response') }}
            </h3>
            <JsonView
              v-if="detail.response"
              :payload="detail.response"
              data-test="response"
            />
            <p
              v-else
              class="text-[var(--ui-text-muted)]"
            >
              {{ row.outcome === 'inFlight' ? t('calls.running') : t('calls.none') }}
            </p>
          </section>
        </div>

        <UButton
          v-if="detail.curl"
          size="xs"
          color="neutral"
          variant="outline"
          icon="i-lucide-terminal"
          data-test="copy-curl"
          @click="copyCurl"
        >
          {{ t('calls.copyCurl') }}
        </UButton>

        <section
          v-if="detail.frames"
          class="space-y-1"
        >
          <h3 class="font-semibold">
            {{ t('calls.frames.title') }}
          </h3>
          <FrameList
            :frames="detail.frames"
            :dropped="detail.droppedFrames"
          />
        </section>
      </template>
    </template>
  </div>
</template>
