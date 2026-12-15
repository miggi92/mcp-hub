<script setup lang="ts">
import type { ServerSummary } from '~/types/generated/ServerSummary'
import { stateHelp } from '~/utils/help'
import { relativeTime } from '~/utils/time'

defineProps<{ server: ServerSummary }>()
const { t, locale } = useI18n()
const unlock = useUnlockDialog()
</script>

<template>
  <AuthBlockNotice
    v-if="server.status === 'authBlocked'"
    :server="server"
  />
  <ReachabilityNotice
    v-else-if="server.status === 'unreachable'"
    :server="server"
  />
  <SignInNotice
    v-else-if="server.status === 'needsAuth'"
    :server="server"
  />
  <UAlert
    v-else-if="server.status === 'needsUnlock'"
    color="warning"
    variant="subtle"
    icon="i-lucide-lock"
    :title="t('unlock.waiting')"
  >
    <template #description>
      <UButton
        size="xs"
        data-test="unlock"
        @click="unlock.show()"
      >
        {{ t('unlock.action') }}
      </UButton>
    </template>
  </UAlert>
  <div
    v-else-if="server.status === 'failed' && server.lastError"
    class="space-y-1 text-sm"
    data-test="failure"
  >
    <!-- A one-line reading first, then the error as it was, never replaced (BACKEND.md §4). -->
    <p class="font-medium">
      {{ server.nextRetryAt
        ? t('failure.retrying', { when: relativeTime(server.nextRetryAt, locale) })
        : t('failure.givenUp', { count: server.consecutiveFailures }, server.consecutiveFailures) }}
    </p>
    <pre class="whitespace-pre-wrap break-words font-mono text-xs text-[var(--ui-error)]">{{ server.lastError.message }}</pre>
    <pre
      v-if="server.recentStderr.length"
      class="max-h-32 overflow-auto whitespace-pre-wrap break-words rounded bg-[var(--ui-bg-elevated)] p-2 font-mono text-xs"
    >{{ server.recentStderr.join('\n') }}</pre>
  </div>
  <HelpLink
    v-if="stateHelp(server.status)"
    :to="stateHelp(server.status)!"
  />
</template>
