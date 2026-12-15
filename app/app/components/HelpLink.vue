<script setup lang="ts">
/** A small "What does this mean?" link into the offline help. */
defineProps<{ to: string }>()
const { t } = useI18n()
</script>

<template>
  <UButton
    :to="to"
    size="xs"
    color="neutral"
    variant="link"
    icon="i-lucide-circle-help"
    class="px-0"
    data-test="help-link"
  >
    {{ t('help.what') }}
  </UButton>
</template>
