<script setup lang="ts">
import type { ServerStatus } from '~/types/generated/ServerStatus'

const props = defineProps<{ status: ServerStatus }>()
const { t } = useI18n()

type Colour = 'success' | 'warning' | 'error' | 'info' | 'neutral'

// The one place a server state gets its colour and icon, so the mapping
// cannot diverge (FRONTEND.md §5). The label always says it too.
const looks: Record<ServerStatus, { colour: Colour, icon: string }> = {
  ready: { colour: 'success', icon: 'i-lucide-circle-check' },
  degraded: { colour: 'warning', icon: 'i-lucide-triangle-alert' },
  starting: { colour: 'info', icon: 'i-lucide-loader-circle' },
  probing: { colour: 'info', icon: 'i-lucide-loader-circle' },
  stopping: { colour: 'info', icon: 'i-lucide-loader-circle' },
  stopped: { colour: 'neutral', icon: 'i-lucide-circle-dashed' },
  disabled: { colour: 'neutral', icon: 'i-lucide-circle-off' },
  unreachable: { colour: 'warning', icon: 'i-lucide-wifi-off' },
  failed: { colour: 'error', icon: 'i-lucide-circle-x' },
  authBlocked: { colour: 'error', icon: 'i-lucide-shield-alert' },
  needsAuth: { colour: 'warning', icon: 'i-lucide-key-round' },
  needsUnlock: { colour: 'warning', icon: 'i-lucide-lock' },
}

const look = computed(() => looks[props.status])
</script>

<template>
  <UBadge
    :color="look.colour"
    :icon="look.icon"
    variant="subtle"
    data-test="server-state"
  >
    {{ t(`server.state.${status}`) }}
  </UBadge>
</template>
