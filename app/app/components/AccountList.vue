<script setup lang="ts">
import type { AccountView } from '~/types/generated/AccountView'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * The accounts (ADR-0061): a user and a password several servers share.
 * Saving one restarts every server that uses it; a password typed here goes
 * straight to the secret store and is never shown again.
 */
const { t, te } = useI18n()
const { run, busy } = useHubAction()
const accounts = ref<AccountView[]>([])
const problem = ref<HubError | null>(null)

async function load() {
  try {
    accounts.value = await hubInvoke<AccountView[]>('accounts_list')
    problem.value = null
  }
  catch (e) {
    problem.value = toHubError(e)
  }
}
onMounted(load)

const kinds = computed(() => [
  { label: t('accounts.kinds.sap-id'), value: 'sap-id' },
  { label: t('accounts.kinds.none'), value: 'none' },
])
function kindLabel(kind: string | null) {
  if (!kind) return null
  const key = `accounts.kinds.${kind}`
  return te(key) ? t(key) : kind
}

// One form serves adding and editing: `editing` is the account's id, or
// 'new'. The password field is empty; empty keeps the stored one.
const editing = ref<string | null>(null)
const name = ref('')
const kind = ref('')
const user = ref('')
const password = ref('')

function open(account: AccountView | null) {
  editing.value = account?.id ?? 'new'
  name.value = account?.name ?? ''
  kind.value = account?.kind ?? 'sap-id'
  user.value = account?.user ?? ''
  password.value = ''
}

function close() {
  editing.value = null
  password.value = ''
}

async function save() {
  const id = editing.value
  if (!id) return
  let restarted = 0
  const ok = await run(async () => {
    if (id === 'new') {
      await hubInvoke<string>('accounts_create', {
        account: { name: name.value, kind: kind.value === 'none' ? null : kind.value, user: user.value, password: password.value },
      })
    }
    else {
      restarted = await hubInvoke<number>('accounts_update', {
        id,
        patch: { name: name.value, user: user.value, password: password.value || null },
      })
    }
  })
  // The typed password leaves the page either way.
  password.value = ''
  if (!ok) return
  useToast().add({
    title: id === 'new'
      ? t('accounts.created', { name: name.value })
      : restarted ? t('accounts.saved', { count: restarted }, restarted) : t('accounts.savedNone'),
    color: 'success',
  })
  close()
  await load()
}

const deleting = ref<AccountView | null>(null)
const confirmingDelete = computed({
  get: () => deleting.value !== null,
  set: (o) => { if (!o) deleting.value = null },
})
async function remove() {
  const account = deleting.value
  if (!account) return
  deleting.value = null
  if (await run(() => hubInvoke('accounts_delete', { id: account.id }), t('accounts.deleted'))) {
    await load()
  }
}

const valid = computed(() => name.value.trim() && user.value.trim() && (editing.value !== 'new' || password.value))
</script>

<template>
  <UCard data-test="accounts">
    <template #header>
      <div class="flex items-center gap-2">
        <h2 class="font-medium">
          {{ t('accounts.title') }}
        </h2>
        <UButton
          v-if="editing === null"
          class="ms-auto"
          size="sm"
          variant="outline"
          icon="i-lucide-plus"
          data-test="account-add"
          @click="open(null)"
        >
          {{ t('accounts.add') }}
        </UButton>
      </div>
    </template>
    <div class="space-y-4 text-sm">
      <p class="text-[var(--ui-text-muted)]">
        {{ t('accounts.intro') }}
      </p>
      <UAlert
        v-if="problem"
        color="error"
        variant="subtle"
        :title="problem.message"
        :description="problem.detail ?? undefined"
      />
      <p
        v-if="!accounts.length && editing === null && !problem"
        class="text-[var(--ui-text-muted)]"
        data-test="accounts-none"
      >
        {{ t('accounts.none') }}
      </p>
      <ul class="space-y-3">
        <li
          v-for="account in accounts"
          :key="account.id"
          class="space-y-1"
          data-test="account"
        >
          <div class="flex flex-wrap items-center gap-2">
            <span class="font-medium">{{ account.name }}</span>
            <span class="font-mono text-xs">{{ account.user }}</span>
            <UBadge
              size="sm"
              variant="subtle"
              :color="account.passwordSet ? 'success' : 'warning'"
            >
              {{ account.passwordSet ? t('accounts.passwordSet') : t('accounts.passwordNotSet') }}
            </UBadge>
            <div class="ms-auto flex gap-1">
              <UButton
                size="xs"
                color="neutral"
                variant="ghost"
                icon="i-lucide-pencil"
                :data-test="`account-edit-${account.id}`"
                @click="open(account)"
              >
                {{ t('accounts.edit') }}
              </UButton>
              <UButton
                size="xs"
                color="error"
                variant="ghost"
                icon="i-lucide-trash-2"
                :disabled="account.usedBy.length > 0"
                :title="account.usedBy.length ? t('accounts.deleteBlocked') : undefined"
                :data-test="`account-delete-${account.id}`"
                @click="deleting = account"
              >
                {{ t('accounts.delete') }}
              </UButton>
            </div>
          </div>
          <p class="text-xs text-[var(--ui-text-muted)]">
            <template v-if="kindLabel(account.kind)">
              {{ kindLabel(account.kind) }} ·
            </template>
            {{ account.usedBy.length ? t('accounts.usedBy', { servers: account.usedBy.join(', ') }) : t('accounts.unused') }}
          </p>
        </li>
      </ul>

      <form
        v-if="editing !== null"
        class="space-y-3 rounded-md border border-[var(--ui-border)] p-3"
        data-test="account-form"
        @submit.prevent="save"
      >
        <div class="grid gap-3 md:grid-cols-2">
          <UFormField :label="t('accounts.name')">
            <UInput
              v-model="name"
              :placeholder="t('accounts.namePlaceholder')"
              class="w-full"
              data-test="account-name"
            />
          </UFormField>
          <UFormField
            v-if="editing === 'new'"
            :label="t('accounts.kind')"
            :help="t('accounts.kindHelp')"
          >
            <USelect
              v-model="kind"
              :items="kinds"
              class="w-full"
              data-test="account-kind"
            />
          </UFormField>
          <UFormField :label="t('accounts.user')">
            <UInput
              v-model="user"
              autocomplete="off"
              class="w-full font-mono"
              data-test="account-user"
            />
          </UFormField>
          <UFormField :label="t('accounts.password')">
            <UInput
              v-model="password"
              type="password"
              autocomplete="new-password"
              :placeholder="editing === 'new' ? undefined : t('accounts.passwordKeep')"
              class="w-full font-mono"
              data-test="account-password"
            />
          </UFormField>
        </div>
        <div class="flex justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="close"
          >
            {{ t('accounts.cancel') }}
          </UButton>
          <UButton
            type="submit"
            :loading="busy"
            :disabled="!valid"
            data-test="account-save"
          >
            {{ editing === 'new' ? t('accounts.create') : t('accounts.save') }}
          </UButton>
        </div>
      </form>
    </div>

    <UModal
      v-model:open="confirmingDelete"
      :title="t('accounts.deleteConfirm', { name: deleting?.name ?? '' })"
    >
      <template #footer>
        <div class="flex w-full justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="confirmingDelete = false"
          >
            {{ t('accounts.cancel') }}
          </UButton>
          <UButton
            color="error"
            data-test="confirm-delete-account"
            @click="remove"
          >
            {{ t('accounts.delete') }}
          </UButton>
        </div>
      </template>
    </UModal>
  </UCard>
</template>
