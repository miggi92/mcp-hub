<script setup lang="ts">
import type { DraftCheck } from '~/types/generated/DraftCheck'
import type { FormValue } from '~/types/generated/FormValue'
import type { ServerDraft } from '~/types/generated/ServerDraft'
import type { ServerForm } from '~/types/generated/ServerForm'
import type { StartPolicy } from '~/types/generated/StartPolicy'
import type { ValueInput } from '~/types/generated/ValueInput'
import type { AccountView } from '~/types/generated/AccountView'
import { hubInvoke } from '~/utils/hub'

/**
 * Add a server by hand, or edit one (M4.3). A value marked secret goes to the
 * secret store when the server is saved; the form never receives one back:
 * an existing secret shows only as set or not, and stays as it is unless a
 * new value is typed.
 */
const props = defineProps<{ server?: ServerForm }>()
const emit = defineEmits<{ saved: [id: string] }>()
const { t } = useI18n()
const { run, busy } = useHubAction()

type Row = {
  key: number
  name: string
  /** `accountUser` and `accountPassword` link the value to an account (ADR-0061). */
  kind: 'literal' | 'secret' | 'accountUser' | 'accountPassword'
  /** The account a linked value comes from. */
  account: string
  /** A literal's text, or a secret's new value. */
  text: string
  /** What the server holds under this name now. */
  existing: FormValue | null
  /** A new value replaces the existing one. */
  replace: boolean
  /** The existing literal moves to the secret store. */
  toSecret: boolean
}

let next = 0
function row(existing: FormValue | null = null): Row {
  const linked = existing?.account ?? null
  return {
    key: next++,
    name: existing?.name ?? '',
    kind: linked
      ? (existing?.secret ? 'accountPassword' : 'accountUser')
      : existing?.secret || existing?.credential ? 'secret' : 'literal',
    account: linked ?? '',
    text: existing?.literal ?? '',
    existing,
    replace: false,
    toSecret: false,
  }
}

const source = props.server
const alias = ref(source?.alias ?? '')
const displayName = ref(source?.displayName ?? '')
const description = ref(source?.description ?? '')
const enabled = ref(source?.enabled ?? true)
const startPolicy = ref<StartPolicy>(source?.startPolicy ?? 'eager')
const hint = ref(source?.hint ?? '')
const kind = ref<'stdio' | 'http'>(source?.transport.type ?? 'stdio')
const command = ref(source?.transport.type === 'stdio' ? source.transport.command : '')
const args = ref(source?.transport.type === 'stdio' ? source.transport.args.join('\n') : '')
const argsMasked = source?.transport.type === 'stdio' && source.transport.argsMasked
const cwd = ref(source?.transport.type === 'stdio' ? source.transport.cwd ?? '' : '')
const url = ref(source?.transport.type === 'http' ? source.transport.url : '')
const urlMasked = source?.transport.type === 'http' && source.transport.urlMasked
// How a remote server signs in (ADR-0055). A bearer token is kept unless a
// new one is typed (ADR-0068); the form never receives it.
const auth = source?.transport.type === 'http' ? source.transport.auth : null
const bearer = auth?.kind === 'bearer'
const replaceToken = ref(false)
const token = ref('')
const oauth = ref(auth?.kind === 'oauth')
const scopes = ref((auth?.scopes ?? []).join(' '))
const clientId = ref(auth?.clientId ?? '')
const rows = ref<Row[]>((source?.values ?? []).map(v => row(v)))

/** Whether the row holds a value that is kept as it is. */
function kept(r: Row) {
  return r.existing !== null && !r.replace && !r.existing.account && (r.existing.secret || r.existing.credential)
}

function linked(r: Row) {
  return r.kind === 'accountUser' || r.kind === 'accountPassword'
}

function value(r: Row): ValueInput {
  if (kept(r)) return r.toSecret ? { kind: 'toSecret' } : { kind: 'keep' }
  if (r.kind === 'accountUser') return { kind: 'account', account: r.account, field: 'user' }
  if (r.kind === 'accountPassword') return { kind: 'account', account: r.account, field: 'password' }
  return r.kind === 'secret' ? { kind: 'secret', value: r.text } : { kind: 'literal', text: r.text }
}

// The accounts a value can be linked to (ADR-0061).
const accounts = ref<AccountView[]>([])
onMounted(async () => {
  try {
    accounts.value = await hubInvoke<AccountView[]>('accounts_list')
  }
  catch {
    // Without the list the form still edits every other value.
  }
})
const accountItems = computed(() => accounts.value.map(a => ({ label: `${a.name} (${a.user})`, value: a.id })))

function draft(): ServerDraft {
  const unchanged = (masked: boolean, type: string) => masked && kind.value === type
  return {
    alias: alias.value.trim(),
    displayName: displayName.value.trim() || null,
    description: description.value.trim() || null,
    enabled: enabled.value,
    startPolicy: startPolicy.value,
    transport: kind.value === 'stdio'
      ? {
          type: 'stdio',
          command: command.value.trim(),
          args: unchanged(argsMasked, 'stdio') ? null : args.value.split('\n').map(a => a.trim()).filter(a => a),
          cwd: cwd.value.trim() || null,
        }
      : {
          type: 'http',
          url: unchanged(urlMasked, 'http') ? null : url.value.trim(),
          auth: bearer && !oauth.value
            ? null
            : { oauth: oauth.value, scopes: scopes.value.split(/\s+/).filter(s => s), clientId: clientId.value.trim() || null },
        },
    values: rows.value.filter(r => r.name.trim()).map(r => ({ name: r.name.trim(), value: value(r) })),
    hint: hint.value.trim() || null,
    bearer: bearer && kind.value === 'http' && !oauth.value
      ? (replaceToken.value ? { kind: 'secret', value: token.value } : { kind: 'keep' })
      : null,
  }
}

// Checked as the person types; nothing is saved until they say so.
const check = ref<DraftCheck | null>(null)
let timer: ReturnType<typeof setTimeout> | undefined
watch([alias, displayName, description, kind, command, args, cwd, url, oauth, scopes, clientId, rows, hint, replaceToken, token], () => {
  clearTimeout(timer)
  timer = setTimeout(async () => {
    try {
      check.value = await hubInvoke<DraftCheck>('servers_check', { id: source?.id ?? null, draft: draft() })
    }
    catch {
      check.value = null
    }
  }, 300)
}, { deep: true, immediate: true })
onBeforeUnmount(() => clearTimeout(timer))

/** The issues whose field path starts with `prefix`. */
function issues(...prefixes: string[]) {
  const found = (check.value?.issues ?? []).filter(i => prefixes.some(p => i.path === p || i.path.startsWith(`${p}.`) || i.path.startsWith(`${p}[`)))
  return found.length ? found.map(i => i.message).join('; ') : undefined
}
const shownElsewhere = ['alias', 'transport.command', 'transport.url', 'transport.cwd', 'auth.token']
const otherIssues = computed(() => (check.value?.issues ?? []).filter(i => !shownElsewhere.includes(i.path) && !(oauth.value && i.path.startsWith('transport.auth'))))
const credentials = computed(() => new Set(check.value?.credentialLiterals ?? []))

function keepAsSecret(r: Row) {
  if (r.existing?.credential && !r.replace) r.toSecret = true
  else r.kind = 'secret'
}

const policies = computed(() => (['eager', 'lazy', 'manual'] as const).map(p => ({ label: t(`server.policy.${p}`), value: p })))
const kinds = computed(() => [
  { label: t('form.stdio'), value: 'stdio', description: t('form.stdioHint') },
  { label: t('form.http'), value: 'http', description: t('form.httpHint') },
])
const valueKinds = computed(() => [
  { label: t('form.literal'), value: 'literal' },
  { label: t('form.secret'), value: 'secret' },
  ...(accounts.value.length
    ? [
        { label: t('form.accountUser'), value: 'accountUser' },
        { label: t('form.accountPassword'), value: 'accountPassword' },
      ]
    : []),
])

async function save() {
  await run(async () => {
    if (source) {
      await hubInvoke('servers_update', { id: source.id, draft: draft() })
      emit('saved', source.id)
    }
    else {
      emit('saved', await hubInvoke<string>('servers_add', { draft: draft() }))
    }
  }, source ? t('form.updated') : t('form.added'))
  // A typed secret leaves the page once it was sent.
  for (const r of rows.value) if (r.kind === 'secret' && !kept(r)) r.text = ''
}
</script>

<template>
  <form
    class="space-y-6"
    data-test="server-form"
    @submit.prevent="save"
  >
    <section class="grid gap-4 md:grid-cols-2">
      <UFormField
        :label="t('form.alias')"
        :help="t('form.aliasHelp')"
        :error="issues('alias')"
        required
      >
        <UInput
          v-model="alias"
          class="w-full font-mono"
          data-test="alias"
        />
      </UFormField>
      <UFormField :label="t('form.displayName')">
        <UInput
          v-model="displayName"
          class="w-full"
        />
      </UFormField>
      <UFormField
        :label="t('form.description')"
        class="md:col-span-2"
      >
        <UInput
          v-model="description"
          class="w-full"
        />
      </UFormField>
      <p
        v-if="source && alias.trim() !== source.alias"
        class="text-sm text-[var(--ui-warning)] md:col-span-2"
        data-test="alias-warning"
      >
        {{ t('form.aliasChanged') }}
      </p>
    </section>

    <section class="space-y-4">
      <URadioGroup
        v-model="kind"
        :items="kinds"
        :legend="t('form.transport')"
        orientation="horizontal"
      />
      <template v-if="kind === 'stdio'">
        <UFormField
          :label="t('form.command')"
          :help="t('form.commandHelp')"
          :error="issues('transport.command')"
          required
        >
          <UInput
            v-model="command"
            class="w-full font-mono"
            data-test="command"
          />
        </UFormField>
        <UFormField
          :label="t('form.args')"
          :help="argsMasked ? t('form.argsMasked') : t('form.argsHelp')"
          :error="issues('transport.args')"
        >
          <UTextarea
            v-model="args"
            :rows="3"
            :disabled="argsMasked"
            class="w-full font-mono"
            data-test="args"
          />
        </UFormField>
        <UFormField
          :label="t('form.cwd')"
          :help="t('form.cwdHelp')"
          :error="issues('transport.cwd')"
        >
          <UInput
            v-model="cwd"
            class="w-full font-mono"
          />
        </UFormField>
      </template>
      <UFormField
        v-else
        :label="t('form.url')"
        :help="urlMasked ? t('form.urlMasked') : t('form.urlHelp')"
        :error="issues('transport.url')"
        required
      >
        <UInput
          v-model="url"
          :disabled="urlMasked"
          class="w-full font-mono"
          data-test="url"
        />
      </UFormField>
      <div
        v-if="kind === 'http'"
        class="space-y-3"
      >
        <USwitch
          v-model="oauth"
          :label="t('form.oauth')"
          :description="bearer ? t('form.oauthBearer') : t('form.oauthHelp')"
          data-test="oauth"
        />
        <template v-if="oauth">
          <UFormField
            :label="t('form.scopes')"
            :help="t('form.scopesHelp')"
            :error="issues('transport.auth.scopes')"
          >
            <UInput
              v-model="scopes"
              class="w-full font-mono"
              data-test="scopes"
            />
          </UFormField>
          <UFormField
            :label="t('form.clientId')"
            :help="t('form.clientIdHelp')"
            :error="issues('transport.auth.clientId', 'transport.auth.tokenRef')"
          >
            <UInput
              v-model="clientId"
              class="w-full font-mono"
              data-test="client-id"
            />
          </UFormField>
          <p
            v-if="auth?.kind === 'oauth'"
            class="text-sm text-[var(--ui-text-muted)]"
            data-test="oauth-state"
          >
            {{ auth.signedIn ? t('form.oauthSignedIn') : t('form.oauthNotSignedIn') }}
          </p>
        </template>
        <UFormField
          v-else-if="bearer"
          :label="t('form.bearerToken')"
          :help="t('form.bearerTokenHelp')"
          :error="issues('auth.token')"
          data-test="bearer"
        >
          <UInput
            v-if="replaceToken"
            v-model="token"
            type="password"
            autocomplete="off"
            class="w-full font-mono"
            :placeholder="t('form.secretValue')"
            data-test="bearer-token"
          />
          <div
            v-else
            class="flex items-center gap-2 text-sm"
          >
            <span
              class="text-[var(--ui-text-muted)]"
              data-test="bearer-state"
            >{{ auth?.tokenSet ? t('form.secretSet') : t('form.secretNotSet') }}</span>
            <UButton
              size="xs"
              variant="outline"
              data-test="bearer-replace"
              @click="replaceToken = true; token = ''"
            >
              {{ t('form.replace') }}
            </UButton>
          </div>
        </UFormField>
      </div>
    </section>

    <section class="space-y-3">
      <div>
        <h2 class="font-medium">
          {{ kind === 'stdio' ? t('form.env') : t('form.headers') }}
        </h2>
        <p class="text-sm text-[var(--ui-text-muted)]">
          {{ t('form.valuesHelp') }}
        </p>
      </div>
      <div
        v-for="r in rows"
        :key="r.key"
        class="space-y-1"
        data-test="value-row"
      >
        <div class="flex flex-wrap items-start gap-2">
          <UInput
            v-model="r.name"
            :placeholder="t('form.name')"
            :disabled="r.existing !== null"
            class="w-56 font-mono"
            data-test="value-name"
          />
          <template v-if="kept(r)">
            <UBadge
              :color="r.existing?.secret ? (r.existing.set ? 'success' : 'warning') : 'warning'"
              variant="subtle"
              class="mt-1"
            >
              {{ r.existing?.secret
                ? (r.existing.set ? t('form.secretSet') : t('form.secretNotSet'))
                : (r.toSecret ? t('form.movesToStore') : t('form.credentialLiteral')) }}
            </UBadge>
            <UButton
              size="sm"
              color="neutral"
              variant="outline"
              data-test="replace"
              @click="r.replace = true; r.kind = 'secret'; r.text = ''"
            >
              {{ t('form.replace') }}
            </UButton>
            <UButton
              v-if="r.existing?.credential && !r.toSecret"
              size="sm"
              color="primary"
              variant="soft"
              data-test="to-secret"
              @click="r.toSecret = true"
            >
              {{ t('form.moveToStore') }}
            </UButton>
          </template>
          <template v-else>
            <USelect
              v-model="r.kind"
              :items="valueKinds"
              class="w-36"
              data-test="value-kind"
            />
            <USelect
              v-if="linked(r)"
              v-model="r.account"
              :items="accountItems"
              :placeholder="accounts.length ? t('form.account') : t('form.noAccounts')"
              class="min-w-48 flex-1"
              data-test="value-account"
            />
            <UInput
              v-else
              v-model="r.text"
              :type="r.kind === 'secret' ? 'password' : 'text'"
              :placeholder="r.kind === 'secret' ? t('form.secretValue') : t('form.literalValue')"
              autocomplete="off"
              class="min-w-48 flex-1 font-mono"
              data-test="value-text"
            />
          </template>
          <UButton
            size="sm"
            color="neutral"
            variant="ghost"
            icon="i-lucide-trash-2"
            :aria-label="t('form.removeValue')"
            @click="rows = rows.filter(x => x.key !== r.key)"
          />
        </div>
        <p
          v-if="credentials.has(r.name.trim()) && r.kind === 'literal' && !kept(r)"
          class="text-sm text-[var(--ui-warning)]"
          data-test="credential-advice"
        >
          {{ t('form.looksLikeCredential') }}
          <UButton
            size="xs"
            variant="link"
            @click="keepAsSecret(r)"
          >
            {{ t('form.keepAsSecret') }}
          </UButton>
        </p>
      </div>
      <UButton
        size="sm"
        color="neutral"
        variant="outline"
        icon="i-lucide-plus"
        data-test="add-value"
        @click="rows.push(row())"
      >
        {{ t('form.addValue') }}
      </UButton>
    </section>

    <section class="grid gap-4 md:grid-cols-2">
      <UFormField
        :label="t('form.startPolicy')"
        :help="t(`form.policyHelp.${startPolicy}`)"
      >
        <USelect
          v-model="startPolicy"
          :items="policies"
          class="w-full"
        />
      </UFormField>
      <UFormField :label="t('form.enabled')">
        <USwitch v-model="enabled" />
      </UFormField>
      <UFormField
        :label="t('form.hint')"
        :help="t('form.hintHelp')"
        class="md:col-span-2"
      >
        <UInput
          v-model="hint"
          class="w-full"
        />
      </UFormField>
    </section>

    <UAlert
      v-if="otherIssues.length"
      color="error"
      variant="subtle"
      :title="t('form.issues')"
      data-test="form-issues"
    >
      <template #description>
        <ul>
          <li
            v-for="issue in otherIssues"
            :key="issue.path + issue.message"
          >
            <code class="font-mono">{{ issue.path }}</code>: {{ issue.message }}
          </li>
        </ul>
      </template>
    </UAlert>

    <div class="flex items-center gap-3">
      <UButton
        type="submit"
        :loading="busy"
        :disabled="!!check?.issues.length"
        data-test="save"
      >
        {{ source ? t('form.save') : t('form.add') }}
      </UButton>
      <p class="text-sm text-[var(--ui-text-muted)]">
        {{ t('form.startsAfterSave') }}
      </p>
    </div>
  </form>
</template>
