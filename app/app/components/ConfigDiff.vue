<script setup lang="ts">
import type { ClientPlan } from '~/types/generated/ClientPlan'

/**
 * What a write to a client's config file changes: the hub's one entry before
 * and after. The file's other servers are named, never shown, since they can
 * hold credentials (ADR-0044).
 */
defineProps<{ plan: ClientPlan }>()
const { t } = useI18n()
</script>

<template>
  <div
    class="space-y-3 text-sm"
    data-test="config-diff"
  >
    <p>
      <span class="text-[var(--ui-text-muted)]">{{ t('clients.diff.file') }}</span>
      <code class="ms-1 break-all font-mono text-xs">{{ plan.file }}</code>
    </p>
    <p
      v-if="plan.createsFile"
      class="text-[var(--ui-text-muted)]"
    >
      {{ t('clients.diff.creates') }}
    </p>
    <p
      v-if="!plan.changes"
      data-test="diff-nothing"
    >
      {{ t('clients.diff.nothing') }}
    </p>
    <div
      v-else
      class="grid gap-3 sm:grid-cols-2"
    >
      <div>
        <div class="mb-1 text-xs font-medium text-[var(--ui-text-muted)]">
          {{ t('clients.diff.before') }}
        </div>
        <pre
          class="min-h-12 overflow-auto rounded border border-[var(--ui-border)] bg-[var(--ui-bg-muted)] p-2 font-mono text-xs"
          data-test="diff-before"
        >{{ plan.before ?? t('clients.diff.absent') }}</pre>
      </div>
      <div>
        <div class="mb-1 text-xs font-medium text-[var(--ui-text-muted)]">
          {{ t('clients.diff.after') }}
        </div>
        <pre
          class="min-h-12 overflow-auto rounded border border-[var(--ui-border)] bg-[var(--ui-bg-muted)] p-2 font-mono text-xs"
          data-test="diff-after"
        >{{ plan.after ?? t('clients.diff.absent') }}</pre>
      </div>
    </div>
    <p
      v-if="plan.otherServers.length > 0"
      class="text-[var(--ui-text-muted)]"
      data-test="diff-others"
    >
      {{ t('clients.diff.others', { names: plan.otherServers.join(', ') }, plan.otherServers.length) }}
    </p>
    <p class="text-[var(--ui-text-muted)]">
      {{ t('clients.diff.backup') }}
    </p>
  </div>
</template>
