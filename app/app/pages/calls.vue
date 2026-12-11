<script setup lang="ts">
/** Every call across all servers: what Claude sent, and what came back. */
const { t } = useI18n()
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
    <CallLog />
  </UContainer>
</template>
