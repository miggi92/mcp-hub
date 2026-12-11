<script setup lang="ts">
import type { RunOutcome } from '~/types/generated/RunOutcome'

const props = defineProps<{ outcome: RunOutcome }>()
const { t } = useI18n()

type Colour = 'success' | 'warning' | 'error' | 'info' | 'neutral'

const looks: Record<RunOutcome, { colour: Colour, icon: string }> = {
  ok: { colour: 'success', icon: 'i-lucide-circle-check' },
  toolError: { colour: 'warning', icon: 'i-lucide-triangle-alert' },
  protocolError: { colour: 'error', icon: 'i-lucide-circle-x' },
  timeout: { colour: 'error', icon: 'i-lucide-timer-off' },
  cancelled: { colour: 'neutral', icon: 'i-lucide-ban' },
  transportError: { colour: 'error', icon: 'i-lucide-unplug' },
  invalid: { colour: 'warning', icon: 'i-lucide-file-warning' },
  notServing: { colour: 'neutral', icon: 'i-lucide-power-off' },
}
const look = computed(() => looks[props.outcome])
</script>

<template>
  <UBadge
    :color="look.colour"
    :icon="look.icon"
    size="sm"
    variant="subtle"
    data-test="run-outcome"
  >
    {{ t(`runner.outcome.${outcome}`) }}
  </UBadge>
</template>
