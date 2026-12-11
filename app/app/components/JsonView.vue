<script setup lang="ts">
import type { PayloadView } from '~/types/generated/PayloadView'
import { formatBytes } from '~/utils/bytes'

/**
 * A payload as kept: foldable when whole, its start as text when cut. Cutting
 * and masking are said, never silent (FRONTEND.md §4).
 */
const props = defineProps<{
  payload: PayloadView
  dataTest?: string
}>()
const { t, locale } = useI18n()
const toast = useToast()

const cut = computed(() => props.payload.truncatedBytes > 0)
// Kept as text: cut, or no longer JSON once a value was masked.
const asText = computed(() => typeof props.payload.json === 'string')
const text = computed(() => typeof props.payload.json === 'string'
  ? props.payload.json
  : JSON.stringify(props.payload.json, null, 2))

async function copy() {
  await navigator.clipboard.writeText(text.value)
  toast.add({ title: t('calls.copied'), color: 'success' })
}
</script>

<template>
  <div
    class="space-y-1"
    :data-test="dataTest"
  >
    <div class="flex flex-wrap items-center gap-2">
      <UBadge
        v-if="cut"
        size="sm"
        color="warning"
        variant="subtle"
        icon="i-lucide-scissors"
        data-test="truncated"
      >
        {{ t('calls.truncated', { size: formatBytes(payload.truncatedBytes, locale) }) }}
      </UBadge>
      <UBadge
        v-if="payload.redactions"
        size="sm"
        color="warning"
        variant="subtle"
        icon="i-lucide-eye-off"
        data-test="redactions"
      >
        {{ t('calls.redactions', { count: payload.redactions }, payload.redactions) }}
      </UBadge>
      <UButton
        size="xs"
        color="neutral"
        variant="ghost"
        icon="i-lucide-copy"
        class="ms-auto"
        @click="copy"
      >
        {{ t('calls.copyJson') }}
      </UButton>
    </div>
    <div class="max-h-96 overflow-auto rounded bg-[var(--ui-bg-elevated)] p-2 font-mono text-xs">
      <template v-if="asText">
        <pre class="whitespace-pre-wrap break-all">{{ text }}</pre>
        <p
          v-if="cut"
          class="mt-1 text-[var(--ui-warning)]"
        >
          {{ t('calls.truncatedMarker', { size: formatBytes(payload.truncatedBytes, locale) }) }}
        </p>
      </template>
      <JsonNode
        v-else
        :value="payload.json"
        class="-ms-3"
      />
    </div>
  </div>
</template>
