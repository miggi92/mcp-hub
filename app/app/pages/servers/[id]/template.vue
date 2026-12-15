<script setup lang="ts">
import type { CandidateView } from '~/types/generated/CandidateView'
import type { SaveAsRequest } from '~/types/generated/SaveAsRequest'
import type { TemplateProposalView } from '~/types/generated/TemplateProposalView'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * "Save as template" (CATALOG.md §6, ADR-0050): each value of the server, the
 * likely parameters ticked. A secret, a value that looks like a credential
 * and one holding `${` are always parameters and never keep their value. The
 * server itself does not change.
 */
interface Row { candidate: CandidateView, chosen: boolean, key: string, label: string }

const { t } = useI18n()
const route = useRoute()
const serverId = computed(() => String(route.params.id))
const proposal = ref<TemplateProposalView | null>(null)
const problem = ref<HubError | null>(null)
const id = ref('')
const version = ref('1.0.0')
const name = ref('')
const description = ref('')
const rows = ref<Row[]>([])
const issues = ref<string[]>([])
const busy = ref(false)

onMounted(async () => {
  try {
    const p = await hubInvoke<TemplateProposalView>('templates_proposal', { serverId: serverId.value })
    proposal.value = p
    id.value = p.id
    version.value = p.version
    name.value = p.name
    description.value = p.description
    rows.value = p.candidates.map(c => ({
      candidate: c,
      chosen: c.suggested || c.forced !== null,
      key: c.key,
      label: c.label,
    }))
  }
  catch (e) {
    problem.value = toHubError(e)
  }
})

function shown(c: CandidateView) {
  if (c.forced === 'secret') return t('saveAs.secret')
  if (c.forced === 'credential') return t('saveAs.credential')
  return c.value ?? ''
}

async function save() {
  busy.value = true
  issues.value = []
  try {
    const request: SaveAsRequest = {
      id: id.value,
      version: version.value,
      name: name.value,
      description: description.value,
      parameters: rows.value
        .filter(r => r.chosen || r.candidate.forced !== null)
        .map(r => ({ place: r.candidate.place, key: r.key, label: r.label })),
    }
    const saved = await hubInvoke<string>('templates_save_as', { serverId: serverId.value, request })
    useToast().add({ title: t('saveAs.saved', { id: saved }), color: 'success' })
    await navigateTo('/templates')
  }
  catch (e) {
    const error = toHubError(e)
    issues.value = (error.detail ?? error.message).split('\n')
  }
  finally {
    busy.value = false
  }
}
</script>

<template>
  <UContainer class="space-y-4 py-6">
    <UButton
      :to="`/servers/${serverId}`"
      size="xs"
      color="neutral"
      variant="ghost"
      icon="i-lucide-chevron-left"
    >
      {{ t('detail.back') }}
    </UButton>
    <h1 class="text-xl font-semibold">
      {{ t('saveAs.title') }}
    </h1>
    <p class="text-sm text-[var(--ui-text-muted)]">
      {{ t('saveAs.intro') }}
    </p>
    <UAlert
      v-if="problem"
      color="error"
      variant="subtle"
      :title="problem.message"
      :description="problem.detail ?? undefined"
    />
    <form
      v-if="proposal"
      class="space-y-4"
      @submit.prevent="save"
    >
      <UCard :ui="{ body: 'grid gap-4 md:grid-cols-2' }">
        <UFormField
          :label="t('saveAs.id')"
          :help="t('saveAs.idHelp')"
          required
        >
          <UInput
            v-model="id"
            class="w-full font-mono"
            data-test="template-id"
          />
        </UFormField>
        <UFormField
          :label="t('saveAs.version')"
          required
        >
          <UInput
            v-model="version"
            class="w-full font-mono"
            data-test="template-version"
          />
        </UFormField>
        <UFormField
          :label="t('saveAs.name')"
          required
        >
          <UInput
            v-model="name"
            class="w-full"
          />
        </UFormField>
        <UFormField :label="t('saveAs.description')">
          <UTextarea
            v-model="description"
            :rows="2"
            autoresize
            class="w-full"
          />
        </UFormField>
      </UCard>

      <UCard>
        <template #header>
          <h2 class="font-medium">
            {{ t('saveAs.parameters') }}
          </h2>
          <p class="text-sm text-[var(--ui-text-muted)]">
            {{ t('saveAs.parametersText') }}
          </p>
        </template>
        <table class="w-full table-fixed text-sm">
          <thead>
            <tr class="text-left text-[var(--ui-text-muted)]">
              <th class="w-10 pb-2 font-normal" />
              <th class="w-1/4 pb-2 font-normal">
                {{ t('saveAs.value') }}
              </th>
              <th class="pb-2 font-normal">
                {{ t('saveAs.key') }}
              </th>
              <th class="pb-2 font-normal">
                {{ t('saveAs.label') }}
              </th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="row in rows"
              :key="row.candidate.path"
              class="border-t border-[var(--ui-border)] align-top"
              :data-test="`candidate-${row.candidate.path}`"
            >
              <td class="py-2">
                <UCheckbox
                  :model-value="row.chosen || row.candidate.forced !== null"
                  :disabled="row.candidate.forced !== null"
                  @update:model-value="row.chosen = $event === true"
                />
              </td>
              <td class="py-2 pe-2">
                <code class="block break-all font-mono text-xs">{{ row.candidate.path }}</code>
                <span
                  class="block break-all text-xs"
                  :class="row.candidate.value === null ? 'text-[var(--ui-text-muted)]' : 'font-mono'"
                >{{ shown(row.candidate) }}</span>
                <span
                  v-if="row.candidate.forced === 'placeholder'"
                  class="block text-xs text-[var(--ui-text-muted)]"
                >{{ t('saveAs.placeholder') }}</span>
              </td>
              <td class="py-2 pe-2">
                <UInput
                  v-model="row.key"
                  size="sm"
                  class="w-full font-mono"
                  :disabled="!row.chosen && row.candidate.forced === null"
                />
              </td>
              <td class="py-2">
                <UInput
                  v-model="row.label"
                  size="sm"
                  class="w-full"
                  :disabled="!row.chosen && row.candidate.forced === null"
                />
              </td>
            </tr>
          </tbody>
        </table>
      </UCard>

      <UAlert
        v-if="issues.length"
        color="error"
        variant="subtle"
        :title="t('saveAs.problems')"
        :description="issues.join('\n')"
        class="whitespace-pre-line"
        data-test="save-as-problems"
      />
      <UButton
        type="submit"
        :loading="busy"
        icon="i-lucide-save"
        data-test="save-template"
      >
        {{ t('saveAs.save') }}
      </UButton>
    </form>
  </UContainer>
</template>
