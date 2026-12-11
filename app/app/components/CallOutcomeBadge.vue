<script setup lang="ts">
import type { CallOutcome } from '~/types/generated/CallOutcome'

const props = defineProps<{ outcome: CallOutcome }>()
const { t } = useI18n()

type Colour = 'success' | 'warning' | 'error' | 'info' | 'neutral'

// A tool error is a round trip that reports a failure; a protocol error is a
// failed round trip. They look different (DATA-MODEL.md §9).
const looks: Record<CallOutcome, { colour: Colour, icon: string }> = {
  inFlight: { colour: 'info', icon: 'i-lucide-loader-circle' },
  ok: { colour: 'success', icon: 'i-lucide-circle-check' },
  toolError: { colour: 'warning', icon: 'i-lucide-triangle-alert' },
  protocolError: { colour: 'error', icon: 'i-lucide-circle-x' },
  timeout: { colour: 'error', icon: 'i-lucide-timer-off' },
  cancelled: { colour: 'neutral', icon: 'i-lucide-ban' },
  transportError: { colour: 'error', icon: 'i-lucide-unplug' },
}
const look = computed(() => looks[props.outcome])
</script>

<template>
  <UBadge
    :color="look.colour"
    :icon="look.icon"
    size="sm"
    variant="subtle"
    data-test="call-outcome"
  >
    {{ t(`calls.outcome.${outcome}`) }}
  </UBadge>
</template>
