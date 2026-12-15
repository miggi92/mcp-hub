<script setup lang="ts">
import { helpRoute } from '~/utils/help'

/**
 * The offline help (DOCS.md §5, ADR-0054): every page by section, and a
 * search over the sections, all from the bundle.
 */
const { t } = useI18n()
const help = useHelp()
const query = ref('')

onMounted(() => void help.load())

const results = computed(() => help.search(query.value))
const sections = computed(() => {
  const groups = new Map<string, { slug: string, title: string, summary: string }[]>()
  for (const page of help.index.value?.pages ?? []) {
    if (page.slug === 'index') continue
    const key = page.section ?? ''
    groups.set(key, [...(groups.get(key) ?? []), page])
  }
  return [...groups.entries()].map(([title, pages]) => ({ title, pages }))
})
</script>

<template>
  <UContainer class="space-y-4 py-6">
    <h1 class="text-xl font-semibold">
      {{ t('help.title') }}
    </h1>

    <UAlert
      v-if="help.missing.value"
      color="warning"
      variant="subtle"
      :title="t('help.missing')"
      data-test="help-missing"
    />

    <template v-else-if="help.index.value">
      <HelpBanner />
      <UInput
        v-model="query"
        icon="i-lucide-search"
        :placeholder="t('help.search')"
        class="w-full"
        autofocus
        data-test="help-search"
      />

      <div
        v-if="query.trim()"
        class="space-y-2"
        data-test="help-results"
      >
        <p
          v-if="!results.length"
          class="text-sm text-[var(--ui-text-muted)]"
        >
          {{ t('help.noResults') }}
        </p>
        <NuxtLink
          v-for="r in results"
          :key="`${r.slug}#${r.anchor}`"
          :to="helpRoute(r.slug, r.anchor)"
          class="block rounded-md border border-[var(--ui-border)] p-3 hover:bg-[var(--ui-bg-elevated)]"
          data-test="help-result"
        >
          <p class="font-medium">{{ r.title }}</p>
          <p class="text-sm text-[var(--ui-text-muted)]">{{ r.excerpt }}</p>
        </NuxtLink>
      </div>

      <div
        v-else
        class="grid gap-4 sm:grid-cols-2"
      >
        <UCard
          v-for="section in sections"
          :key="section.title"
        >
          <template #header>
            <h2 class="font-medium">
              {{ section.title || t('help.title') }}
            </h2>
          </template>
          <ul class="space-y-2 text-sm">
            <li
              v-for="page in section.pages"
              :key="page.slug"
            >
              <NuxtLink
                :to="helpRoute(page.slug)"
                class="font-medium text-[var(--ui-primary)] hover:underline"
                data-test="help-page-link"
              >
                {{ page.title }}
              </NuxtLink>
              <p class="text-[var(--ui-text-muted)]">
                {{ page.summary }}
              </p>
            </li>
          </ul>
        </UCard>
      </div>
    </template>
  </UContainer>
</template>
