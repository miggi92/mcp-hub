<script setup lang="ts">
import type { CallLogStatus } from '~/types/generated/CallLogStatus'
import { formatBytes } from '~/utils/bytes'
import { hubInvoke } from '~/utils/hub'

/**
 * Whether one server's calls are written to disk (ADR-0046). On asks first
 * and says what goes where; off asks whether the files go now or stay until
 * their retention ends.
 */
const props = defineProps<{ status: CallLogStatus, serverId: string }>()
const emit = defineEmits<{ changed: [status: CallLogStatus] }>()
const { t, locale } = useI18n()
const { run, busy } = useHubAction()

const disk = computed(() => props.status.disk)
const turningOn = ref(false)
const turningOff = ref(false)

function toggle(on: boolean) {
  if (on) turningOn.value = true
  else turningOff.value = true
}

async function set(enabled: boolean, deleteFiles: boolean) {
  const done = await run(async () => {
    emit('changed', await hubInvoke<CallLogStatus>('calls_set_persistence', {
      serverId: props.serverId,
      enabled,
      deleteFiles,
    }))
  }, enabled ? t('calls.disk.turnedOn') : t('calls.disk.turnedOff'))
  if (done) {
    turningOn.value = false
    turningOff.value = false
  }
}
</script>

<template>
  <div
    v-if="disk"
    class="space-y-1"
  >
    <USwitch
      :model-value="disk.writing"
      :disabled="!disk.dir || busy"
      :label="t('calls.disk.label')"
      data-test="call-disk"
      @update:model-value="toggle"
    />
    <p
      class="text-xs text-[var(--ui-text-muted)]"
      data-test="call-disk-note"
    >
      <template v-if="!disk.dir">
        {{ t('calls.disk.noDir') }}
      </template>
      <template v-else-if="disk.writing || disk.bytes">
        {{ t('calls.disk.onDisk', { size: formatBytes(disk.bytes, locale), days: disk.retentionDays }, disk.retentionDays) }}
      </template>
    </p>

    <UModal
      v-model:open="turningOn"
      :title="t('calls.disk.onTitle')"
      :description="t('calls.disk.onText')"
    >
      <template #body>
        <dl class="space-y-2 text-sm">
          <div>
            <dt class="text-[var(--ui-text-muted)]">
              {{ t('calls.disk.where') }}
            </dt>
            <dd><code class="font-mono break-all">{{ disk?.dir }}</code></dd>
          </div>
          <div>
            <dt class="text-[var(--ui-text-muted)]">
              {{ t('calls.disk.howLong') }}
            </dt>
            <dd>
              {{ t('calls.disk.kept', { days: disk?.retentionDays ?? 0, size: formatBytes(disk?.maxBytes ?? 0, locale) }, disk?.retentionDays ?? 0) }}
            </dd>
          </div>
        </dl>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="turningOn = false"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            color="warning"
            :loading="busy"
            data-test="confirm-disk-on"
            @click="set(true, false)"
          >
            {{ t('calls.disk.confirmOn') }}
          </UButton>
        </div>
      </template>
    </UModal>

    <UModal
      v-model:open="turningOff"
      :title="t('calls.disk.offTitle')"
      :description="t('calls.disk.offText', { size: formatBytes(disk?.bytes ?? 0, locale), days: disk?.retentionDays ?? 0 }, disk?.retentionDays ?? 0)"
    >
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="turningOff = false"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            color="neutral"
            variant="outline"
            :loading="busy"
            data-test="disk-off-keep"
            @click="set(false, false)"
          >
            {{ t('calls.disk.keep') }}
          </UButton>
          <UButton
            color="warning"
            :loading="busy"
            data-test="disk-off-delete"
            @click="set(false, true)"
          >
            {{ t('calls.disk.delete') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </div>
</template>
