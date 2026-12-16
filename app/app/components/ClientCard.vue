<script setup lang="ts">
import type { ClientAction } from '~/types/generated/ClientAction'
import type { ClientPlan } from '~/types/generated/ClientPlan'
import type { ClientSnippet } from '~/types/generated/ClientSnippet'
import type { ClientView } from '~/types/generated/ClientView'
import { hubInvoke } from '~/utils/hub'

/**
 * One client on this computer: whether the hub is in its config, install and
 * remove behind a diff, the snippet to copy, and its servers to import
 * (FRONTEND.md §2, ADR-0044, ADR-0063, ADR-0064).
 */
const props = defineProps<{ client: ClientView }>()
const emit = defineEmits<{ changed: [] }>()
const { t } = useI18n()
const { run, busy } = useHubAction()

const plan = ref<ClientPlan | null>(null)
const snippet = ref<ClientSnippet | null>(null)
const showSnippet = ref(false)
const justChanged = ref<ClientAction | null>(null)

const state = computed(() => {
  const c = props.client
  if (!c.installed && !c.fileExists) return { color: 'neutral', label: t('clients.state.notInstalled') } as const
  switch (c.entry) {
    case 'current': return { color: 'success', label: t('clients.state.current') } as const
    case 'different': return { color: 'warning', label: t('clients.state.different') } as const
    case 'unreadable': return { color: 'error', label: t('clients.state.unreadable') } as const
    default: return { color: 'neutral', label: t('clients.state.absent') } as const
  }
})

/** What the person does so the client reads the change. */
const afterKey = computed(() => {
  switch (props.client.id) {
    case 'claude-desktop': return 'desktop'
    case 'vscode': return 'vscode'
    case 'copilot': return 'copilot'
    default: return 'code'
  }
})

const canInstall = computed(() => props.client.installed
  && props.client.bridge !== null
  && (props.client.entry === 'absent' || props.client.entry === 'different'))
const canRemove = computed(() => props.client.entry === 'current' || props.client.entry === 'different')
/** Servers in the file besides the hub's own. */
const importable = computed(() => props.client.servers - (props.client.entry === 'absent' || props.client.entry === 'unreadable' ? 0 : 1))

async function preview(action: ClientAction) {
  await run(async () => {
    plan.value = await hubInvoke<ClientPlan>('clients_plan', { clientId: props.client.id, action })
  })
}

async function apply() {
  const current = plan.value
  if (!current) return
  const ok = await run(() => hubInvoke<boolean>('clients_apply', {
    clientId: current.clientId,
    action: current.action,
    expected: current.fingerprint,
  }), current.action === 'install' ? t('clients.installed') : t('clients.removed'))
  plan.value = null
  if (ok) justChanged.value = current.action
  emit('changed')
}

async function toggleSnippet() {
  showSnippet.value = !showSnippet.value
  if (showSnippet.value && !snippet.value) {
    await run(async () => {
      snippet.value = await hubInvoke<ClientSnippet>('clients_snippet', { clientId: props.client.id })
    })
  }
}

async function copy(text: string) {
  await run(() => navigator.clipboard.writeText(text), t('clients.copied'))
}
</script>

<template>
  <UCard
    :data-test="`client-${client.id}`"
    :ui="{ body: 'space-y-3' }"
  >
    <div class="flex flex-wrap items-center gap-2">
      <h3 class="font-medium">
        {{ client.name }}
      </h3>
      <UBadge
        :color="state.color"
        variant="subtle"
        data-test="client-state"
      >
        {{ state.label }}
      </UBadge>
    </div>

    <p class="text-sm">
      <span class="text-[var(--ui-text-muted)]">{{ t('clients.file') }}</span>
      <code class="ms-1 break-all font-mono text-xs">{{ client.file }}</code>
      <span
        v-if="!client.fileExists"
        class="ms-1 text-[var(--ui-text-muted)]"
      >{{ t('clients.noFile') }}</span>
    </p>

    <p
      v-if="client.problem"
      class="text-sm text-[var(--ui-error)]"
      data-test="client-problem"
    >
      {{ client.problem }}
    </p>
    <p
      v-if="client.entry === 'different' && client.entryCommand"
      class="text-sm"
    >
      {{ t('clients.differentText', { command: client.entryCommand }) }}
    </p>
    <UAlert
      v-if="client.otherBridges.length > 0"
      color="warning"
      variant="subtle"
      icon="i-lucide-copy"
      :title="t('clients.twiceTitle')"
      :description="t('clients.twiceText', { names: client.otherBridges.join(', ') })"
      data-test="client-twice"
    />
    <p
      v-if="justChanged"
      class="text-sm text-[var(--ui-text-muted)]"
      data-test="client-restart"
    >
      {{ t(`clients.after.${afterKey}`) }}
    </p>

    <div class="flex flex-wrap gap-2">
      <UButton
        v-if="canInstall"
        size="sm"
        icon="i-lucide-plug"
        :loading="busy"
        data-test="client-install"
        @click="preview('install')"
      >
        {{ client.entry === 'different' ? t('clients.replace') : t('clients.install') }}
      </UButton>
      <UButton
        v-if="canRemove"
        size="sm"
        color="neutral"
        variant="outline"
        icon="i-lucide-unplug"
        :loading="busy"
        data-test="client-remove"
        @click="preview('remove')"
      >
        {{ t('clients.remove') }}
      </UButton>
      <UButton
        size="sm"
        color="neutral"
        variant="ghost"
        icon="i-lucide-code"
        data-test="client-snippet"
        @click="toggleSnippet"
      >
        {{ showSnippet ? t('clients.hideSnippet') : t('clients.showSnippet') }}
      </UButton>
      <UButton
        v-if="client.fileExists && client.entry !== 'unreadable' && importable > 0"
        size="sm"
        color="neutral"
        variant="ghost"
        icon="i-lucide-download"
        :to="`/servers/new?from=${client.id}`"
        data-test="client-import"
      >
        {{ t('clients.import', { count: importable }, importable) }}
      </UButton>
    </div>

    <div
      v-if="showSnippet && snippet"
      class="space-y-2"
      data-test="snippet"
    >
      <p
        v-if="!snippet.bridgeFound"
        class="text-sm text-[var(--ui-text-muted)]"
      >
        {{ t('clients.snippetPlaceholder') }}
      </p>
      <div class="relative">
        <pre class="overflow-auto rounded border border-[var(--ui-border)] bg-[var(--ui-bg-muted)] p-2 font-mono text-xs">{{ snippet.json }}</pre>
        <UButton
          class="absolute end-1 top-1"
          size="xs"
          color="neutral"
          variant="ghost"
          icon="i-lucide-clipboard-copy"
          :aria-label="t('clients.copy')"
          @click="copy(snippet.json)"
        />
      </div>
      <div
        v-if="snippet.command"
        class="relative"
      >
        <pre class="overflow-auto rounded border border-[var(--ui-border)] bg-[var(--ui-bg-muted)] p-2 pe-8 font-mono text-xs">{{ snippet.command }}</pre>
        <UButton
          class="absolute end-1 top-1"
          size="xs"
          color="neutral"
          variant="ghost"
          icon="i-lucide-clipboard-copy"
          :aria-label="t('clients.copy')"
          @click="copy(snippet.command)"
        />
      </div>
    </div>

    <UModal
      :open="plan !== null"
      :title="plan?.action === 'remove' ? t('clients.removeTitle', { name: client.name }) : t('clients.installTitle', { name: client.name })"
      :ui="{ content: 'max-w-3xl' }"
      @update:open="(open: boolean) => { if (!open) plan = null }"
    >
      <template #body>
        <ConfigDiff
          v-if="plan"
          :plan="plan"
        />
      </template>
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="plan = null"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            :disabled="!plan?.changes"
            :loading="busy"
            :icon="plan?.action === 'remove' ? 'i-lucide-unplug' : 'i-lucide-plug'"
            data-test="client-apply"
            @click="apply"
          >
            {{ t('clients.apply') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </UCard>
</template>
