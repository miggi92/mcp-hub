<script setup lang="ts">
const { t } = useI18n()
const route = useRoute()

/** From `/clients`: that client's servers to import (ADR-0044). */
const from = computed(() => typeof route.query.from === 'string' ? route.query.from : undefined)
const tab = ref(from.value ? 'import' : 'catalog')
const tabs = computed(() => [
  { label: t('form.tabs.catalog'), value: 'catalog', slot: 'catalog' as const },
  { label: t('form.tabs.manual'), value: 'manual', slot: 'manual' as const },
  { label: t('form.tabs.import'), value: 'import', slot: 'import' as const },
])

async function saved(id: string) {
  // The detail page shows the start and its handshake as they happen.
  await navigateTo(`/servers/${id}`)
}
</script>

<template>
  <UContainer class="space-y-4 py-6">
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
      {{ t('form.newTitle') }}
    </h1>
    <UTabs
      v-model="tab"
      :items="tabs"
      variant="link"
    >
      <template #catalog>
        <div class="pt-3">
          <CatalogList />
        </div>
      </template>
      <template #manual>
        <div class="space-y-4 pt-3">
          <p class="text-sm text-[var(--ui-text-muted)]">
            {{ t('form.newText') }}
          </p>
          <ServerForm @saved="saved" />
        </div>
      </template>
      <template #import>
        <div class="pt-3">
          <ImportServers :from="from" />
        </div>
      </template>
    </UTabs>
  </UContainer>
</template>
