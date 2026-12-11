<script setup lang="ts">
import type { SecretsStatus } from '~/types/generated/SecretsStatus'
import { hubInvoke, toHubError } from '~/utils/hub'

const { t } = useI18n()
const { open } = useUnlockDialog()
const status = ref<SecretsStatus | null>(null)
const password = ref('')
const again = ref('')
const problem = ref<string | null>(null)
const busy = ref(false)

const creating = computed(() => status.value?.backend === 'fileVault' && !status.value.vaultExists)

watch(open, async (isOpen) => {
  password.value = ''
  again.value = ''
  problem.value = null
  if (!isOpen) return
  try {
    status.value = await hubInvoke<SecretsStatus>('secrets_status')
  }
  catch (e) {
    problem.value = toHubError(e).message
  }
})

async function submit() {
  problem.value = null
  if (creating.value && password.value !== again.value) {
    problem.value = t('unlock.mismatch')
    return
  }
  busy.value = true
  try {
    status.value = await hubInvoke<SecretsStatus>('secrets_unlock', { password: password.value })
    open.value = false
  }
  catch (e) {
    const error = toHubError(e)
    problem.value = error.code === 'wrongPassword' ? t('unlock.wrong') : error.message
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
  <UModal
    v-model:open="open"
    :title="creating ? t('unlock.createTitle') : t('unlock.title')"
    :description="creating ? t('unlock.createText', { path: status?.vaultPath ?? '' }) : t('unlock.text')"
  >
    <template #body>
      <form
        class="space-y-3"
        @submit.prevent="submit"
      >
        <UFormField :label="creating ? t('unlock.newPassword') : t('unlock.password')">
          <UInput
            v-model="password"
            type="password"
            autocomplete="off"
            class="w-full"
            autofocus
            data-test="password"
          />
        </UFormField>
        <UFormField
          v-if="creating"
          :label="t('unlock.repeat')"
        >
          <UInput
            v-model="again"
            type="password"
            autocomplete="off"
            class="w-full"
          />
        </UFormField>
        <p
          v-if="problem"
          role="alert"
          class="text-sm text-[var(--ui-error)]"
          data-test="unlock-problem"
        >
          {{ problem }}
        </p>
        <UButton
          type="submit"
          :loading="busy"
          :disabled="!password"
        >
          {{ creating ? t('unlock.create') : t('unlock.action') }}
        </UButton>
      </form>
    </template>
  </UModal>
</template>
