<script setup lang="ts">
import type { UpdateChannelView } from '~/types/generated/UpdateChannelView'
import { noteNodes } from '~/utils/help'
import { toHubError } from '~/utils/hub'

/**
 * Updates in Settings (UPDATES.md §3, ADR-0053): the version running, the
 * channel, the daily check, and a newer version with its notes. Installing
 * restarts the hub and Claude has to reconnect, so the default is to install
 * when mcp-hub quits; "Restart now" is the second choice.
 */
const { t } = useI18n()
const updates = useUpdatesStore()
const busy = ref(false)
const problem = ref<string | null>(null)

onMounted(() => void updates.follow())

const status = computed(() => updates.status)
// The release notes as the help shows a page: allowed elements only, no HTML
// (ADR-0059).
const notes = computed(() => noteNodes(status.value?.available?.notes ?? []))

async function copyLink(url: string) {
  await navigator.clipboard.writeText(url)
  useToast().add({ title: t('help.copied'), color: 'success' })
}
const progress = computed(() => {
  const s = status.value
  if (!s?.downloaded || !s.total) return null
  return Math.min(100, Math.round((s.downloaded / s.total) * 100))
})
const channels = computed(() => [
  { label: t('updates.stable'), value: 'stable' as UpdateChannelView },
  { label: t('updates.beta'), value: 'beta' as UpdateChannelView },
])

async function act(work: () => Promise<void>) {
  busy.value = true
  problem.value = null
  try {
    await work()
  }
  catch (e) {
    const error = toHubError(e)
    problem.value = error.detail ? `${error.message}: ${error.detail}` : error.message
  }
  finally {
    busy.value = false
  }
}

async function copyPage(url: string) {
  await navigator.clipboard.writeText(url)
  useToast().add({ title: t('updates.copied'), color: 'success' })
}
</script>

<template>
  <UCard
    v-if="status"
    id="updates"
  >
    <template #header>
      <div class="flex items-center gap-2">
        <h2 class="font-medium">
          {{ t('updates.title') }}
        </h2>
        <span class="text-sm text-[var(--ui-text-muted)]">{{ t('updates.running', { version: status.current }) }}</span>
        <UButton
          to="/whats-new"
          size="xs"
          color="neutral"
          variant="ghost"
          icon="i-lucide-sparkles"
          class="ms-auto"
        >
          {{ t('whatsNew.title') }}
        </UButton>
      </div>
    </template>
    <div class="space-y-4 text-sm">
      <div class="flex flex-wrap items-end gap-4">
        <UFormField
          :label="t('updates.channel')"
          :help="t('updates.channelHelp')"
        >
          <USelect
            :model-value="status.channel"
            :items="channels"
            class="w-40"
            data-test="update-channel"
            @update:model-value="(v: UpdateChannelView) => act(() => updates.set({ channel: v }))"
          />
        </UFormField>
        <USwitch
          :model-value="status.autoCheck"
          :label="t('updates.autoCheck')"
          data-test="update-auto-check"
          @update:model-value="(v: boolean) => act(() => updates.set({ autoCheck: v }))"
        />
        <UButton
          color="neutral"
          variant="outline"
          icon="i-lucide-refresh-cw"
          :loading="status.checking"
          :disabled="busy"
          class="ms-auto"
          data-test="update-check"
          @click="act(updates.check)"
        >
          {{ t('updates.check') }}
        </UButton>
      </div>

      <p
        v-if="status.lastChecked && !status.available"
        class="text-[var(--ui-text-muted)]"
        data-test="up-to-date"
      >
        {{ t('updates.upToDate', { when: new Date(status.lastChecked).toLocaleString() }) }}
      </p>

      <UAlert
        v-if="problem || status.problem"
        color="warning"
        variant="subtle"
        :title="t('updates.problem')"
        :description="problem ?? status.problem ?? undefined"
        data-test="update-problem"
      />

      <div
        v-if="status.available"
        class="space-y-3 rounded-md border border-[var(--ui-border)] p-3"
        data-test="update-available"
      >
        <p class="font-medium">
          {{ t('updates.available', { version: status.available.version }) }}
        </p>
        <div
          v-if="notes.length"
          class="max-h-64 overflow-auto text-[var(--ui-text-muted)] [&>div>:first-child]:mt-0"
          data-test="update-notes"
        >
          <HelpBody
            :nodes="notes"
            slug=""
            @copy="copyLink"
          />
        </div>

        <template v-if="status.available.installable">
          <p class="text-[var(--ui-text-muted)]">
            {{ t('updates.restartNotice') }}
          </p>
          <UProgress
            v-if="status.downloading"
            :model-value="progress"
            data-test="update-progress"
          />
          <div
            v-if="!status.ready"
            class="flex gap-2"
          >
            <UButton
              icon="i-lucide-download"
              :loading="status.downloading"
              :disabled="busy"
              data-test="update-download"
              @click="act(updates.download)"
            >
              {{ t('updates.download') }}
            </UButton>
          </div>
          <div
            v-else
            class="flex flex-wrap items-center gap-2"
          >
            <UBadge
              color="success"
              variant="subtle"
              icon="i-lucide-check"
              data-test="update-ready"
            >
              {{ t('updates.onQuit') }}
            </UBadge>
            <UButton
              color="neutral"
              variant="outline"
              icon="i-lucide-rotate-cw"
              :loading="busy"
              data-test="update-install-now"
              @click="act(updates.installNow)"
            >
              {{ t('updates.restartNow') }}
            </UButton>
          </div>
        </template>
        <div
          v-else
          class="space-y-2"
          data-test="update-manual"
        >
          <p class="text-[var(--ui-text-muted)]">
            {{ t('updates.manual') }}
          </p>
          <div class="flex items-center gap-2">
            <code class="break-all font-mono text-xs">{{ status.available.pageUrl }}</code>
            <UButton
              size="xs"
              color="neutral"
              variant="ghost"
              icon="i-lucide-copy"
              :aria-label="t('updates.copy')"
              @click="copyPage(status.available.pageUrl)"
            />
          </div>
        </div>
      </div>
    </div>
  </UCard>
</template>
