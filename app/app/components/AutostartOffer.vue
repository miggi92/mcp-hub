<script setup lang="ts">
import type { AutostartStatus } from '~/types/generated/AutostartStatus'
import { hubInvoke, toHubError } from '~/utils/hub'

/**
 * Starting at login, offered once (ADR-0021, ADR-0045): the first time a
 * client that gave its name is connected. Any answer, closing the dialog
 * included, ends the offer; the switch stays in Settings. A development build
 * never offers it.
 */
const { t } = useI18n()
const clients = useClientsStore()
const status = ref<AutostartStatus | null>(null)
const open = ref(false)
const busy = ref(false)
const problem = ref<string | null>(null)
let answered = false

onMounted(async () => {
  try {
    status.value = await hubInvoke<AutostartStatus>('autostart_status')
  }
  catch {
    return
  }
  if (!status.value.available || status.value.offered || status.value.enabled) return
  void clients.follow()
})

const named = computed(() => clients.connected.find(c => c.name))

watch([named, status], () => {
  const s = status.value
  if (named.value && s && s.available && !s.offered && !s.enabled && !answered) open.value = true
}, { immediate: true })

async function answer(enable: boolean) {
  if (answered) return
  answered = true
  busy.value = true
  problem.value = null
  try {
    status.value = await hubInvoke<AutostartStatus>('autostart_answer', { enable })
    open.value = false
  }
  catch (e) {
    problem.value = toHubError(e).message
    answered = false
  }
  finally {
    busy.value = false
  }
}

// Closing the dialog is a no.
watch(open, (isOpen) => {
  if (!isOpen && !answered) void answer(false)
})
</script>

<template>
  <UModal
    v-model:open="open"
    :title="t('autostart.offerTitle')"
    :description="t('autostart.offerText', { client: named?.name ?? '' })"
  >
    <template #body>
      <p
        v-if="problem"
        class="text-sm text-[var(--ui-error)]"
        data-test="autostart-problem"
      >
        {{ problem }}
      </p>
      <p class="text-sm text-[var(--ui-text-muted)]">
        {{ t('autostart.offerLater') }}
      </p>
    </template>
    <template #footer>
      <div class="flex w-full justify-end gap-2">
        <UButton
          color="neutral"
          variant="ghost"
          :disabled="busy"
          data-test="autostart-no"
          @click="answer(false)"
        >
          {{ t('autostart.no') }}
        </UButton>
        <UButton
          :loading="busy"
          data-test="autostart-yes"
          @click="answer(true)"
        >
          {{ t('autostart.yes') }}
        </UButton>
      </div>
    </template>
  </UModal>
</template>
