<script setup lang="ts">
import type { ReleaseNotesView } from '~/types/generated/ReleaseNotesView'
import { noteRoute } from '~/utils/help'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * What's new (ADR-0019): every release this build knows, newest first. The
 * highlights when a release has them, its new features otherwise; fixes
 * folded away. Opening the page counts as having seen it.
 */
const { t } = useI18n()
const releases = ref<ReleaseNotesView[] | null>(null)
const problem = ref<HubError | null>(null)

onMounted(async () => {
  try {
    releases.value = await hubInvoke<ReleaseNotesView[]>('whats_new_all')
    await hubInvoke('whats_new_seen')
  }
  catch (e) {
    problem.value = toHubError(e)
  }
})

/** `app://calls` → `/calls`, `help://guides/x` → the help page; nothing else is a link. */
function route(link: string | null): string | null {
  return noteRoute(link)
}
</script>

<template>
  <UContainer class="space-y-4 py-6">
    <UButton
      to="/settings"
      size="xs"
      color="neutral"
      variant="ghost"
      icon="i-lucide-chevron-left"
    >
      {{ t('settings.title') }}
    </UButton>
    <h1 class="text-xl font-semibold">
      {{ t('whatsNew.title') }}
    </h1>
    <UAlert
      v-if="problem"
      color="error"
      variant="subtle"
      :title="problem.message"
    />
    <p
      v-if="releases && !releases.length"
      class="text-sm text-[var(--ui-text-muted)]"
      data-test="whats-new-empty"
    >
      {{ t('whatsNew.none') }}
    </p>
    <UCard
      v-for="release in releases ?? []"
      :key="release.version"
      :ui="{ body: 'space-y-3' }"
      data-test="release"
    >
      <template #header>
        <div class="flex items-baseline gap-2">
          <h2 class="font-medium">
            {{ release.version }}
          </h2>
          <span
            v-if="release.date"
            class="text-sm text-[var(--ui-text-muted)]"
          >{{ release.date }}</span>
        </div>
      </template>
      <div
        v-for="h in release.highlights"
        :key="h.title"
        class="space-y-1"
        data-test="highlight"
      >
        <p class="font-medium">
          {{ h.title }}
        </p>
        <p class="text-sm text-[var(--ui-text-muted)]">
          {{ h.body }}
        </p>
        <UButton
          v-if="route(h.link)"
          :to="route(h.link)!"
          size="xs"
          variant="link"
          trailing-icon="i-lucide-arrow-right"
          class="px-0"
        >
          {{ t('whatsNew.open') }}
        </UButton>
      </div>
      <ul
        v-if="!release.highlights.length"
        class="list-disc space-y-1 ps-5 text-sm"
        data-test="features"
      >
        <li
          v-for="f in release.features"
          :key="f"
        >
          {{ f }}
        </li>
      </ul>
      <details
        v-if="release.fixes.length"
        class="text-sm"
      >
        <summary class="cursor-pointer text-[var(--ui-text-muted)]">
          {{ t('whatsNew.fixes', { count: release.fixes.length }, release.fixes.length) }}
        </summary>
        <ul class="mt-1 list-disc space-y-1 ps-5">
          <li
            v-for="f in release.fixes"
            :key="f"
          >
            {{ f }}
          </li>
        </ul>
      </details>
    </UCard>
  </UContainer>
</template>
