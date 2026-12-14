<script setup lang="ts">
import type { CatalogEntryDetail } from '~/types/generated/CatalogEntryDetail'
import type { InstallPreview } from '~/types/generated/InstallPreview'
import type { RenderedView } from '~/types/generated/RenderedView'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * One catalog entry: what it is, its parameters, and installing it after a
 * confirmation that shows exactly what runs (ADR-0047). The hub checks the
 * values; the page only shows what it says.
 */
type Value = string | number | boolean | null
const { t } = useI18n()
const route = useRoute()
const source = computed(() => String(route.params.source))
const id = computed(() => String(route.params.id))

const detail = ref<CatalogEntryDetail | null>(null)
const problem = ref<HubError | null>(null)
const values = ref<Record<string, Value>>({})
const errors = ref<Record<string, string>>({})
const otherIssues = ref<string[]>([])
const freeAlias = ref<string | null>(null)
const rendered = ref<RenderedView | null>(null)
const confirming = computed({
  get: () => rendered.value !== null,
  set: (open) => { if (!open) rendered.value = null },
})
const busy = ref(false)
const installProblem = ref<HubError | null>(null)

function initial(entry: CatalogEntryDetail): Record<string, Value> {
  // Defaults prefill the form; the alias's stays a placeholder.
  return Object.fromEntries(entry.parameters.map((p) => {
    if (p.key === entry.aliasKey) return [p.key, '']
    if (p.default !== null) return [p.key, p.default]
    return [p.key, p.kind === 'boolean' ? false : p.kind === 'number' ? null : '']
  }))
}

onMounted(async () => {
  try {
    detail.value = await hubInvoke<CatalogEntryDetail>('catalog_entry', { sourceId: source.value, entryId: id.value })
    values.value = initial(detail.value)
  }
  catch (e) {
    problem.value = toHubError(e)
  }
})

const keys = computed(() => new Set(detail.value?.parameters.map(p => p.key) ?? []))

async function review() {
  busy.value = true
  installProblem.value = null
  try {
    const preview = await hubInvoke<InstallPreview>('catalog_preview', {
      sourceId: source.value,
      entryId: id.value,
      values: values.value,
    })
    errors.value = Object.fromEntries(preview.issues.filter(i => keys.value.has(i.path)).map(i => [i.path, i.message]))
    otherIssues.value = preview.issues.filter(i => !keys.value.has(i.path)).map(i => `${i.path}: ${i.message}`)
    freeAlias.value = preview.freeAlias
    rendered.value = preview.issues.length ? null : preview.rendered
  }
  catch (e) {
    installProblem.value = toHubError(e)
  }
  finally {
    busy.value = false
  }
}

function useFreeAlias() {
  if (!detail.value?.aliasKey || !freeAlias.value) return
  values.value = { ...values.value, [detail.value.aliasKey]: freeAlias.value }
  freeAlias.value = null
  void review()
}

async function install() {
  busy.value = true
  installProblem.value = null
  try {
    const serverId = await hubInvoke<string>('catalog_instantiate', {
      sourceId: source.value,
      entryId: id.value,
      values: values.value,
    })
    // Secret values leave the page with the install.
    values.value = {}
    rendered.value = null
    // The detail page shows the start and its handshake as they happen.
    await navigateTo(`/servers/${serverId}`)
  }
  catch (e) {
    installProblem.value = toHubError(e)
  }
  finally {
    busy.value = false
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
    <UAlert
      v-if="problem"
      color="error"
      variant="subtle"
      :title="problem.message"
      :description="problem.detail ?? undefined"
    />
    <template v-if="detail">
      <div class="flex flex-wrap items-center gap-2">
        <h1 class="text-xl font-semibold">
          {{ detail.entry.name }}
        </h1>
        <UBadge
          variant="subtle"
          :color="detail.entry.trusted ? 'success' : 'warning'"
          :icon="detail.entry.trusted ? 'i-lucide-shield-check' : 'i-lucide-shield-alert'"
        >
          {{ detail.entry.trusted ? t('catalog.trusted') : t('catalog.untrusted') }}
        </UBadge>
        <span class="text-sm text-[var(--ui-text-muted)]">
          {{ detail.entry.version }}<template v-if="detail.maintainer"> · {{ detail.maintainer }}</template><template v-if="detail.license"> · {{ detail.license }}</template>
        </span>
      </div>
      <p
        class="whitespace-pre-line text-sm"
        data-test="catalog-description"
      >
        {{ detail.description || detail.entry.summary }}
      </p>
      <p
        v-if="detail.homepage"
        class="text-sm text-[var(--ui-text-muted)]"
      >
        {{ t('catalog.homepage') }} <code class="font-mono break-all">{{ detail.homepage }}</code>
      </p>
      <p
        v-if="detail.requires.length"
        class="text-sm text-[var(--ui-text-muted)]"
      >
        {{ t('catalog.requires') }}
        <template
          v-for="(r, i) in detail.requires"
          :key="r.name"
        >
          <template v-if="i">
            ,
          </template>{{ r.name }}<template v-if="r.minVersion">
            ≥ {{ r.minVersion }}
          </template>
        </template>
      </p>
      <UAlert
        v-if="detail.lockoutAfterAttempts"
        color="warning"
        variant="subtle"
        icon="i-lucide-lock"
        :title="t('catalog.lockoutTitle', { count: detail.lockoutAfterAttempts }, detail.lockoutAfterAttempts)"
        :description="t('catalog.lockoutText')"
      />
      <p
        v-if="detail.entry.installed"
        class="text-sm"
      >
        {{ t('catalog.installedMore', { count: detail.entry.installed }, detail.entry.installed) }}
      </p>

      <UCard>
        <form
          class="space-y-4"
          @submit.prevent="review"
        >
          <ParameterForm
            v-model="values"
            :parameters="detail.parameters"
            :errors="errors"
            :alias-key="detail.aliasKey"
          />
          <UAlert
            v-if="freeAlias"
            color="info"
            variant="subtle"
            :title="t('catalog.aliasTaken', { alias: freeAlias })"
            data-test="free-alias"
          >
            <template #actions>
              <UButton
                size="sm"
                variant="outline"
                data-test="use-free-alias"
                @click="useFreeAlias"
              >
                {{ t('catalog.useAlias', { alias: freeAlias }) }}
              </UButton>
            </template>
          </UAlert>
          <UAlert
            v-if="otherIssues.length"
            color="error"
            variant="subtle"
            :title="t('catalog.problems')"
            :description="otherIssues.join('\n')"
            class="whitespace-pre-line"
          />
          <UAlert
            v-if="installProblem && !confirming"
            color="error"
            variant="subtle"
            :title="installProblem.message"
            :description="installProblem.detail ?? undefined"
            class="whitespace-pre-line"
          />
          <UButton
            type="submit"
            :loading="busy"
            icon="i-lucide-eye"
            data-test="review-install"
          >
            {{ t('catalog.review') }}
          </UButton>
        </form>
      </UCard>
    </template>

    <UModal
      v-model:open="confirming"
      :title="t('catalog.confirmTitle')"
      :description="t('catalog.confirmText')"
      :ui="{ content: 'max-w-2xl' }"
    >
      <template #body>
        <InstallConfirmation
          v-if="rendered"
          :rendered="rendered"
        />
        <p
          v-if="installProblem"
          class="mt-3 whitespace-pre-line text-sm text-[var(--ui-error)]"
          data-test="install-problem"
        >
          {{ installProblem.message }}<template v-if="installProblem.detail">
            — {{ installProblem.detail }}
          </template>
        </p>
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
            :loading="busy"
            icon="i-lucide-download"
            data-test="confirm-install"
            @click="install"
          >
            {{ t('catalog.install') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </UContainer>
</template>
