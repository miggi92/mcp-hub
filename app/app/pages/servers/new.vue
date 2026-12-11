<script setup lang="ts">
const { t } = useI18n()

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
    <p class="text-sm text-[var(--ui-text-muted)]">
      {{ t('form.newText') }}
    </p>
    <ServerForm @saved="saved" />
  </UContainer>
</template>
