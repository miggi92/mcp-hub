<script setup lang="ts">
import type { AutostartStatus } from '~/types/generated/AutostartStatus'
import type { CaptureLevel } from '~/types/generated/CaptureLevel'
import type { DiagnosticsSection } from '~/types/generated/DiagnosticsSection'
import type { Migration } from '~/types/generated/Migration'
import type { NotificationsView } from '~/types/generated/NotificationsView'
import type { SecretBackend } from '~/types/generated/SecretBackend'
import type { SecretsStatus } from '~/types/generated/SecretsStatus'
import type { SettingsView } from '~/types/generated/SettingsView'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

/**
 * The settings the app changes so far: where secrets live, what servers and
 * the call log default to (M4.3), starting at login and the diagnostics
 * bundle (M4.7). The rest arrive with what they set.
 */
const { t } = useI18n()
const { run, busy } = useHubAction()
const settings = ref<SettingsView | null>(null)
const secrets = ref<SecretsStatus | null>(null)
const problem = ref<HubError | null>(null)

const callTimeoutSeconds = ref(0)
const probeTimeoutMs = ref(0)
const reprobeSeconds = ref(0)
const captureLevel = ref<CaptureLevel>('summary')

function show(view: SettingsView) {
  settings.value = view
  callTimeoutSeconds.value = Math.round(view.defaultCallTimeoutMs / 1000)
  probeTimeoutMs.value = view.probeTimeoutMs
  reprobeSeconds.value = view.reprobeIntervalSeconds
  captureLevel.value = view.defaultCaptureLevel
}

async function load() {
  try {
    show(await hubInvoke<SettingsView>('settings_get'))
    secrets.value = await hubInvoke<SecretsStatus>('secrets_status')
    problem.value = null
  }
  catch (e) {
    problem.value = toHubError(e)
  }
}
onMounted(load)

// Starting at login: the operating system's own entry is the truth
// (ADR-0045).
const autostart = ref<AutostartStatus | null>(null)
const autostartProblem = ref<string | null>(null)
onMounted(async () => {
  try {
    autostart.value = await hubInvoke<AutostartStatus>('autostart_status')
  }
  catch (e) {
    autostartProblem.value = toHubError(e).message
  }
})

async function setAutostart(enabled: boolean) {
  autostartProblem.value = null
  try {
    autostart.value = await hubInvoke<AutostartStatus>('autostart_set', { enabled })
  }
  catch (e) {
    autostartProblem.value = toHubError(e).message
  }
}

// The diagnostics bundle: its manifest is shown before anything is saved.
const includePayloads = ref(false)
const manifest = ref<DiagnosticsSection[]>([])
watch(includePayloads, async (payloads) => {
  try {
    manifest.value = await hubInvoke<DiagnosticsSection[]>('diagnostics_manifest', { includePayloads: payloads })
  }
  catch {
    manifest.value = []
  }
}, { immediate: true })

async function saveDiagnostics() {
  await run(async () => {
    const path = await hubInvoke<string | null>('diagnostics_save', { includePayloads: includePayloads.value })
    if (path) useToast().add({ title: t('settings.diagnosticsSaved'), description: path, color: 'success' })
  })
}

// Desktop notifications (ADR-0062): each switch applies at once, and leaves
// the unsaved fields of the form above as they are.
const notificationKinds = ['loginBlocked', 'signInNeeded', 'updateAvailable'] as const
async function setNotification(kind: keyof NotificationsView, on: boolean) {
  await run(async () => {
    const view = await hubInvoke<SettingsView>('settings_set', { patch: { notifications: { [kind]: on } } })
    if (settings.value) settings.value = { ...settings.value, notifications: view.notifications }
  })
}

const captureLevels = computed(() => (['off', 'summary', 'full', 'trace'] as const).map(level => ({
  label: t(`settings.capture.${level}`),
  value: level,
})))

async function save() {
  await run(async () => {
    show(await hubInvoke<SettingsView>('settings_set', {
      patch: {
        defaultCallTimeoutMs: Math.round(callTimeoutSeconds.value * 1000),
        probeTimeoutMs: Math.round(probeTimeoutMs.value),
        reprobeIntervalSeconds: Math.round(reprobeSeconds.value),
        defaultCaptureLevel: captureLevel.value,
      },
    }))
  }, t('settings.saved'))
}

// Restarting the hub: Claude loses the servers until they are ready again.
const restarting = ref(false)
async function restart() {
  const done = await run(() => hubInvoke('hub_restart'), t('settings.restarted'))
  restarting.value = false
  if (done) await load()
}

// Moving the secrets to the other backend.
const moving = ref(false)
const password = ref('')
const again = ref('')
const moveProblem = ref<string | null>(null)
const target = computed<SecretBackend>(() => secrets.value?.backend === 'fileVault' ? 'keychain' : 'fileVault')
const creatingVault = computed(() => target.value === 'fileVault' && !secrets.value?.vaultExists)

watch(moving, () => {
  password.value = ''
  again.value = ''
  moveProblem.value = null
})

async function move() {
  moveProblem.value = null
  if (creatingVault.value && password.value !== again.value) {
    moveProblem.value = t('unlock.mismatch')
    return
  }
  try {
    busy.value = true
    const moved = await hubInvoke<Migration>('secrets_migrate', {
      target: target.value,
      password: target.value === 'fileVault' ? password.value : null,
    })
    moving.value = false
    useToast().add({
      title: t('settings.moved', { count: moved.moved, backend: t(`settings.backend.${moved.backend}`) }, moved.moved),
      color: 'success',
    })
    await load()
  }
  catch (e) {
    const error = toHubError(e)
    moveProblem.value = error.code === 'wrongPassword' ? t('unlock.wrong') : error.message
  }
  finally {
    // The password leaves the page as soon as it was used.
    password.value = ''
    again.value = ''
    busy.value = false
  }
}
</script>

<template>
  <UContainer class="space-y-6 py-6">
    <UButton
      to="/"
      size="xs"
      color="neutral"
      variant="ghost"
      icon="i-lucide-chevron-left"
    >
      {{ t('detail.back') }}
    </UButton>
    <h1 class="text-xl font-semibold">
      {{ t('settings.title') }}
    </h1>

    <UAlert
      v-if="problem"
      color="error"
      variant="subtle"
      :title="problem.message"
      :description="problem.detail ?? undefined"
    />

    <UAlert
      v-if="settings?.waitsForRestart"
      color="warning"
      variant="subtle"
      icon="i-lucide-rotate-cw"
      :title="t('settings.waiting')"
      :description="t('settings.waitingText')"
      data-test="waits-for-restart"
    >
      <template #actions>
        <UButton
          size="sm"
          color="warning"
          variant="outline"
          data-test="restart"
          @click="restarting = true"
        >
          {{ t('settings.restart') }}
        </UButton>
      </template>
    </UAlert>

    <UCard v-if="secrets">
      <template #header>
        <h2 class="font-medium">
          {{ t('settings.secrets') }}
        </h2>
      </template>
      <div class="space-y-3 text-sm">
        <p data-test="backend">
          {{ t('settings.backendInUse', { backend: t(`settings.backend.${secrets.backend}`) }) }}
          <UBadge
            variant="subtle"
            :color="secrets.state === 'unlocked' ? 'success' : 'warning'"
            class="ms-2"
          >
            {{ t(`settings.store.${secrets.state}`) }}
          </UBadge>
        </p>
        <p
          v-if="secrets.backend === 'fileVault' && secrets.vaultPath"
          class="text-[var(--ui-text-muted)]"
        >
          <code class="font-mono">{{ secrets.vaultPath }}</code>
        </p>
        <p class="text-[var(--ui-text-muted)]">
          {{ t(`settings.backendText.${secrets.backend}`) }}
        </p>
        <UButton
          color="neutral"
          variant="outline"
          icon="i-lucide-arrow-right-left"
          data-test="move-secrets"
          @click="moving = true"
        >
          {{ t('settings.moveTo', { backend: t(`settings.backend.${target}`) }) }}
        </UButton>
      </div>
    </UCard>

    <AccountList />

    <form
      v-if="settings"
      class="space-y-6"
      @submit.prevent="save"
    >
      <UCard>
        <template #header>
          <h2 class="font-medium">
            {{ t('settings.servers') }}
          </h2>
        </template>
        <div class="grid gap-4 md:grid-cols-3">
          <UFormField
            :label="t('settings.callTimeout')"
            :help="t('settings.callTimeoutHelp')"
          >
            <UInputNumber
              v-model="callTimeoutSeconds"
              :min="1"
              data-test="call-timeout"
            />
          </UFormField>
          <UFormField
            :label="t('settings.probeTimeout')"
            :help="t('settings.probeTimeoutHelp')"
          >
            <UInputNumber
              v-model="probeTimeoutMs"
              :min="100"
              :step="100"
            />
          </UFormField>
          <UFormField
            :label="t('settings.reprobe')"
            :help="t('settings.reprobeHelp')"
          >
            <UInputNumber
              v-model="reprobeSeconds"
              :min="5"
            />
          </UFormField>
        </div>
      </UCard>

      <UCard>
        <template #header>
          <h2 class="font-medium">
            {{ t('settings.callLog') }}
          </h2>
        </template>
        <UFormField
          :label="t('settings.captureLevel')"
          :help="t(`settings.captureHelp.${captureLevel}`)"
        >
          <USelect
            v-model="captureLevel"
            :items="captureLevels"
            class="w-48"
          />
        </UFormField>
      </UCard>

      <UButton
        type="submit"
        :loading="busy"
        data-test="save-settings"
      >
        {{ t('settings.save') }}
      </UButton>
    </form>

    <UCard v-if="settings">
      <template #header>
        <h2 class="font-medium">
          {{ t('settings.notifications') }}
        </h2>
      </template>
      <div class="space-y-3 text-sm">
        <p class="text-[var(--ui-text-muted)]">
          {{ t('settings.notificationsText') }}
        </p>
        <USwitch
          v-for="kind in notificationKinds"
          :key="kind"
          :model-value="settings.notifications[kind]"
          :label="t(`settings.notify.${kind}`)"
          :description="t(`settings.notify.${kind}Help`)"
          :disabled="busy"
          :data-test="`notify-${kind}`"
          @update:model-value="(on: boolean) => setNotification(kind, on)"
        />
      </div>
    </UCard>

    <CatalogSources />

    <UpdateCard />

    <UCard v-if="autostart || autostartProblem">
      <template #header>
        <h2 class="font-medium">
          {{ t('settings.startup') }}
        </h2>
      </template>
      <div class="space-y-2 text-sm">
        <USwitch
          v-if="autostart"
          :model-value="autostart.enabled"
          :disabled="!autostart.available"
          :label="t('settings.autostart')"
          :description="autostart.available ? t('settings.autostartHelp') : t('settings.autostartDev')"
          data-test="autostart"
          @update:model-value="setAutostart"
        />
        <p
          v-if="autostartProblem"
          class="text-[var(--ui-error)]"
          data-test="autostart-problem"
        >
          {{ autostartProblem }}
        </p>
      </div>
    </UCard>

    <UCard>
      <template #header>
        <h2 class="font-medium">
          {{ t('settings.diagnostics') }}
        </h2>
      </template>
      <div class="space-y-4 text-sm">
        <p class="text-[var(--ui-text-muted)]">
          {{ t('settings.diagnosticsText') }}
        </p>
        <ul
          class="space-y-1"
          data-test="manifest"
        >
          <li
            v-for="section in manifest"
            :key="section.name"
          >
            <code class="font-mono">{{ section.name }}</code>
            <span class="text-[var(--ui-text-muted)]"> — {{ section.contains }}</span>
          </li>
        </ul>
        <UCheckbox
          v-model="includePayloads"
          :label="t('settings.includePayloads')"
          :description="t('settings.includePayloadsHelp')"
          data-test="include-payloads"
        />
        <UButton
          color="neutral"
          variant="outline"
          icon="i-lucide-download"
          :loading="busy"
          data-test="save-diagnostics"
          @click="saveDiagnostics"
        >
          {{ t('settings.saveDiagnostics') }}
        </UButton>
      </div>
    </UCard>

    <UModal
      v-model:open="restarting"
      :title="t('settings.restartTitle')"
      :description="t('settings.restartText')"
    >
      <template #footer>
        <div class="flex justify-end gap-2">
          <UButton
            color="neutral"
            variant="ghost"
            @click="restarting = false"
          >
            {{ t('remove.cancel') }}
          </UButton>
          <UButton
            :loading="busy"
            data-test="confirm-restart"
            @click="restart"
          >
            {{ t('settings.restart') }}
          </UButton>
        </div>
      </template>
    </UModal>

    <UModal
      v-model:open="moving"
      :title="t('settings.moveTo', { backend: t(`settings.backend.${target}`) })"
      :description="t('settings.moveText')"
    >
      <template #body>
        <form
          class="space-y-3"
          @submit.prevent="move"
        >
          <template v-if="target === 'fileVault'">
            <p class="text-sm">
              {{ creatingVault ? t('settings.vaultCreate', { path: secrets?.vaultPath ?? '' }) : t('settings.vaultOpen', { path: secrets?.vaultPath ?? '' }) }}
            </p>
            <UFormField :label="creatingVault ? t('unlock.newPassword') : t('unlock.password')">
              <UInput
                v-model="password"
                type="password"
                autocomplete="off"
                class="w-full"
                data-test="move-password"
              />
            </UFormField>
            <UFormField
              v-if="creatingVault"
              :label="t('unlock.repeat')"
            >
              <UInput
                v-model="again"
                type="password"
                autocomplete="off"
                class="w-full"
              />
            </UFormField>
          </template>
          <p
            v-if="moveProblem"
            class="text-sm text-[var(--ui-error)]"
            data-test="move-problem"
          >
            {{ moveProblem }}
          </p>
          <div class="flex justify-end gap-2">
            <UButton
              color="neutral"
              variant="ghost"
              @click="moving = false"
            >
              {{ t('remove.cancel') }}
            </UButton>
            <UButton
              type="submit"
              :loading="busy"
              :disabled="target === 'fileVault' && !password"
              data-test="confirm-move"
            >
              {{ t('settings.moveConfirm') }}
            </UButton>
          </div>
        </form>
      </template>
    </UModal>
  </UContainer>
</template>
