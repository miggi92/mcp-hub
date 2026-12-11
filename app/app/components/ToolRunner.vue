<script setup lang="ts">
import type { Capabilities } from '~/types/generated/Capabilities'
import type { RunResult } from '~/types/generated/RunResult'
import type { SavedCallView } from '~/types/generated/SavedCallView'
import type { SavedKind } from '~/types/generated/SavedKind'
import type { ToolInfo } from '~/types/generated/ToolInfo'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'
import { buildArguments, fieldsOf, parseObject, valuesFrom, type Field } from '~/utils/schemaForm'

/**
 * Run a tool, read a resource or get a prompt by hand (ADR-0015): along the
 * path Claude's calls take, recorded in the call log as manual. A manual run
 * really runs, so a tool the server does not mark read-only is confirmed
 * first (FRONTEND.md §4).
 */
const props = defineProps<{
  serverId: string
  capabilities: Capabilities
}>()
const { t } = useI18n()
const toast = useToast()

type Kind = 'tool' | 'resource' | 'prompt'
const kind = ref<Kind>('tool')
const kinds = computed(() => [
  { label: t('runner.kind.tool'), value: 'tool' as const },
  { label: t('runner.kind.resource'), value: 'resource' as const },
  { label: t('runner.kind.prompt'), value: 'prompt' as const },
])

const toolName = ref<string | undefined>(props.capabilities.tools[0]?.name)
const promptName = ref<string | undefined>(props.capabilities.prompts[0]?.name)
const resourcePick = ref<string | undefined>()
const uri = ref('')

const tool = computed(() => props.capabilities.tools.find(x => x.name === toolName.value))
const prompt = computed(() => props.capabilities.prompts.find(x => x.name === promptName.value))

const toolItems = computed(() => props.capabilities.tools.map(x => ({ label: x.name, value: x.name, description: x.title ?? undefined })))
const promptItems = computed(() => props.capabilities.prompts.map(x => ({ label: x.name, value: x.name })))
const resourceItems = computed(() => [...props.capabilities.resources, ...props.capabilities.resourceTemplates]
  .map(x => ({ label: x.name || x.uri, value: x.uri, description: x.uri })))

// A tool's form from its schema; null when the schema is not one a form can
// show, which leaves raw JSON.
const toolFields = computed<Field[] | null>(() => tool.value ? fieldsOf(tool.value.inputSchema) : [])
const promptFields = computed<Field[]>(() => (prompt.value?.params ?? []).map(p => ({
  name: p.name, kind: 'string', required: p.required, description: p.description, options: [], hint: null,
})))
const fields = computed<Field[] | null>(() => kind.value === 'tool' ? toolFields.value : promptFields.value)

const values = ref<Record<string, string>>({})
const raw = ref(false)
const rawText = ref('{}')
const unusableSchema = computed(() => kind.value === 'tool' && tool.value !== undefined && toolFields.value === null)
const showRaw = computed(() => raw.value || unusableSchema.value)

// A new target starts empty: nothing of the last one carries over.
watch([kind, toolName, promptName], () => {
  values.value = {}
  rawText.value = '{}'
  result.value = null
})
watch(resourcePick, (picked) => {
  if (picked !== undefined) uri.value = picked
})

function toggleRaw(on: boolean) {
  if (on) {
    const built = buildArguments(fields.value ?? [], values.value)
    rawText.value = JSON.stringify(built.ok ? built.args : {}, null, 2)
  }
  else {
    const parsed = parseObject(rawText.value)
    if (parsed) values.value = valuesFrom(fields.value ?? [], parsed)
  }
  raw.value = on
}

const formProblem = ref<string | null>(null)

function argumentsNow(): Record<string, unknown> | null {
  formProblem.value = null
  if (showRaw.value) {
    const parsed = parseObject(rawText.value)
    if (!parsed) formProblem.value = t('runner.rawInvalid')
    return parsed
  }
  const built = buildArguments(fields.value ?? [], values.value)
  if (!built.ok) {
    formProblem.value = t('runner.fieldInvalid', { field: built.field })
    return null
  }
  return built.args
}

const running = ref<string | null>(null)
const result = ref<RunResult | null>(null)
const problem = ref<HubError | null>(null)
const confirming = ref(false)

const canRun = computed(() => running.value === null && (
  (kind.value === 'tool' && tool.value !== undefined)
  || (kind.value === 'prompt' && prompt.value !== undefined)
  || (kind.value === 'resource' && uri.value.trim() !== '')))

async function invokeRun(command: string, args: Record<string, unknown>) {
  const runId = crypto.randomUUID()
  running.value = runId
  problem.value = null
  try {
    result.value = await hubInvoke<RunResult>(command, { id: props.serverId, runId, ...args })
  }
  catch (e) {
    result.value = null
    problem.value = toHubError(e)
  }
  finally {
    running.value = null
  }
}

async function send() {
  confirming.value = false
  if (kind.value === 'resource') {
    await invokeRun('servers_read_resource', { uri: uri.value.trim() })
    return
  }
  const args = argumentsNow()
  if (!args) return
  if (kind.value === 'tool') await invokeRun('servers_call_tool', { name: toolName.value, arguments: args })
  else await invokeRun('servers_get_prompt', { name: promptName.value, arguments: args })
}

/** A tool the server does not call read-only is confirmed, every time. */
function needsConfirm(x: ToolInfo | undefined) {
  return x !== undefined && x.readOnly !== true
}

function run() {
  if (kind.value === 'tool' && needsConfirm(tool.value)) {
    if (!argumentsNow()) return
    confirming.value = true
    return
  }
  send()
}

async function ping() {
  await invokeRun('servers_ping', {})
}

async function cancel() {
  if (running.value) await hubInvoke('servers_cancel_run', { runId: running.value })
}

// Saving: under a name, refused by the hub when an argument holds a secret.
const savedList = ref<{ refresh: () => Promise<void> } | null>(null)
const saveName = ref('')
const saveProblem = ref<HubError | null>(null)

async function save() {
  saveProblem.value = null
  let savedKind: SavedKind
  let target: string
  let args: Record<string, unknown> = {}
  if (kind.value === 'resource') {
    savedKind = 'resourceRead'
    target = uri.value.trim()
  }
  else {
    const built = argumentsNow()
    if (!built) return
    args = built
    savedKind = kind.value === 'tool' ? 'toolCall' : 'promptGet'
    target = (kind.value === 'tool' ? toolName.value : promptName.value) ?? ''
  }
  try {
    await hubInvoke<SavedCallView>('saved_calls_save', {
      id: props.serverId, name: saveName.value, kind: savedKind, target, arguments: args,
    })
    saveName.value = ''
    toast.add({ title: t('runner.saved'), color: 'success' })
    await savedList.value?.refresh()
  }
  catch (e) {
    saveProblem.value = toHubError(e)
  }
}

/** Put a saved call into the form, to look at or change before running. */
function load(saved: SavedCallView) {
  if (saved.kind === 'resourceRead') {
    kind.value = 'resource'
    nextTick(() => {
      uri.value = saved.target
    })
    return
  }
  const isTool = saved.kind === 'toolCall'
  kind.value = isTool ? 'tool' : 'prompt'
  if (isTool) toolName.value = saved.target
  else promptName.value = saved.target
  // After the watchers above have emptied the form.
  nextTick(() => {
    const parsed = saved.arguments as Record<string, unknown>
    rawText.value = JSON.stringify(parsed, null, 2)
    values.value = valuesFrom(fields.value ?? [], parsed)
  })
}
</script>

<template>
  <div class="space-y-6">
    <section class="space-y-4">
      <div class="flex flex-wrap items-center gap-2">
        <UTabs
          v-model="kind"
          :items="kinds"
          :content="false"
          size="sm"
          data-test="runner-kind"
        />
        <UButton
          size="sm"
          color="neutral"
          variant="outline"
          icon="i-lucide-activity"
          class="ms-auto"
          :disabled="running !== null"
          data-test="runner-ping"
          @click="ping"
        >
          {{ t('runner.ping') }}
        </UButton>
      </div>

      <template v-if="kind === 'tool'">
        <p
          v-if="!capabilities.tools.length"
          class="text-sm text-[var(--ui-text-muted)]"
        >
          {{ t('runner.noTools') }}
        </p>
        <template v-else>
          <USelectMenu
            v-model="toolName"
            :items="toolItems"
            value-key="value"
            class="w-full"
            data-test="runner-tool"
          />
          <div
            v-if="tool"
            class="space-y-1 text-sm"
          >
            <div class="flex flex-wrap gap-2">
              <UBadge
                v-if="tool.readOnly"
                size="sm"
                variant="outline"
                color="neutral"
              >
                {{ t('detail.readOnlyHint') }}
              </UBadge>
              <UBadge
                v-if="tool.destructive"
                size="sm"
                variant="outline"
                color="warning"
              >
                {{ t('detail.destructiveHint') }}
              </UBadge>
            </div>
            <p
              v-if="tool.description"
              class="whitespace-pre-wrap text-[var(--ui-text-muted)]"
            >
              {{ tool.description }}
            </p>
          </div>
        </template>
      </template>

      <template v-else-if="kind === 'prompt'">
        <p
          v-if="!capabilities.prompts.length"
          class="text-sm text-[var(--ui-text-muted)]"
        >
          {{ t('runner.noPrompts') }}
        </p>
        <USelectMenu
          v-else
          v-model="promptName"
          :items="promptItems"
          value-key="value"
          class="w-full"
          data-test="runner-prompt"
        />
      </template>

      <template v-else>
        <USelectMenu
          v-if="resourceItems.length"
          v-model="resourcePick"
          :items="resourceItems"
          value-key="value"
          :placeholder="t('runner.pickResource')"
          class="w-full"
          data-test="runner-resource"
        />
        <UFormField
          :label="t('runner.uri')"
          :hint="t('runner.uriHint')"
        >
          <UInput
            v-model="uri"
            class="w-full font-mono"
            autocomplete="off"
            data-test="runner-uri"
          />
        </UFormField>
      </template>

      <template v-if="kind !== 'resource' && (kind === 'tool' ? tool : prompt)">
        <div class="flex items-center gap-2">
          <USwitch
            :model-value="showRaw"
            :disabled="unusableSchema"
            :label="t('runner.raw')"
            data-test="runner-raw"
            @update:model-value="toggleRaw"
          />
          <span
            v-if="unusableSchema"
            class="text-xs text-[var(--ui-text-muted)]"
          >
            {{ t('runner.noSchema') }}
          </span>
        </div>
        <UTextarea
          v-if="showRaw"
          v-model="rawText"
          :rows="6"
          autoresize
          class="w-full font-mono"
          data-test="runner-raw-text"
        />
        <SchemaForm
          v-else-if="fields"
          v-model="values"
          :fields="fields"
        />
      </template>

      <p
        v-if="formProblem"
        class="text-sm text-[var(--ui-error)]"
        data-test="runner-form-problem"
      >
        {{ formProblem }}
      </p>

      <div class="flex flex-wrap items-center gap-2">
        <UButton
          icon="i-lucide-play"
          :loading="running !== null"
          :disabled="!canRun"
          data-test="runner-run"
          @click="run"
        >
          {{ t('runner.run') }}
        </UButton>
        <UButton
          v-if="running"
          color="neutral"
          variant="outline"
          icon="i-lucide-square"
          data-test="runner-cancel"
          @click="cancel"
        >
          {{ t('runner.cancel') }}
        </UButton>
        <span class="text-xs text-[var(--ui-text-muted)]">{{ t('runner.realRun') }}</span>
      </div>

      <UAlert
        v-if="problem"
        color="error"
        variant="subtle"
        :title="problem.message"
        :description="problem.detail ?? undefined"
      />
      <RunResultView
        v-if="result"
        :result="result"
      />

      <div
        v-if="kind === 'resource' ? uri.trim() : (kind === 'tool' ? tool : prompt)"
        class="flex flex-wrap items-end gap-2 border-t border-[var(--ui-border)] pt-3"
      >
        <UFormField
          :label="t('runner.saveAs')"
          :hint="t('runner.saveHint')"
          class="min-w-64 flex-1"
        >
          <UInput
            v-model="saveName"
            class="w-full"
            autocomplete="off"
            data-test="runner-save-name"
          />
        </UFormField>
        <UButton
          color="neutral"
          variant="outline"
          icon="i-lucide-save"
          :disabled="!saveName.trim()"
          data-test="runner-save"
          @click="save"
        >
          {{ t('runner.save') }}
        </UButton>
      </div>
      <UAlert
        v-if="saveProblem"
        color="error"
        variant="subtle"
        :title="saveProblem.message"
        :description="saveProblem.detail ?? undefined"
        data-test="runner-save-problem"
      />
    </section>

    <SavedCallList
      ref="savedList"
      :server-id="serverId"
      :capabilities="capabilities"
      @load="load"
    />

    <UModal
      v-model:open="confirming"
      :title="t('runner.confirmTitle', { tool: tool?.name ?? '' })"
    >
      <template #body>
        <div
          class="space-y-2 text-sm"
          data-test="runner-confirm"
        >
          <p>{{ tool?.destructive ? t('runner.confirmDestructive') : t('runner.confirmNotReadOnly') }}</p>
          <p class="text-[var(--ui-text-muted)]">
            {{ t('runner.confirmHints') }}
          </p>
        </div>
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="confirming = false"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            :color="tool?.destructive ? 'error' : 'primary'"
            icon="i-lucide-play"
            data-test="runner-confirm-run"
            @click="send"
          >
            {{ t('runner.runAnyway') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </div>
</template>
