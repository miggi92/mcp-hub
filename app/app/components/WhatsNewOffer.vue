<script setup lang="ts">
import type { ReleaseNotesView } from '~/types/generated/ReleaseNotesView'
import { hubInvoke } from '~/utils/hub'

/**
 * After an update, a small card offers What's new (ADR-0019). Never modal:
 * the hub serves Claude whether anyone looks at it or not. Showing it or
 * waving it away both count as seen; it stays reachable from Settings.
 */
const { t } = useI18n()
const route = useRoute()
const pending = ref<ReleaseNotesView[]>([])

onMounted(async () => {
  try {
    pending.value = await hubInvoke<ReleaseNotesView[]>('whats_new_pending')
  }
  catch {
    pending.value = []
  }
})

// The page itself marks it seen.
watch(() => route.path, (path) => {
  if (path === '/whats-new') pending.value = []
})

async function dismiss() {
  pending.value = []
  try {
    await hubInvoke('whats_new_seen')
  }
  catch {
    // Offered again next start: harmless.
  }
}
</script>

<template>
  <div
    v-if="pending.length"
    role="status"
    class="fixed bottom-12 right-4 z-40 w-80"
    data-test="whats-new-offer"
  >
    <UCard :ui="{ body: 'space-y-2' }">
      <p class="font-medium">
        {{ t('whatsNew.offer', { version: pending[0]!.version }) }}
      </p>
      <p
        v-if="pending.length > 1"
        class="text-sm text-[var(--ui-text-muted)]"
      >
        {{ t('whatsNew.crossed', { count: pending.length }) }}
      </p>
      <div class="flex justify-end gap-2">
        <UButton
          size="sm"
          color="neutral"
          variant="ghost"
          data-test="whats-new-dismiss"
          @click="dismiss"
        >
          {{ t('whatsNew.dismiss') }}
        </UButton>
        <UButton
          to="/whats-new"
          size="sm"
          icon="i-lucide-sparkles"
          data-test="whats-new-show"
        >
          {{ t('whatsNew.show') }}
        </UButton>
      </div>
    </UCard>
  </div>
</template>
