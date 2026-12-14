<script setup lang="ts">
import type { ClientView } from '~/types/generated/ClientView'
import type { ImportCandidate } from '~/types/generated/ImportCandidate'
import type { ImportResult } from '~/types/generated/ImportResult'
import type { ImportSource } from '~/types/generated/ImportSource'
import { hubInvoke } from '~/utils/hub'

/**
 * Servers from a client's config file or a pasted block, added to the hub
 * (ADR-0044). Only names cross to the window, never values: the import reads
 * the source again in the core. The client's own file is not touched.
 */
const props = defineProps<{ from?: string }>()
const { t } = useI18n()
const { run, busy } = useHubAction()

const PASTE = 'paste'
const clients = ref<ClientView[]>([])
const source = ref<string>(props.from ?? PASTE)
const pasted = ref('')
const candidates = ref<ImportCandidate[] | null>(null)
/** What was read, so the import reads the same source. */
const scanned = ref<ImportSource | null>(null)
const picked = ref<Record<string, boolean>>({})
const aliases = ref<Record<string, string>>({})
const results = ref<ImportResult[] | null>(null)

const sourceItems = computed(() => [
  ...clients.value
    .filter(c => c.fileExists && c.entry !== 'unreadable')
    .map(c => ({ label: t('import.fromClient', { name: c.name }), value: c.id })),
  { label: t('import.paste'), value: PASTE },
])
const pickedKeys = computed(() => (candidates.value ?? [])
  .filter(c => !c.problem && picked.value[c.key])
  .map(c => c.key))

function currentSource(): ImportSource {
  return source.value === PASTE
    ? { clientId: null, text: pasted.value }
    : { clientId: source.value, text: null }
}

async function scan() {
  results.value = null
  const from = currentSource()
  await run(async () => {
    const found = await hubInvoke<ImportCandidate[]>('servers_import_scan', { source: from })
    candidates.value = found
    scanned.value = from
    picked.value = Object.fromEntries(found.map(c => [c.key, !c.problem]))
    aliases.value = Object.fromEntries(found.map(c => [c.key, c.alias]))
  })
}

async function importPicked() {
  if (!scanned.value) return
  const picks = pickedKeys.value.map(key => ({ key, alias: aliases.value[key] ?? '' }))
  await run(async () => {
    results.value = await hubInvoke<ImportResult[]>('servers_import', { source: scanned.value, picks })
  })
}

function resultFor(key: string): ImportResult | undefined {
  return results.value?.find(r => r.key === key)
}

function describe(c: ImportCandidate): string {
  if (c.transport === 'http') return c.url ?? ''
  return [c.command, ...c.args].filter(Boolean).join(' ')
}

watch(source, () => {
  candidates.value = null
  results.value = null
})

onMounted(async () => {
  await run(async () => {
    clients.value = await hubInvoke<ClientView[]>('clients_detect')
  })
  if (props.from && sourceItems.value.some(i => i.value === props.from)) await scan()
})
</script>

<template>
  <div
    class="space-y-4"
    data-test="import"
  >
    <p class="text-sm text-[var(--ui-text-muted)]">
      {{ t('import.text') }}
    </p>

    <UFormField :label="t('import.source')">
      <USelect
        v-model="source"
        :items="sourceItems"
        class="w-80"
        data-test="import-source"
      />
    </UFormField>

    <UFormField
      v-if="source === PASTE"
      :label="t('import.pasteLabel')"
      :help="t('import.pasteHelp')"
    >
      <UTextarea
        v-model="pasted"
        :rows="8"
        class="w-full font-mono"
        data-test="import-paste"
      />
    </UFormField>

    <UButton
      icon="i-lucide-search"
      :loading="busy"
      :disabled="source === PASTE && pasted.trim() === ''"
      data-test="import-scan"
      @click="scan"
    >
      {{ t('import.read') }}
    </UButton>

    <template v-if="candidates">
      <ul class="space-y-2">
        <li
          v-for="c in candidates"
          :key="c.key"
          class="space-y-2 rounded border border-[var(--ui-border)] p-3 text-sm"
          :data-test="`candidate-${c.key}`"
        >
          <div class="flex flex-wrap items-center gap-3">
            <UCheckbox
              v-model="picked[c.key]"
              :disabled="!!c.problem || !!resultFor(c.key)?.id"
              :aria-label="t('import.pick', { name: c.key })"
            />
            <span class="font-medium">{{ c.key }}</span>
            <UInput
              v-if="!c.problem"
              v-model="aliases[c.key]"
              size="sm"
              class="w-48"
              :aria-label="t('import.alias', { name: c.key })"
              :disabled="!!resultFor(c.key)?.id"
              :data-test="`alias-${c.key}`"
            />
            <UBadge
              v-if="c.transport"
              color="neutral"
              variant="outline"
            >
              {{ t(`server.transport.${c.transport}`) }}
            </UBadge>
          </div>
          <p
            v-if="c.problem"
            class="text-[var(--ui-text-muted)]"
            data-test="candidate-problem"
          >
            {{ c.problem }}
          </p>
          <template v-else>
            <code class="block break-all font-mono text-xs">{{ describe(c) }}</code>
            <div
              v-if="c.values.length > 0"
              class="flex flex-wrap gap-1"
            >
              <UBadge
                v-for="v in c.values"
                :key="v.name"
                :color="v.secret ? 'primary' : 'neutral'"
                variant="subtle"
                :icon="v.secret ? 'i-lucide-key-round' : undefined"
                :title="v.secret ? t('import.toStore') : t('import.literal')"
              >
                {{ v.name }}
              </UBadge>
            </div>
            <p
              v-if="c.values.some(v => v.secret)"
              class="text-xs text-[var(--ui-text-muted)]"
            >
              {{ t('import.secretsNote') }}
            </p>
            <p
              v-if="c.hiddenArgs"
              class="text-xs text-[var(--ui-warning)]"
              data-test="candidate-hidden-args"
            >
              {{ t('import.hiddenArgs') }}
            </p>
          </template>
          <p
            v-if="resultFor(c.key)?.id"
            class="text-[var(--ui-success)]"
            data-test="candidate-added"
          >
            {{ t('import.added') }}
            <NuxtLink
              :to="`/servers/${resultFor(c.key)!.id}`"
              class="underline"
            >{{ t('import.open') }}</NuxtLink>
          </p>
          <ul
            v-else-if="resultFor(c.key)?.problems.length"
            class="list-inside list-disc text-[var(--ui-error)]"
            data-test="candidate-failed"
          >
            <li
              v-for="problem in resultFor(c.key)!.problems"
              :key="problem"
            >
              {{ problem }}
            </li>
          </ul>
        </li>
      </ul>

      <UAlert
        color="neutral"
        variant="subtle"
        icon="i-lucide-info"
        :description="t('import.stillInClient')"
      />

      <UButton
        icon="i-lucide-download"
        :loading="busy"
        :disabled="pickedKeys.length === 0"
        data-test="import-run"
        @click="importPicked"
      >
        {{ t('import.run', { count: pickedKeys.length }, pickedKeys.length) }}
      </UButton>
    </template>
  </div>
</template>
