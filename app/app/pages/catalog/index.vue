<script setup lang="ts">
const { t } = useI18n()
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
      {{ t('catalog.title') }}
    </h1>
    <p class="text-sm text-[var(--ui-text-muted)]">
      {{ t('catalog.intro') }}
    </p>
    <CatalogList />
  </UContainer>
</template>
