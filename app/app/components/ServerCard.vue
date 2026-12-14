<script setup lang="ts">
import type { ServerSummary } from '~/types/generated/ServerSummary'

const props = defineProps<{ server: ServerSummary }>()
const { t } = useI18n()
const servers = useServersStore()
const { run, busy } = useHubAction()

const restartable = computed(() =>
  props.server.enabled && props.server.status !== 'authBlocked',
)
</script>

<template>
  <UCard
    :ui="{ body: 'space-y-3' }"
    data-test="server-card"
  >
    <div class="flex items-start justify-between gap-3">
      <div class="min-w-0">
        <NuxtLink
          :to="`/servers/${server.id}`"
          class="font-semibold hover:underline"
        >
          {{ server.displayName ?? server.alias }}
        </NuxtLink>
        <p class="truncate text-xs text-[var(--ui-text-muted)]">
          <UBadge
            size="sm"
            color="neutral"
            variant="outline"
          >
            {{ t(`server.transport.${server.transport}`) }}
          </UBadge>
          <code class="ms-1 font-mono">{{ server.target }}</code>
        </p>
      </div>
      <ServerStateBadge :status="server.status" />
    </div>

    <p
      v-if="server.counts"
      class="text-sm"
    >
      {{ t('server.tools', { count: server.counts.tools }, server.counts.tools) }}
    </p>

    <ServerProblem :server="server" />
    <TemplateUpdateNotice
      :server-id="server.id"
      compact
    />

    <div class="flex items-center gap-2">
      <USwitch
        :model-value="server.enabled"
        :label="t('server.enabled')"
        size="sm"
        data-test="enabled"
        @update:model-value="(on: boolean) => run(() => servers.setEnabled(server.id, on))"
      />
      <UButton
        v-if="restartable"
        size="xs"
        color="neutral"
        variant="ghost"
        icon="i-lucide-rotate-ccw"
        :loading="busy"
        @click="run(() => servers.restart(server.id))"
      >
        {{ t('server.restart') }}
      </UButton>
      <UButton
        size="xs"
        color="neutral"
        variant="ghost"
        class="ms-auto"
        :to="`/servers/${server.id}`"
        trailing-icon="i-lucide-chevron-right"
      >
        {{ t('server.details') }}
      </UButton>
    </div>
  </UCard>
</template>
