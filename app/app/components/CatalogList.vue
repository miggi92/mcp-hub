<script setup lang="ts">
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { CatalogList } from '~/types/generated/CatalogList'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * The catalog's entries, searchable, each with its source and trust
 * (ADR-0047). The official entries come bundled with the app, so they show
 * offline; a refresh fetches every source (ADR-0049).
 */
const { t, te } = useI18n()
const list = ref<CatalogList | null>(null)
const problem = ref<HubError | null>(null)
const query = ref('')
// The group the list is narrowed to; null shows every group (ADR-0060).
const group = ref<string | null>(null)

async function load() {
  try {
    list.value = await hubInvoke<CatalogList>('catalog_entries', { query: query.value || null })
    problem.value = null
  }
  catch (e) {
    problem.value = toHubError(e)
  }
}
let unlisten: UnlistenFn | null = null
onMounted(async () => {
  await load()
  unlisten = await listen('catalog:changed', () => void load())
})
onUnmounted(() => unlisten?.())
watch(query, load)

function groupLabel(id: string): string {
  const key = `catalog.groups.${id}`
  return te(key) ? t(key) : id
}
// The groups the entries are in, in the backend's order; a chosen group that
// a search emptied shows every group again.
const shown = computed(() => {
  const groups = list.value?.groups ?? []
  return group.value && groups.includes(group.value) ? [group.value] : groups
})
function entriesOf(id: string) {
  return (list.value?.entries ?? []).filter(e => e.group === id)
}

const { run, busy } = useHubAction()
async function refresh() {
  await run(() => hubInvoke('catalog_refresh'), t('sources.refreshed'))
}
</script>

<template>
  <div class="space-y-3">
    <div class="flex flex-wrap items-center gap-2">
      <UInput
        v-model="query"
        icon="i-lucide-search"
        :placeholder="t('catalog.search')"
        class="w-full max-w-md"
        data-test="catalog-search"
      />
      <UButton
        color="neutral"
        variant="outline"
        icon="i-lucide-refresh-cw"
        :loading="busy"
        data-test="catalog-refresh"
        @click="refresh"
      >
        {{ t('sources.refresh') }}
      </UButton>
      <UButton
        to="/templates"
        color="neutral"
        variant="ghost"
        icon="i-lucide-file-json"
        data-test="templates-link"
      >
        {{ t('templates.title') }}
      </UButton>
      <UButton
        to="/settings"
        color="neutral"
        variant="ghost"
        icon="i-lucide-settings"
      >
        {{ t('sources.manage') }}
      </UButton>
    </div>
    <UAlert
      v-if="problem"
      color="error"
      variant="subtle"
      :title="problem.message"
      :description="problem.detail ?? undefined"
    />
    <UAlert
      v-if="list?.skipped"
      color="warning"
      variant="subtle"
      icon="i-lucide-triangle-alert"
      :title="t('catalog.skipped', { count: list.skipped }, list.skipped)"
      data-test="catalog-skipped"
    />
    <div
      v-if="(list?.groups.length ?? 0) > 1"
      class="flex flex-wrap gap-2"
      data-test="catalog-groups"
    >
      <UButton
        size="sm"
        :color="group === null ? 'primary' : 'neutral'"
        :variant="group === null ? 'soft' : 'ghost'"
        data-test="group-all"
        @click="group = null"
      >
        {{ t('catalog.groups.all') }}
      </UButton>
      <UButton
        v-for="id in list?.groups ?? []"
        :key="id"
        size="sm"
        :color="group === id ? 'primary' : 'neutral'"
        :variant="group === id ? 'soft' : 'ghost'"
        :data-test="`group-${id}`"
        @click="group = id"
      >
        {{ groupLabel(id) }}
        <span class="text-xs text-[var(--ui-text-muted)]">{{ entriesOf(id).length }}</span>
      </UButton>
    </div>
    <section
      v-for="id in shown"
      :key="id"
      class="space-y-2"
      :data-test="`catalog-section-${id}`"
    >
      <h2
        v-if="shown.length > 1"
        class="text-sm font-medium text-[var(--ui-text-muted)]"
      >
        {{ groupLabel(id) }}
      </h2>
      <div class="grid gap-3 md:grid-cols-2">
      <NuxtLink
        v-for="entry in entriesOf(id)"
        :key="`${entry.sourceId}/${entry.id}`"
        :to="`/catalog/${entry.sourceId}/${entry.id}`"
        class="block rounded border border-[var(--ui-border)] p-3 hover:bg-[var(--ui-bg-elevated)]"
        data-test="catalog-entry"
      >
        <div class="flex items-center gap-2">
          <span class="font-medium">{{ entry.name }}</span>
          <UBadge
            v-if="entry.sourceId === 'local'"
            size="sm"
            variant="subtle"
            color="neutral"
            icon="i-lucide-file-json"
            data-test="local-badge"
          >
            {{ t('catalog.local') }}
          </UBadge>
          <UBadge
            v-else
            size="sm"
            variant="subtle"
            :color="entry.trusted ? 'success' : 'warning'"
            :icon="entry.trusted ? 'i-lucide-shield-check' : 'i-lucide-shield-alert'"
          >
            {{ entry.trusted ? t('catalog.trusted') : t('catalog.untrusted') }}
          </UBadge>
          <span
            v-if="!entry.trusted && entry.sourceId !== 'local'"
            class="text-xs text-[var(--ui-text-muted)]"
            data-test="catalog-source-id"
          >{{ entry.sourceId }}</span>
          <span class="ms-auto text-xs text-[var(--ui-text-muted)]">{{ entry.version }}</span>
        </div>
        <p class="mt-1 text-sm text-[var(--ui-text-muted)]">
          {{ entry.summary }}
        </p>
        <p
          v-if="entry.installed"
          class="mt-1 text-xs"
        >
          {{ t('catalog.installed', { count: entry.installed }, entry.installed) }}
        </p>
      </NuxtLink>
      </div>
    </section>
    <p
      v-if="list && !list.entries.length"
      class="text-sm text-[var(--ui-text-muted)]"
    >
      {{ t('catalog.none') }}
    </p>
  </div>
</template>
