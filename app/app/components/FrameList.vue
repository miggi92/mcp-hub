<script setup lang="ts">
import type { FrameView } from '~/types/generated/FrameView'
import { formatBytes } from '~/utils/bytes'

/** Raw JSON-RPC frames, oldest first, as kept at `trace` (ADR-0042). */
defineProps<{
  frames: FrameView[]
  dropped?: number
}>()
const { t, locale } = useI18n()

function time(iso: string) {
  const at = new Date(iso)
  return `${at.toLocaleTimeString(locale.value)}.${String(at.getMilliseconds()).padStart(3, '0')}`
}
</script>

<template>
  <div
    class="space-y-1"
    data-test="frames"
  >
    <p
      v-if="!frames.length"
      class="text-sm text-[var(--ui-text-muted)]"
    >
      {{ t('calls.frames.none') }}
    </p>
    <details
      v-for="(frame, index) in frames"
      :key="index"
      class="rounded border border-[var(--ui-border)] px-2 py-1 text-sm"
    >
      <summary class="flex cursor-pointer flex-wrap items-center gap-2">
        <UIcon
          :name="frame.outgoing ? 'i-lucide-arrow-right' : 'i-lucide-arrow-left'"
          :class="frame.outgoing ? 'text-[var(--ui-info)]' : 'text-[var(--ui-success)]'"
        />
        <span class="text-xs text-[var(--ui-text-muted)]">
          {{ frame.outgoing ? t('calls.frames.toServer') : t('calls.frames.fromServer') }}
        </span>
        <code class="font-mono">{{ frame.method ?? t('calls.frames.answer') }}</code>
        <span class="ms-auto text-xs text-[var(--ui-text-muted)]">
          {{ time(frame.at) }} · {{ formatBytes(frame.bytes, locale) }}
        </span>
      </summary>
      <JsonView
        :payload="frame.message"
        class="mt-2"
      />
    </details>
    <p
      v-if="dropped"
      class="text-sm text-[var(--ui-warning)]"
      data-test="dropped-frames"
    >
      {{ t('calls.frames.dropped', { count: dropped }, dropped) }}
    </p>
  </div>
</template>
