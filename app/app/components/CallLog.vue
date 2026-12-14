<script setup lang="ts">
import type { CallKind } from '~/types/generated/CallKind'
import type { CallLogStatus } from '~/types/generated/CallLogStatus'
import type { CallOutcome } from '~/types/generated/CallOutcome'
import type { CallRow } from '~/types/generated/CallRow'
import type { FrameView } from '~/types/generated/FrameView'
import { formatBytes } from '~/utils/bytes'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * The call log: every call, or one server's, live and filterable, with the
 * level it records at and how full it is always in view (FRONTEND.md §4).
 */
/** `client`: only the calls of clients that gave this name (ADR-0044). */
const props = defineProps<{ serverId?: string, client?: string }>()
const { t, locale } = useI18n()
const calls = useCallsStore()
const servers = useServersStore()
const { run, busy } = useHubAction()
const toast = useToast()

/** Rows drawn at once; older ones on request. */
const PAGE = 200

const status = ref<CallLogStatus | null>(null)
const statusProblem = ref<HubError | null>(null)
const stream = ref<FrameView[] | null>(null)
const selected = ref<string | null>(null)
const open = computed({
  get: () => selected.value !== null,
  set: (now) => { if (!now) selected.value = null },
})

const search = ref('')
const server = ref<string>('all')
const outcome = ref<string>('all')
const kind = ref<string>('all')
const origin = ref<string>('all')
const following = ref(true)
/** While not following: the newest call shown. */
const frozenAt = ref<string | null>(null)
const shownCount = ref(PAGE)

async function loadStatus() {
  try {
    status.value = await hubInvoke<CallLogStatus>('calls_status', { serverId: props.serverId ?? null })
    statusProblem.value = null
  }
  catch (e) {
    statusProblem.value = toHubError(e)
  }
}

async function loadStream() {
  if (!props.serverId) return
  try {
    stream.value = await hubInvoke<FrameView[]>('calls_stream', { serverId: props.serverId })
  }
  catch {
    stream.value = null
  }
}

let pending: ReturnType<typeof setTimeout> | null = null
watch(() => calls.changes, () => {
  pending ??= setTimeout(() => {
    pending = null
    loadStatus()
  }, 500)
})
onBeforeUnmount(() => {
  if (pending) clearTimeout(pending)
})

onMounted(async () => {
  await Promise.all([calls.follow(), servers.follow(), loadStatus()])
  await loadStream()
})

watch(following, (now) => {
  frozenAt.value = now ? null : (calls.rows[0]?.id ?? '')
})

const matching = computed(() => {
  const needle = search.value.trim().toLowerCase()
  return calls.rows.filter((row: CallRow) => {
    if (props.serverId && row.serverId !== props.serverId) return false
    if (!props.serverId && server.value !== 'all' && row.serverId !== server.value) return false
    if (outcome.value !== 'all' && row.outcome !== outcome.value) return false
    if (kind.value !== 'all' && row.kind !== kind.value) return false
    if (origin.value !== 'all' && row.origin.kind !== origin.value) return false
    if (props.client && !(row.origin.kind === 'client' && row.origin.clientName === props.client)) return false
    if (needle) {
      const haystack = [row.alias, row.method, row.target, row.originalTarget, row.error?.message]
        .filter(Boolean).join(' ').toLowerCase()
      if (!haystack.includes(needle)) return false
    }
    return true
  })
})
const frozen = computed(() => frozenAt.value === null
  ? matching.value
  : matching.value.filter(row => row.id <= frozenAt.value!))
const waiting = computed(() => matching.value.length - frozen.value.length)
const shown = computed(() => frozen.value.slice(0, shownCount.value))

const all = { label: t('calls.filter.all'), value: 'all' }
const serverItems = computed(() => [
  all,
  ...servers.list.map(s => ({ label: s.displayName ?? s.alias, value: s.id })),
])
const outcomeItems = computed(() => [all, ...(['inFlight', 'ok', 'toolError', 'protocolError', 'timeout', 'cancelled', 'transportError'] as CallOutcome[])
  .map(value => ({ label: t(`calls.outcome.${value}`), value }))])
const kindItems = computed(() => [all, ...(['toolCall', 'resourceRead', 'promptGet', 'listTools', 'ping', 'initialize', 'other'] as CallKind[])
  .map(value => ({ label: t(`calls.kind.${value}`), value }))])
const originItems = computed(() => [all, ...(['client', 'manual', 'hub'] as const)
  .map(value => ({ label: t(`calls.origin.${value}`), value }))])

const recordsPayloads = computed(() => status.value && (status.value.level === 'full' || status.value.level === 'trace'))

function time(iso: string) {
  return new Date(iso).toLocaleTimeString(locale.value)
}

/** A call of an earlier run may be days old. */
function date(iso: string) {
  return new Date(iso).toLocaleString(locale.value)
}

async function recordPayloads() {
  await run(async () => {
    status.value = await hubInvoke<CallLogStatus>('calls_set_capture_level', {
      serverId: props.serverId ?? null,
      level: 'full',
    })
  })
}

const clearing = ref(false)
async function clear() {
  const ok = await run(() => calls.clear(props.serverId ?? null), t('calls.cleared'))
  if (ok) {
    clearing.value = false
    await Promise.all([loadStatus(), loadStream()])
  }
}

const exporting = ref(false)
const withPayloads = ref(false)
async function exportCalls() {
  await run(async () => {
    const path = await hubInvoke<string | null>('calls_export', {
      query: { serverId: props.serverId ?? null, after: null, limit: null },
      includePayloads: withPayloads.value,
    })
    exporting.value = false
    if (path) toast.add({ title: t('calls.export.done'), description: path, color: 'success' })
  })
}
</script>

<template>
  <div
    class="space-y-3"
    data-test="call-log"
  >
    <UAlert
      v-if="statusProblem"
      color="error"
      variant="subtle"
      :title="statusProblem.message"
      :description="statusProblem.detail ?? undefined"
    />

    <div
      v-if="status"
      class="flex flex-wrap items-end gap-4"
    >
      <CaptureLevelSelect
        :status="status"
        :server-id="serverId"
        @changed="status = $event; loadStream()"
      />
      <CallLogDisk
        v-if="serverId && status.disk"
        :status="status"
        :server-id="serverId"
        @changed="status = $event"
      />
      <p
        class="text-sm text-[var(--ui-text-muted)]"
        data-test="call-usage"
      >
        {{ t('calls.usage', { count: status.entries, size: formatBytes(status.bytes, locale), max: formatBytes(status.maxBytes, locale) }, status.entries) }}
        <template v-if="status.maxEntries !== null">
          · {{ t('calls.usageEntries', { max: status.maxEntries }) }}
        </template>
        <template v-if="status.pinned">
          · {{ t('calls.pinned', { count: status.pinned }, status.pinned) }}<template v-if="status.maxPinned !== null">
            {{ t('calls.ofMax', { max: status.maxPinned }) }}
          </template>
        </template>
      </p>
      <div class="ms-auto flex gap-2">
        <UButton
          size="sm"
          color="neutral"
          variant="outline"
          icon="i-lucide-download"
          data-test="export"
          @click="exporting = true"
        >
          {{ t('calls.export.button') }}
        </UButton>
        <UButton
          size="sm"
          color="neutral"
          variant="outline"
          icon="i-lucide-eraser"
          data-test="clear"
          @click="clearing = true"
        >
          {{ t('calls.clear') }}
        </UButton>
      </div>
    </div>

    <UAlert
      v-if="status && !recordsPayloads"
      color="info"
      variant="subtle"
      icon="i-lucide-info"
      :title="status.level === 'off' ? t('calls.offTitle') : t('calls.summaryTitle')"
      :description="status.level === 'off' ? t('calls.offText') : t('calls.summaryText')"
      :actions="[{ label: t('calls.recordPayloads'), color: 'neutral', variant: 'outline', onClick: recordPayloads }]"
      data-test="payloads-not-recorded"
    />

    <div class="flex flex-wrap items-center gap-2">
      <UInput
        v-model="search"
        size="sm"
        icon="i-lucide-search"
        :placeholder="t('calls.filter.search')"
        data-test="call-search"
      />
      <USelect
        v-if="!serverId"
        v-model="server"
        size="sm"
        :items="serverItems"
        class="w-40"
        :aria-label="t('calls.server')"
      />
      <USelect
        v-model="outcome"
        size="sm"
        :items="outcomeItems"
        class="w-40"
        :aria-label="t('calls.filter.outcome')"
        data-test="filter-outcome"
      />
      <USelect
        v-model="kind"
        size="sm"
        :items="kindItems"
        class="w-40"
        :aria-label="t('calls.filter.kind')"
      />
      <USelect
        v-model="origin"
        size="sm"
        :items="originItems"
        class="w-36"
        :aria-label="t('calls.filter.origin')"
      />
      <USwitch
        v-model="following"
        size="sm"
        :label="t('calls.follow')"
        data-test="follow"
      />
      <UButton
        v-if="waiting"
        size="xs"
        color="info"
        variant="subtle"
        data-test="new-calls"
        @click="following = true"
      >
        {{ t('calls.newCalls', { count: waiting }, waiting) }}
      </UButton>
    </div>

    <UAlert
      v-if="calls.error"
      color="error"
      variant="subtle"
      :title="calls.error.message"
      :description="calls.error.detail ?? undefined"
    />

    <div class="overflow-x-auto rounded border border-[var(--ui-border)]">
      <table class="w-full text-left text-sm">
        <thead class="bg-[var(--ui-bg-elevated)] text-xs text-[var(--ui-text-muted)]">
          <tr>
            <th class="px-2 py-1">
              {{ t('calls.time') }}
            </th>
            <th
              v-if="!serverId"
              class="px-2 py-1"
            >
              {{ t('calls.server') }}
            </th>
            <th class="px-2 py-1">
              {{ t('calls.what') }}
            </th>
            <th class="px-2 py-1">
              {{ t('calls.origin.label') }}
            </th>
            <th class="px-2 py-1 text-right">
              {{ t('calls.duration') }}
            </th>
            <th class="px-2 py-1">
              {{ t('calls.outcome.label') }}
            </th>
            <th class="px-2 py-1 text-right">
              {{ t('calls.sizes') }}
            </th>
            <th class="px-2 py-1">
              <span class="sr-only">{{ t('calls.pin') }}</span>
            </th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="row in shown"
            :key="row.id"
            class="cursor-pointer border-t border-[var(--ui-border)] hover:bg-[var(--ui-bg-elevated)]"
            data-test="call-row"
            @click="selected = row.id"
          >
            <td class="whitespace-nowrap px-2 py-1 font-mono text-xs">
              {{ row.restored ? date(row.startedAt) : time(row.startedAt) }}
              <UBadge
                v-if="row.restored"
                size="sm"
                color="neutral"
                variant="subtle"
                class="ms-1 font-sans"
                :title="t('calls.restoredHint')"
                data-test="restored"
              >
                {{ t('calls.restored') }}
              </UBadge>
            </td>
            <td
              v-if="!serverId"
              class="px-2 py-1"
            >
              {{ row.alias }}
            </td>
            <td class="px-2 py-1">
              <code class="font-mono">{{ row.target ?? row.method }}</code>
              <span
                v-if="row.target"
                class="ms-2 text-xs text-[var(--ui-text-muted)]"
              >{{ row.method }}</span>
            </td>
            <td class="px-2 py-1 text-xs">
              {{ row.origin.kind === 'client' ? (row.origin.clientName ?? t('calls.origin.client')) : t(`calls.origin.${row.origin.kind}`) }}
            </td>
            <td class="whitespace-nowrap px-2 py-1 text-right font-mono text-xs">
              {{ row.durationMs === null ? '…' : t('calls.ms', { ms: row.durationMs }) }}
            </td>
            <td class="px-2 py-1">
              <CallOutcomeBadge :outcome="row.outcome" />
            </td>
            <td class="whitespace-nowrap px-2 py-1 text-right font-mono text-xs">
              {{ formatBytes(row.requestBytes, locale) }} / {{ formatBytes(row.responseBytes, locale) }}
            </td>
            <td class="px-2 py-1">
              <UIcon
                v-if="row.pinned"
                name="i-lucide-pin"
                :aria-label="t('calls.pinnedOne')"
              />
            </td>
          </tr>
        </tbody>
      </table>
      <p
        v-if="!shown.length"
        class="p-3 text-sm text-[var(--ui-text-muted)]"
        data-test="calls-empty"
      >
        {{ calls.rows.length ? t('calls.noMatch') : t('calls.empty') }}
      </p>
    </div>
    <UButton
      v-if="frozen.length > shown.length"
      size="xs"
      color="neutral"
      variant="ghost"
      @click="shownCount += PAGE"
    >
      {{ t('calls.older', { count: frozen.length - shown.length }, frozen.length - shown.length) }}
    </UButton>

    <section
      v-if="serverId && stream && (stream.length || status?.level === 'trace')"
      class="space-y-2"
      data-test="stream"
    >
      <div class="flex items-center gap-2">
        <h2 class="font-semibold">
          {{ t('calls.stream.title') }}
        </h2>
        <UButton
          size="xs"
          color="neutral"
          variant="ghost"
          icon="i-lucide-refresh-cw"
          @click="loadStream"
        >
          {{ t('calls.stream.refresh') }}
        </UButton>
      </div>
      <p class="text-xs text-[var(--ui-text-muted)]">
        {{ t('calls.stream.note') }}
      </p>
      <FrameList :frames="stream" />
    </section>

    <USlideover
      v-model:open="open"
      :title="t('calls.detailTitle')"
      :ui="{ content: 'max-w-4xl' }"
    >
      <template #body>
        <CallDetail
          v-if="selected"
          :call-id="selected"
        />
      </template>
    </USlideover>

    <UModal
      v-model:open="clearing"
      :title="serverId ? t('calls.clearServerTitle') : t('calls.clearTitle')"
      :description="t('calls.clearText')"
    >
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="clearing = false"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            color="warning"
            :loading="busy"
            data-test="confirm-clear"
            @click="clear"
          >
            {{ t('calls.clear') }}
          </UButton>
        </div>
      </template>
    </UModal>

    <UModal
      v-model:open="exporting"
      :title="t('calls.export.title')"
      :description="t('calls.export.text')"
    >
      <template #body>
        <UCheckbox
          v-model="withPayloads"
          :label="t('calls.export.payloads')"
          :description="t('calls.export.payloadsHint')"
          data-test="export-payloads"
        />
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="exporting = false"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            :loading="busy"
            icon="i-lucide-download"
            data-test="confirm-export"
            @click="exportCalls"
          >
            {{ t('calls.export.save') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </div>
</template>
