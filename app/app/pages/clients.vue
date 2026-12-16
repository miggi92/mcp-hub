<script setup lang="ts">
import type { ClientView } from '~/types/generated/ClientView'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'
import { relativeTime } from '~/utils/time'

/**
 * Which clients are connected right now, and Claude Desktop, Claude Code,
 * GitHub Copilot in VS Code and the GitHub Copilot app with the hub installed
 * or not (FRONTEND.md §2, ADR-0044, ADR-0063, ADR-0064).
 */
const { t, locale } = useI18n()
const clients = useClientsStore()

const detected = ref<ClientView[]>([])
const detectProblem = ref<HubError | null>(null)

async function detect() {
  try {
    detected.value = await hubInvoke<ClientView[]>('clients_detect')
    detectProblem.value = null
  }
  catch (e) {
    detectProblem.value = toHubError(e)
  }
}

const bridgeMissing = computed(() => detected.value.length > 0 && detected.value[0]!.bridge === null)

// A client may write its file while this page is open: read it again when
// the window comes back.
function onFocus() {
  void detect()
}

onMounted(() => {
  void clients.follow()
  void detect()
  window.addEventListener('focus', onFocus)
})
onBeforeUnmount(() => window.removeEventListener('focus', onFocus))
</script>

<template>
  <UContainer class="space-y-6 py-6">
    <div class="flex items-center gap-3">
      <UButton
        to="/"
        size="xs"
        color="neutral"
        variant="ghost"
        icon="i-lucide-chevron-left"
      >
        {{ t('detail.back') }}
      </UButton>
      <h1 class="text-xl font-semibold">
        {{ t('clients.title') }}
      </h1>
    </div>

    <section
      class="space-y-2"
      aria-labelledby="connected-heading"
    >
      <h2
        id="connected-heading"
        class="font-medium"
      >
        {{ t('clients.connectedTitle') }}
      </h2>
      <UAlert
        v-if="clients.error"
        color="error"
        variant="subtle"
        :title="clients.error.message"
        :description="clients.error.detail ?? undefined"
      />
      <p
        v-else-if="clients.loaded && clients.connected.length === 0"
        class="text-sm text-[var(--ui-text-muted)]"
        data-test="connected-none"
      >
        {{ t('clients.connectedNone') }}
      </p>
      <ul
        v-else
        class="divide-y divide-[var(--ui-border)] rounded border border-[var(--ui-border)]"
        aria-live="polite"
      >
        <li
          v-for="client in clients.connected"
          :key="client.id"
          class="flex flex-wrap items-center gap-x-4 gap-y-1 px-3 py-2 text-sm"
          data-test="connected"
        >
          <span class="font-medium">{{ client.name ?? t('clients.unnamed') }}</span>
          <span
            v-if="client.version"
            class="text-[var(--ui-text-muted)]"
          >{{ client.version }}</span>
          <span
            class="text-[var(--ui-text-muted)]"
            :title="new Date(client.connectedAt).toLocaleString(locale)"
          >{{ t('clients.since', { when: relativeTime(client.connectedAt, locale) }) }}</span>
          <span class="ms-auto">{{ t('clients.calls', { count: client.calls }, client.calls) }}</span>
          <UButton
            v-if="client.name"
            size="xs"
            color="neutral"
            variant="ghost"
            icon="i-lucide-activity"
            :to="{ path: '/calls', query: { client: client.name } }"
          >
            {{ t('clients.showCalls') }}
          </UButton>
        </li>
      </ul>
    </section>

    <section
      class="space-y-3"
      aria-labelledby="installed-heading"
    >
      <h2
        id="installed-heading"
        class="font-medium"
      >
        {{ t('clients.installedTitle') }}
      </h2>
      <UAlert
        v-if="detectProblem"
        color="error"
        variant="subtle"
        :title="detectProblem.message"
        :description="detectProblem.detail ?? undefined"
      />
      <UAlert
        v-if="bridgeMissing"
        color="warning"
        variant="subtle"
        icon="i-lucide-file-warning"
        :title="t('clients.noBridgeTitle')"
        :description="t('clients.noBridgeText')"
        data-test="no-bridge"
      />
      <ClientCard
        v-for="client in detected"
        :key="client.id"
        :client="client"
        @changed="detect"
      />
    </section>
  </UContainer>
</template>
