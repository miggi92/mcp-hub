<script setup lang="ts">
import type { ServerSummary } from '~/types/generated/ServerSummary'
import { relativeTime } from '~/utils/time'

defineProps<{ server: ServerSummary }>()
const { t, locale } = useI18n()
const servers = useServersStore()
const { run, busy } = useHubAction()
</script>

<template>
  <UAlert
    color="warning"
    variant="subtle"
    icon="i-lucide-wifi-off"
    :title="t('reach.title')"
    data-test="unreachable"
  >
    <template #description>
      <div class="space-y-1">
        <p
          v-if="server.probe?.hint"
          class="font-medium"
        >
          {{ server.probe.hint }}
        </p>
        <p v-if="server.probe">
          {{ t('reach.target') }} <code class="font-mono">{{ server.probe.target }}</code>
          <span v-if="server.probe.error"> · {{ server.probe.error }}</span>
        </p>
        <p v-if="server.probe?.nextProbeAt">
          {{ t('reach.next', { when: relativeTime(server.probe.nextProbeAt, locale) }) }}
        </p>
        <UButton
          size="xs"
          color="neutral"
          variant="outline"
          :loading="busy"
          @click="run(() => servers.restart(server.id))"
        >
          {{ t('reach.now') }}
        </UButton>
      </div>
    </template>
  </UAlert>
</template>
