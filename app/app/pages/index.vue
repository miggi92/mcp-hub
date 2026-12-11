<script setup lang="ts">
const { t } = useI18n()
</script>

<template>
  <UContainer class="py-12">
    <div class="max-w-xl space-y-3">
      <h1 class="text-2xl font-semibold">
        {{ t('home.title') }}
      </h1>
      <p class="text-[var(--ui-text-muted)]">
        {{ t('home.next') }}
      </p>
    </div>
  </UContainer>
</template>
