<script setup lang="ts">
import type { CallLogStatus } from '~/types/generated/CallLogStatus'
import type { CaptureLevel } from '~/types/generated/CaptureLevel'
import { hubInvoke } from '~/utils/hub'

/**
 * What the call log records: the default, or one server's own level with
 * "default" as a choice (FRONTEND.md §5). Applies at once, without a
 * restart, and is written to config.json.
 */
const props = defineProps<{
  status: CallLogStatus
  serverId?: string
}>()
const emit = defineEmits<{ changed: [status: CallLogStatus] }>()
const { t } = useI18n()
const { run, busy } = useHubAction()

const DEFAULT = 'default'
const levels = ['off', 'summary', 'full', 'trace'] as const

const items = computed(() => [
  ...(props.serverId
    ? [{ label: t('calls.level.default', { level: t(`settings.capture.${props.status.defaultLevel}`) }), value: DEFAULT }]
    : []),
  ...levels.map(level => ({ label: t(`settings.capture.${level}`), value: level })),
])

const chosen = computed(() => props.serverId ? (props.status.serverLevel ?? DEFAULT) : props.status.defaultLevel)

async function choose(value: string) {
  if (value === chosen.value) return
  const level = value === DEFAULT ? null : value as CaptureLevel
  await run(async () => {
    emit('changed', await hubInvoke<CallLogStatus>('calls_set_capture_level', {
      serverId: props.serverId ?? null,
      level,
    }))
  })
}
</script>

<template>
  <UFormField
    :label="serverId ? t('calls.level.server') : t('calls.level.global')"
    :help="t(`settings.captureHelp.${status.level}`)"
  >
    <USelect
      :model-value="chosen"
      :items="items"
      :loading="busy"
      class="w-56"
      data-test="capture-level"
      @update:model-value="choose"
    />
  </UFormField>
</template>
