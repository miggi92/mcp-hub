<script setup lang="ts">
import type { HubStatus } from '~/types/generated/HubStatus'

const { t } = useI18n()
const { info, error } = useHubStatus()
const unlock = useUnlockDialog()
const updates = useUpdatesStore()

onMounted(() => void updates.follow())

// The one place a hub state gets its colour; the label always says it too,
// so nothing depends on seeing colour (FRONTEND.md §6, §7).
const colours: Record<HubStatus, 'success' | 'warning' | 'error' | 'neutral'> = {
  ready: 'success',
  locked: 'warning',
  degraded: 'error',
  stopped: 'neutral',
}
</script>

<template>
  <footer
    class="flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-[var(--ui-border)] px-4 py-1.5 text-xs"
    :aria-label="t('status.label')"
  >
    <div
      aria-live="polite"
      class="contents"
    >
      <template v-if="error">
        <UBadge
          color="error"
          variant="subtle"
        >
          {{ t('status.unreachable') }}
        </UBadge>
        <span class="font-mono">{{ error }}</span>
      </template>

      <template v-else-if="info">
        <UBadge
          :color="colours[info.state]"
          variant="subtle"
          data-test="state"
        >
          {{ t(`status.state.${info.state}`) }}
        </UBadge>

        <span v-if="info.problem">{{ info.problem }}</span>

        <template v-else>
          <span>{{ t('status.serving', { serving: info.serving, servers: info.servers }, info.servers) }}</span>
          <span v-if="info.needsAttention > 0">{{ t('status.attention', { count: info.needsAttention }, info.needsAttention) }}</span>
          <span v-if="info.state === 'locked'">{{ t('status.locked') }}</span>
          <UButton
            v-if="info.state === 'locked'"
            size="xs"
            icon="i-lucide-lock-open"
            data-test="status-unlock"
            @click="unlock.show()"
          >
            {{ t('unlock.action') }}
          </UButton>
          <span
            v-if="info.configIssue"
            :title="info.configIssue"
          >{{ t('status.configIssue') }}: {{ info.configIssue }}</span>
        </template>
      </template>
    </div>

    <NuxtLink
      v-if="info && !info.problem"
      to="/clients"
      class="ms-auto text-[var(--ui-text-muted)] underline-offset-2 hover:underline"
      data-test="status-clients"
    >
      {{ t('status.clients', { count: info.clients }, info.clients) }}
    </NuxtLink>
    <span
      v-if="info?.endpoint"
      :class="['text-[var(--ui-text-muted)]', { 'ms-auto': !info || !!info.problem }]"
    >
      {{ t('status.endpoint') }} <code class="font-mono">{{ info.endpoint }}</code>
    </span>
    <span
      v-if="info"
      class="text-[var(--ui-text-muted)]"
    >v{{ info.version }}</span>
    <NuxtLink
      to="/help"
      class="inline-flex items-center gap-1 text-[var(--ui-text-muted)] underline-offset-2 hover:underline"
      data-test="status-help"
    >
      <UIcon name="i-lucide-circle-help" />{{ t('help.title') }}
    </NuxtLink>
    <NuxtLink
      v-if="updates.status?.available"
      to="/settings#updates"
      data-test="status-update"
    >
      <UBadge
        color="info"
        variant="subtle"
        icon="i-lucide-circle-arrow-up"
      >
        {{ t('status.update', { version: updates.status.available.version }) }}
      </UBadge>
    </NuxtLink>
  </footer>
</template>
