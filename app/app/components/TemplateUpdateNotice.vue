<script setup lang="ts">
/**
 * "Template updated" (CATALOG.md §5, ADR-0049): the catalog has a newer
 * version of the template this server was built from. Nothing changes until
 * the person reviews it; `compact` is the card's one-line form.
 */
const props = defineProps<{ serverId: string, compact?: boolean }>()
const { t } = useI18n()
const catalog = useCatalogStore()
onMounted(() => catalog.follow())
const update = computed(() => catalog.updates[props.serverId] ?? null)
const to = computed(() => update.value
  ? `/catalog/${update.value.sourceId}/${update.value.entryId}?server=${props.serverId}`
  : '')
</script>

<template>
  <template v-if="update">
    <UButton
      v-if="compact"
      :to="to"
      size="xs"
      color="info"
      variant="subtle"
      icon="i-lucide-git-compare"
      data-test="template-update"
    >
      {{ t('update.badge', { version: update.to }) }}
    </UButton>
    <UAlert
      v-else
      color="info"
      variant="subtle"
      icon="i-lucide-git-compare"
      :title="t('update.available', { from: update.from, to: update.to })"
      :description="t('update.availableText')"
      data-test="template-update"
    >
      <template #actions>
        <UButton
          :to="to"
          size="sm"
          variant="outline"
        >
          {{ t('update.reviewChanges') }}
        </UButton>
      </template>
    </UAlert>
  </template>
</template>
