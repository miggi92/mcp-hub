<script setup lang="ts">
import type { ServerSummary } from '~/types/generated/ServerSummary'

/**
 * A server that signs in with OAuth and waits for the person (ADR-0055). The
 * sign-in page opens in their own browser, never in the WebView; the address
 * is also shown to copy, in case no browser opened.
 */
const props = defineProps<{ server: ServerSummary }>()
const { t } = useI18n()
const servers = useServersStore()
const { run, busy } = useHubAction()

/** The address of the sign-in under way, per server, kept across pages. */
const addresses = useState<Record<string, { url: string, opened: boolean }>>('sign-in-addresses', () => ({}))
const current = computed(() => props.server.signingIn ? addresses.value[props.server.id] : undefined)

async function signIn() {
  await run(async () => {
    const started = await servers.signIn(props.server.id)
    addresses.value = { ...addresses.value, [props.server.id]: { url: started.authUrl, opened: started.opened } }
  })
}

async function copy(url: string) {
  await navigator.clipboard.writeText(url)
  useToast().add({ title: t('signIn.copied'), color: 'success' })
}
</script>

<template>
  <UAlert
    color="warning"
    variant="subtle"
    icon="i-lucide-key-round"
    :title="server.signingIn ? t('signIn.waiting') : t('signIn.title')"
    data-test="sign-in-notice"
  >
    <template #description>
      <div class="space-y-2">
        <template v-if="server.signingIn">
          <p>{{ current?.opened === false ? t('signIn.notOpened') : t('signIn.opened') }}</p>
          <span
            v-if="current"
            class="inline-flex max-w-full items-center gap-1"
          >
            <code
              class="truncate font-mono text-xs"
              data-test="sign-in-address"
            >{{ current.url }}</code>
            <UButton
              size="xs"
              color="neutral"
              variant="ghost"
              icon="i-lucide-copy"
              :aria-label="t('signIn.copy')"
              data-test="sign-in-copy"
              @click="copy(current.url)"
            />
          </span>
          <div>
            <UButton
              size="xs"
              color="neutral"
              variant="outline"
              :loading="busy"
              data-test="sign-in-cancel"
              @click="run(() => servers.cancelSignIn(server.id))"
            >
              {{ t('signIn.cancel') }}
            </UButton>
          </div>
        </template>
        <template v-else>
          <p
            v-if="server.lastError"
            data-test="sign-in-reason"
          >
            {{ server.lastError.message }}
          </p>
          <p class="text-xs">
            {{ t('signIn.how') }}
          </p>
          <UButton
            size="xs"
            icon="i-lucide-log-in"
            :loading="busy"
            data-test="sign-in"
            @click="signIn"
          >
            {{ t('signIn.action') }}
          </UButton>
        </template>
      </div>
    </template>
  </UAlert>
</template>
