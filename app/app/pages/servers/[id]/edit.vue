<script setup lang="ts">
import type { ServerForm } from '~/types/generated/ServerForm'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'

const route = useRoute()
const { t } = useI18n()
const { run, busy } = useHubAction()
const id = computed(() => String(route.params.id))
const form = ref<ServerForm | null>(null)
const problem = ref<HubError | null>(null)
const removing = ref(false)
const withSecrets = ref(false)

onMounted(async () => {
  try {
    form.value = await hubInvoke<ServerForm>('servers_form', { id: id.value })
  }
  catch (e) {
    problem.value = toHubError(e)
  }
})

async function saved() {
  await navigateTo(`/servers/${id.value}`)
}

async function remove() {
  const done = await run(
    () => hubInvoke('servers_remove', { id: id.value, withSecrets: withSecrets.value }),
    t('remove.done'),
  )
  if (done) {
    removing.value = false
    await navigateTo('/')
  }
}
</script>

<template>
  <UContainer class="space-y-4 py-6">
    <UButton
      :to="`/servers/${id}`"
      size="xs"
      color="neutral"
      variant="ghost"
      icon="i-lucide-chevron-left"
    >
      {{ t('form.backToServer') }}
    </UButton>

    <UAlert
      v-if="problem"
      color="error"
      variant="subtle"
      :title="problem.message"
      :description="problem.detail ?? undefined"
    />

    <template v-else-if="form">
      <h1 class="text-xl font-semibold">
        {{ t('form.editTitle', { name: form.displayName ?? form.alias }) }}
      </h1>
      <ServerForm
        :server="form"
        @saved="saved"
      />

      <USeparator />
      <section class="space-y-2">
        <h2 class="font-medium">
          {{ t('remove.title') }}
        </h2>
        <p class="text-sm text-[var(--ui-text-muted)]">
          {{ t('remove.text') }}
        </p>
        <UButton
          color="error"
          variant="outline"
          icon="i-lucide-trash-2"
          data-test="remove"
          @click="removing = true"
        >
          {{ t('remove.action') }}
        </UButton>
      </section>

      <UModal
        v-model:open="removing"
        :title="t('remove.confirmTitle', { name: form.displayName ?? form.alias })"
        :description="t('remove.confirmText')"
      >
        <template #body>
          <UCheckbox
            v-model="withSecrets"
            :label="t('remove.withSecrets')"
            :description="t('remove.withSecretsHint')"
            data-test="with-secrets"
          />
        </template>
        <template #footer>
          <div class="flex justify-end gap-2">
            <UButton
              color="neutral"
              variant="ghost"
              @click="removing = false"
            >
              {{ t('remove.cancel') }}
            </UButton>
            <UButton
              color="error"
              :loading="busy"
              data-test="confirm-remove"
              @click="remove"
            >
              {{ t('remove.action') }}
            </UButton>
          </div>
        </template>
      </UModal>
    </template>

    <USkeleton
      v-else
      class="h-64"
    />
  </UContainer>
</template>
