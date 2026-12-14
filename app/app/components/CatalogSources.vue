<script setup lang="ts">
import type { CatalogSourceView } from '~/types/generated/CatalogSourceView'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'
import { relativeTime } from '~/utils/time'

/**
 * The catalog sources (ADR-0011, ADR-0049): where each one's entries come
 * from now, when it was last fetched, and why a refresh did not take. A
 * source added here is never trusted (ADR-0023); the official one cannot be
 * removed.
 */
const { t, locale } = useI18n()
const { run, busy } = useHubAction()
const sources = ref<CatalogSourceView[]>([])
const problem = ref<HubError | null>(null)
const url = ref('')
const urlProblem = ref<string | null>(null)
const removing = ref<CatalogSourceView | null>(null)
const confirmingRemove = computed({
  get: () => removing.value !== null,
  set: (open) => { if (!open) removing.value = null },
})

async function load() {
  try {
    sources.value = await hubInvoke<CatalogSourceView[]>('catalog_sources_list')
    problem.value = null
  }
  catch (e) {
    problem.value = toHubError(e)
  }
}
onMounted(load)

async function refresh() {
  await run(async () => {
    sources.value = await hubInvoke<CatalogSourceView[]>('catalog_refresh')
  }, t('sources.refreshed'))
}

async function add() {
  urlProblem.value = null
  busy.value = true
  try {
    await hubInvoke<string>('catalog_sources_add', { url: url.value })
    url.value = ''
    await load()
  }
  catch (e) {
    const error = toHubError(e)
    urlProblem.value = error.detail ?? error.message
  }
  finally {
    busy.value = false
  }
}

async function remove() {
  const source = removing.value
  if (!source) return
  removing.value = null
  if (await run(() => hubInvoke('catalog_sources_remove', { id: source.id }), t('sources.removed'))) {
    await load()
  }
}

function when(at: string | null) {
  return at ? relativeTime(at, locale.value) : t('sources.never')
}
</script>

<template>
  <UCard>
    <template #header>
      <div class="flex items-center gap-2">
        <h2 class="font-medium">
          {{ t('sources.title') }}
        </h2>
        <UButton
          class="ms-auto"
          size="sm"
          variant="outline"
          icon="i-lucide-refresh-cw"
          :loading="busy"
          data-test="catalog-refresh"
          @click="refresh"
        >
          {{ t('sources.refresh') }}
        </UButton>
      </div>
    </template>
    <div class="space-y-4 text-sm">
      <p class="text-[var(--ui-text-muted)]">
        {{ t('sources.text') }}
      </p>
      <UAlert
        v-if="problem"
        color="error"
        variant="subtle"
        :title="problem.message"
        :description="problem.detail ?? undefined"
      />
      <ul class="space-y-3">
        <li
          v-for="source in sources"
          :key="source.id"
          class="space-y-1"
          data-test="catalog-source"
        >
          <div class="flex flex-wrap items-center gap-2">
            <span class="font-medium">{{ source.official ? t('sources.official') : source.id }}</span>
            <UBadge
              size="sm"
              variant="subtle"
              :color="source.trusted ? 'success' : 'warning'"
              :icon="source.trusted ? 'i-lucide-shield-check' : 'i-lucide-shield-alert'"
            >
              {{ source.trusted ? t('catalog.trusted') : t('catalog.untrusted') }}
            </UBadge>
            <UButton
              v-if="!source.official"
              class="ms-auto"
              size="xs"
              color="error"
              variant="ghost"
              icon="i-lucide-trash-2"
              :data-test="`remove-source-${source.id}`"
              @click="removing = source"
            >
              {{ t('sources.remove') }}
            </UButton>
          </div>
          <code class="block break-all font-mono text-xs">{{ source.url }}</code>
          <p class="text-xs text-[var(--ui-text-muted)]">
            {{ t(`sources.from.${source.from}`) }}
            · {{ t('sources.entries', { count: source.entries }, source.entries) }}
            · {{ t('sources.fetched', { at: when(source.fetchedAt) }) }}
          </p>
          <p
            v-if="source.problem"
            class="text-xs text-[var(--ui-error)] break-words"
            data-test="source-problem"
          >
            {{ source.problem }}
          </p>
        </li>
      </ul>
      <form
        class="space-y-2"
        @submit.prevent="add"
      >
        <UFormField
          :label="t('sources.add')"
          :help="t('sources.addHelp')"
          :error="urlProblem ?? undefined"
        >
          <div class="flex gap-2">
            <UInput
              v-model="url"
              type="url"
              placeholder="https://example.com/catalog/index.json"
              class="w-full"
              data-test="source-url"
            />
            <UButton
              type="submit"
              :loading="busy"
              :disabled="!url.trim()"
              icon="i-lucide-plus"
              data-test="add-source"
            >
              {{ t('sources.addButton') }}
            </UButton>
          </div>
        </UFormField>
      </form>
    </div>

    <UModal
      v-model:open="confirmingRemove"
      :title="t('sources.removeTitle', { id: removing?.id ?? '' })"
      :description="t('sources.removeText')"
    >
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="confirmingRemove = false"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            color="error"
            data-test="confirm-remove-source"
            @click="remove"
          >
            {{ t('sources.remove') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </UCard>
</template>
