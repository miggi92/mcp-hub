<script setup lang="ts">
import type { ServerSummary } from '~/types/generated/ServerSummary'

const props = defineProps<{ server: ServerSummary }>()
const { t } = useI18n()
const servers = useServersStore()
const { run, busy } = useHubAction()

const attempts = computed(() => props.server.login?.failedAttempts ?? 0)
</script>

<template>
  <UAlert
    color="error"
    variant="subtle"
    icon="i-lucide-shield-alert"
    :title="t('auth.blocked.title', { count: attempts }, attempts)"
    data-test="auth-block"
  >
    <template #description>
      <div class="space-y-2">
        <p v-if="server.login?.accountLocksAfter">
          {{ t('auth.blocked.limit', { count: server.login.accountLocksAfter }, server.login.accountLocksAfter) }}
        </p>
        <p v-if="server.login?.reason">
          {{ t('auth.blocked.reason') }} <code class="font-mono">{{ server.login.reason }}</code>
        </p>
        <p class="font-medium">
          {{ t('auth.blocked.fix') }}
        </p>
        <p class="text-xs">
          {{ t('auth.blocked.fixHint') }}
        </p>
        <UButton
          :to="`/servers/${server.id}/edit`"
          size="xs"
          icon="i-lucide-key-round"
          class="me-2"
          data-test="fix-login"
        >
          {{ t('auth.blocked.edit') }}
        </UButton>
        <UButton
          size="xs"
          color="neutral"
          variant="outline"
          :loading="busy"
          data-test="try-again"
          @click="run(() => servers.tryAgain(server.id))"
        >
          {{ t('auth.blocked.tryAgain') }}
        </UButton>
      </div>
    </template>
  </UAlert>
</template>
