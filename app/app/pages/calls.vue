<script setup lang="ts">
/** Every call across all servers: what Claude sent, and what came back. */
const { t } = useI18n()
const route = useRoute()
/** From `/clients`: one client's calls. */
const client = computed(() => typeof route.query.client === 'string' ? route.query.client : undefined)
</script>

<template>
  <UContainer class="space-y-4 py-6">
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
        {{ t('calls.title') }}
      </h1>
    </div>
    <div
      v-if="client"
      class="flex items-center gap-2 text-sm"
      data-test="client-filter"
    >
      <span>{{ t('calls.onlyClient', { name: client }) }}</span>
      <UButton
        to="/calls"
        size="xs"
        color="neutral"
        variant="ghost"
        icon="i-lucide-x"
      >
        {{ t('calls.allClients') }}
      </UButton>
    </div>
    <CallLog :client="client" />
  </UContainer>
</template>
