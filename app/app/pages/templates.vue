<script setup lang="ts">
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import type { CatalogEntryView } from '~/types/generated/CatalogEntryView'
import type { TemplateList } from '~/types/generated/TemplateList'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * Local templates (CATALOG.md §6, ADR-0050): saved from a server, imported
 * from a file or pasted JSON, exported for a pull request against the
 * catalog, deleted. Installing one goes through the catalog's own page and
 * its confirmation. A template is changed by importing a newer version.
 */
const { t } = useI18n()
const { run, busy } = useHubAction()
const list = ref<TemplateList | null>(null)
const problem = ref<HubError | null>(null)
const pasting = ref(false)
const pasted = ref('')
const pasteProblem = ref<string | null>(null)
const deleting = ref<CatalogEntryView | null>(null)
const confirmingDelete = computed({
  get: () => deleting.value !== null,
  set: (open) => { if (!open) deleting.value = null },
})

async function load() {
  try {
    list.value = await hubInvoke<TemplateList>('templates_list')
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

async function importFile() {
  let imported: string | null = null
  await run(async () => {
    imported = await hubInvoke<string | null>('templates_import_file')
  })
  if (imported) {
    await load()
    useToast().add({ title: t('templates.imported', { id: imported }), color: 'success' })
  }
}

async function importPasted() {
  pasteProblem.value = null
  busy.value = true
  try {
    const id = await hubInvoke<string>('templates_import', { text: pasted.value })
    pasting.value = false
    pasted.value = ''
    await load()
    useToast().add({ title: t('templates.imported', { id }), color: 'success' })
  }
  catch (e) {
    const error = toHubError(e)
    pasteProblem.value = error.detail ?? error.message
  }
  finally {
    busy.value = false
  }
}

async function exportTemplate(id: string) {
  let path: string | null = null
  await run(async () => {
    path = await hubInvoke<string | null>('templates_export', { id })
  })
  if (path) useToast().add({ title: t('templates.exported'), description: path, color: 'success' })
}

async function remove() {
  const entry = deleting.value
  if (!entry) return
  deleting.value = null
  if (await run(() => hubInvoke('templates_delete', { id: entry.id }), t('templates.deleted'))) {
    await load()
  }
}
</script>

<template>
  <UContainer class="space-y-4 py-6">
    <UButton
      to="/catalog"
      size="xs"
      color="neutral"
      variant="ghost"
      icon="i-lucide-chevron-left"
    >
      {{ t('catalog.title') }}
    </UButton>
    <div class="flex flex-wrap items-center gap-2">
      <h1 class="text-xl font-semibold">
        {{ t('templates.title') }}
      </h1>
      <div class="ms-auto flex gap-2">
        <UButton
          icon="i-lucide-file-up"
          :loading="busy"
          data-test="import-file"
          @click="importFile"
        >
          {{ t('templates.importFile') }}
        </UButton>
        <UButton
          color="neutral"
          variant="outline"
          icon="i-lucide-clipboard-paste"
          data-test="import-paste"
          @click="pasting = true"
        >
          {{ t('templates.importPaste') }}
        </UButton>
      </div>
    </div>
    <p class="text-sm text-[var(--ui-text-muted)]">
      {{ t('templates.intro') }}
    </p>
    <UAlert
      v-if="problem"
      color="error"
      variant="subtle"
      :title="problem.message"
      :description="problem.detail ?? undefined"
    />
    <UAlert
      v-for="skipped in list?.skipped ?? []"
      :key="skipped.id"
      color="warning"
      variant="subtle"
      icon="i-lucide-triangle-alert"
      :title="t('templates.skipped', { id: skipped.id })"
      :description="skipped.reason"
      data-test="template-skipped"
    />
    <div class="grid gap-3 md:grid-cols-2">
      <UCard
        v-for="entry in list?.entries ?? []"
        :key="entry.id"
        :ui="{ body: 'space-y-2' }"
        data-test="template"
      >
        <div class="flex items-center gap-2">
          <NuxtLink
            :to="`/catalog/local/${entry.id}`"
            class="font-medium hover:underline"
          >
            {{ entry.name }}
          </NuxtLink>
          <code class="text-xs text-[var(--ui-text-muted)]">{{ entry.id }}</code>
          <span class="ms-auto text-xs text-[var(--ui-text-muted)]">{{ entry.version }}</span>
        </div>
        <p class="text-sm text-[var(--ui-text-muted)]">
          {{ entry.summary }}
        </p>
        <p
          v-if="entry.installed"
          class="text-xs"
        >
          {{ t('catalog.installed', { count: entry.installed }, entry.installed) }}
        </p>
        <div class="flex gap-2">
          <UButton
            :to="`/catalog/local/${entry.id}`"
            size="xs"
            icon="i-lucide-download"
          >
            {{ t('templates.install') }}
          </UButton>
          <UButton
            size="xs"
            color="neutral"
            variant="outline"
            icon="i-lucide-file-down"
            :data-test="`export-${entry.id}`"
            @click="exportTemplate(entry.id)"
          >
            {{ t('templates.export') }}
          </UButton>
          <UButton
            size="xs"
            color="error"
            variant="ghost"
            icon="i-lucide-trash-2"
            class="ms-auto"
            :data-test="`delete-${entry.id}`"
            @click="deleting = entry"
          >
            {{ t('templates.delete') }}
          </UButton>
        </div>
      </UCard>
    </div>
    <p
      v-if="list && !list.entries.length"
      class="text-sm text-[var(--ui-text-muted)]"
    >
      {{ t('templates.none') }}
    </p>

    <UModal
      v-model:open="pasting"
      :title="t('templates.pasteTitle')"
      :description="t('templates.pasteText')"
      :ui="{ content: 'max-w-2xl' }"
    >
      <template #body>
        <UTextarea
          v-model="pasted"
          :rows="14"
          autoresize
          class="w-full font-mono text-xs"
          data-test="paste-text"
        />
        <p
          v-if="pasteProblem"
          class="mt-2 whitespace-pre-line text-sm text-[var(--ui-error)]"
          data-test="paste-problem"
        >
          {{ pasteProblem }}
        </p>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="pasting = false"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            :loading="busy"
            :disabled="!pasted.trim()"
            data-test="confirm-paste"
            @click="importPasted"
          >
            {{ t('templates.importButton') }}
          </UButton>
        </div>
      </template>
    </UModal>

    <UModal
      v-model:open="confirmingDelete"
      :title="t('templates.deleteTitle', { id: deleting?.id ?? '' })"
      :description="t('templates.deleteText')"
    >
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="confirmingDelete = false"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            color="error"
            data-test="confirm-delete-template"
            @click="remove"
          >
            {{ t('templates.delete') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </UContainer>
</template>
