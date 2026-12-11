<script setup lang="ts">
/**
 * One JSON value, objects and arrays foldable. Every value is rendered as
 * text, never as markup: payloads come from servers and are untrusted.
 */
const props = withDefaults(defineProps<{
  value: unknown
  name?: string | number
  depth?: number
}>(), { name: undefined, depth: 0 })
const { t } = useI18n()

const nested = computed(() => props.value !== null && typeof props.value === 'object')
const entries = computed<Array<[string | number, unknown]>>(() => {
  if (Array.isArray(props.value)) return props.value.map((v, i) => [i, v])
  if (nested.value) return Object.entries(props.value as Record<string, unknown>)
  return []
})
const shape = computed(() => Array.isArray(props.value)
  ? `[ ${t('calls.json.items', { count: entries.value.length }, entries.value.length)} ]`
  : `{ ${t('calls.json.keys', { count: entries.value.length }, entries.value.length)} }`)
const text = computed(() => JSON.stringify(props.value))
const masked = computed(() => typeof props.value === 'string' && props.value.includes('[redacted]'))
const tone = computed(() => {
  switch (typeof props.value) {
    case 'string': return 'text-[var(--ui-success)]'
    case 'number': return 'text-[var(--ui-info)]'
    case 'boolean': return 'text-[var(--ui-warning)]'
    default: return 'text-[var(--ui-text-muted)]'
  }
})
</script>

<template>
  <details
    v-if="nested"
    :open="depth < 2"
    class="ps-3"
  >
    <summary class="cursor-pointer select-none">
      <span
        v-if="name !== undefined"
        class="text-[var(--ui-text-highlighted)]"
      >{{ typeof name === 'string' ? JSON.stringify(name) : name }}: </span>
      <span class="text-[var(--ui-text-muted)]">{{ shape }}</span>
    </summary>
    <JsonNode
      v-for="[key, child] in entries"
      :key="key"
      :name="key"
      :value="child"
      :depth="depth + 1"
    />
  </details>
  <div
    v-else
    class="ps-3 break-all"
  >
    <span
      v-if="name !== undefined"
      class="text-[var(--ui-text-highlighted)]"
    >{{ typeof name === 'string' ? JSON.stringify(name) : name }}: </span>
    <span :class="tone">{{ text }}</span>
    <UBadge
      v-if="masked"
      size="sm"
      color="warning"
      variant="subtle"
      class="ms-1"
    >
      {{ t('calls.masked') }}
    </UBadge>
  </div>
</template>
