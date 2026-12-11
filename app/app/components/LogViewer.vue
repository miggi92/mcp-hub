<script setup lang="ts">
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { LogLine } from '~/types/generated/LogLine'
import { hubInvoke, toHubError } from '~/utils/hub'

const props = defineProps<{ serverId: string }>()
const { t } = useI18n()

/** Lines kept while the page is open; the hub itself keeps the last 100. */
const KEPT = 1000
const lines = ref<string[]>([])
const problem = ref<string | null>(null)
const follow = ref(true)
const filter = ref('')
const box = ref<HTMLElement | null>(null)
let unlisten: UnlistenFn | null = null

const shown = computed(() => {
  const needle = filter.value.toLowerCase()
  return needle ? lines.value.filter(l => l.toLowerCase().includes(needle)) : lines.value
})

watch(shown, async () => {
  if (!follow.value) return
  await nextTick()
  box.value?.scrollTo({ top: box.value.scrollHeight })
})

onMounted(async () => {
  try {
    unlisten = await listen<LogLine>('server:log', (event) => {
      if (event.payload.id !== props.serverId) return
      lines.value.push(event.payload.line)
      if (lines.value.length > KEPT) lines.value.splice(0, lines.value.length - KEPT)
    })
    lines.value = [...await hubInvoke<string[]>('servers_logs', { id: props.serverId }), ...lines.value]
  }
  catch (e) {
    problem.value = toHubError(e).message
  }
})

onBeforeUnmount(() => unlisten?.())
</script>

<template>
  <div class="space-y-2">
    <div class="flex items-center gap-3">
      <UInput
        v-model="filter"
        size="sm"
        icon="i-lucide-search"
        :placeholder="t('logs.filter')"
      />
      <USwitch
        v-model="follow"
        size="sm"
        :label="t('logs.follow')"
      />
    </div>
    <p class="text-xs text-[var(--ui-text-muted)]">
      {{ t('logs.note') }}
    </p>
    <p
      v-if="problem"
      class="text-sm text-[var(--ui-error)]"
    >
      {{ problem }}
    </p>
    <div
      ref="box"
      class="h-96 overflow-auto rounded bg-[var(--ui-bg-elevated)] p-2 font-mono text-xs"
      data-test="log-lines"
    >
      <p
        v-if="!shown.length"
        class="text-[var(--ui-text-muted)]"
      >
        {{ t('logs.empty') }}
      </p>
      <div
        v-for="(line, index) in shown"
        :key="index"
        class="whitespace-pre-wrap break-words"
      >
        {{ line }}
      </div>
    </div>
  </div>
</template>
