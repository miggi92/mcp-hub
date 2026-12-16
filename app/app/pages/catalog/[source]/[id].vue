<script setup lang="ts">
import type { AccountUse } from '~/types/generated/AccountUse'
import type { AccountView } from '~/types/generated/AccountView'
import type { CatalogEntryDetail } from '~/types/generated/CatalogEntryDetail'
import type { InstallPreview } from '~/types/generated/InstallPreview'
import type { ChangeView } from '~/types/generated/ChangeView'
import type { RenderedView } from '~/types/generated/RenderedView'
import type { UpdatePreviewView } from '~/types/generated/UpdatePreviewView'
import type { UpdateStart } from '~/types/generated/UpdateStart'
import { helpRoute } from '~/utils/help'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * One catalog entry: what it is, its parameters, and installing it after a
 * confirmation that shows exactly what runs (ADR-0047). The hub checks the
 * values; the page only shows what it says.
 *
 * With `?server=<id>` it takes a newer version of the template for that
 * server instead (ADR-0049): the form starts from the values the server was
 * installed with, a stored secret left empty is kept, and the confirmation
 * shows what changes before anything is written.
 */
type Value = string | number | boolean | null
const { t, te } = useI18n()
const help = useHelp()
onMounted(() => void help.load())
const route = useRoute()
const source = computed(() => String(route.params.source))
const id = computed(() => String(route.params.id))
const serverId = computed(() => typeof route.query.server === 'string' ? route.query.server : null)
const update = ref<UpdateStart | null>(null)
const changes = ref<ChangeView[]>([])
const catalogStore = useCatalogStore()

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

// An entry that signs in with an account (ADR-0061): an account of its kind
// is offered, or the user and password typed become a new one. `choice` is
// the account's id, or 'new'.
const accounts = ref<AccountView[]>([])
const choice = ref('new')
const saveAccount = ref(true)
const accountName = ref('')
const fitting = computed(() => accounts.value.filter(a => a.kind === detail.value?.account?.kind))
const accountItems = computed(() => [
  ...fitting.value.map(a => ({ label: t('accounts.useExisting', { name: a.name, user: a.user }), value: a.id })),
  { label: t('accounts.enterNew'), value: 'new' },
])
const usesAccount = computed(() => Boolean(detail.value?.account) && !update.value)
function accountUse(): AccountUse | null {
  if (!usesAccount.value) return null
  if (choice.value !== 'new') return { kind: 'existing', id: choice.value }
  return saveAccount.value ? { kind: 'new', name: accountName.value.trim() || detail.value?.entry.name || '' } : null
}
// With an account chosen, its user and password are not asked for.
const shownParameters = computed(() => {
  const named = detail.value?.account
  if (!detail.value || !named || !usesAccount.value || choice.value === 'new') return detail.value?.parameters ?? []
  return detail.value.parameters.filter(p => p.key !== named.user && p.key !== named.password)
})

onMounted(async () => {
  try {
    detail.value = await hubInvoke<CatalogEntryDetail>('catalog_entry', { sourceId: source.value, entryId: id.value })
    values.value = initial(detail.value)
    if (detail.value.account && !serverId.value) {
      const kind = detail.value.account.kind
      accountName.value = te(`accounts.kinds.${kind}`) ? t('accounts.namePlaceholder') : detail.value.entry.name
      try {
        accounts.value = await hubInvoke<AccountView[]>('accounts_list')
      }
      catch {
        // Without the list the entry installs with its own user and password.
      }
      choice.value = fitting.value[0]?.id ?? 'new'
    }
    if (serverId.value) {
      update.value = await hubInvoke<UpdateStart>('catalog_update_start', { serverId: serverId.value })
      values.value = { ...values.value, ...update.value.values }
    }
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
    let preview: InstallPreview
    if (update.value) {
      const updating = await hubInvoke<UpdatePreviewView>('catalog_update_preview', {
        serverId: update.value.update.serverId,
        values: values.value,
      })
      changes.value = updating.changes
      preview = updating
    }
    else {
      preview = await hubInvoke<InstallPreview>('catalog_preview', {
        sourceId: source.value,
        entryId: id.value,
        values: values.value,
        account: accountUse(),
      })
    }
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

async function ignoreUpdate() {
  if (!update.value) return
  const { serverId: target, to } = update.value.update
  busy.value = true
  try {
    await hubInvoke('catalog_update_ignore', { serverId: target, version: to })
    await catalogStore.reload()
    await navigateTo(`/servers/${target}`)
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
    if (update.value) {
      const target = update.value.update.serverId
      await hubInvoke('catalog_update_apply', { serverId: target, values: values.value })
      values.value = {}
      rendered.value = null
      await catalogStore.reload()
      await navigateTo(`/servers/${target}`)
      return
    }
    const serverId = await hubInvoke<string>('catalog_instantiate', {
      sourceId: source.value,
      entryId: id.value,
      values: values.value,
      account: accountUse(),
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
          v-if="detail.entry.sourceId === 'local'"
          variant="subtle"
          color="neutral"
          icon="i-lucide-file-json"
        >
          {{ t('catalog.local') }}
        </UBadge>
        <UBadge
          v-else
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
      <UButton
        v-if="detail.docsSlug && help.has(detail.docsSlug)"
        :to="helpRoute(detail.docsSlug)"
        size="xs"
        color="neutral"
        variant="link"
        icon="i-lucide-book-open"
        class="px-0"
        data-test="catalog-docs"
      >
        {{ t('catalog.docs') }}
      </UButton>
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

      <UAlert
        v-if="update"
        color="info"
        variant="subtle"
        icon="i-lucide-git-compare"
        :title="t('update.title', { alias: update.update.alias, from: update.update.from, to: update.update.to })"
        :description="t('update.text')"
        data-test="update-banner"
      >
        <template #actions>
          <UButton
            size="sm"
            color="neutral"
            variant="outline"
            :loading="busy"
            data-test="ignore-update"
            @click="ignoreUpdate"
          >
            {{ t('update.ignore', { version: update.update.to }) }}
          </UButton>
        </template>
      </UAlert>

      <UCard>
        <form
          class="space-y-4"
          @submit.prevent="review"
        >
          <div
            v-if="usesAccount"
            class="space-y-2"
            data-test="install-account"
          >
            <UFormField
              :label="t('accounts.install')"
              :help="t('accounts.installHelp')"
            >
              <USelect
                v-model="choice"
                :items="accountItems"
                class="w-full"
                data-test="install-account-choice"
              />
            </UFormField>
            <div
              v-if="choice === 'new'"
              class="flex flex-wrap items-end gap-3"
            >
              <UCheckbox
                v-model="saveAccount"
                :label="t('accounts.saveAsAccount')"
                data-test="install-save-account"
              />
              <UInput
                v-if="saveAccount"
                v-model="accountName"
                :aria-label="t('accounts.saveAsName')"
                class="w-56"
                data-test="install-account-name"
              />
            </div>
          </div>
          <ParameterForm
            v-model="values"
            :parameters="shownParameters"
            :errors="errors"
            :alias-key="detail.aliasKey"
            :kept="update?.kept ?? []"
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
            {{ update ? t('update.review') : t('catalog.review') }}
          </UButton>
        </form>
      </UCard>
    </template>

    <UModal
      v-model:open="confirming"
      :title="update ? t('update.confirmTitle', { alias: update.update.alias }) : t('catalog.confirmTitle')"
      :description="update ? t('update.confirmText') : t('catalog.confirmText')"
      :ui="{ content: 'max-w-2xl' }"
    >
      <template #body>
        <div
          v-if="update"
          class="mb-4 space-y-2"
        >
          <h3 class="text-sm font-medium">
            {{ t('update.changes') }}
          </h3>
          <TemplateChanges :changes="changes" />
        </div>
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
            :icon="update ? 'i-lucide-git-compare' : 'i-lucide-download'"
            data-test="confirm-install"
            @click="install"
          >
            {{ update ? t('update.apply', { version: update.update.to }) : t('catalog.install') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </UContainer>
</template>
