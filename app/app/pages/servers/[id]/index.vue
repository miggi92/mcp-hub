<script setup lang="ts">
import type { Capabilities } from '~/types/generated/Capabilities'
import type { ServerDetail } from '~/types/generated/ServerDetail'
import { hubInvoke, toHubError, type HubError } from '~/utils/hub'
import { relativeTime } from '~/utils/time'

const route = useRoute()
const { t, locale } = useI18n()
const servers = useServersStore()
const id = computed(() => String(route.params.id))
const server = computed(() => servers.byId[id.value])

const detail = ref<ServerDetail | null>(null)
const problem = ref<HubError | null>(null)
const capabilities = ref<Capabilities | null>(null)
const capabilitiesProblem = ref<HubError | null>(null)
const tab = ref('overview')

async function load() {
  try {
    detail.value = await hubInvoke<ServerDetail>('servers_get', { id: id.value })
    problem.value = null
  }
  catch (e) {
    problem.value = toHubError(e)
  }
}

async function loadCapabilities() {
  try {
    capabilities.value = await hubInvoke<Capabilities>('servers_capabilities', { id: id.value })
    capabilitiesProblem.value = null
  }
  catch (e) {
    capabilities.value = null
    capabilitiesProblem.value = toHubError(e)
  }
}

onMounted(async () => {
  await servers.follow()
  await load()
})

// What the server reports changes with its state: read again on a change.
watch(() => server.value?.status, async () => {
  await load()
  if (tab.value === 'capabilities' || tab.value === 'run') await loadCapabilities()
})
watch(tab, (now) => {
  if (now === 'capabilities' || now === 'run') loadCapabilities()
})

const tabs = computed(() => [
  { label: t('detail.tabs.overview'), value: 'overview', slot: 'overview' as const },
  { label: t('detail.tabs.configuration'), value: 'configuration', slot: 'configuration' as const },
  { label: t('detail.tabs.capabilities'), value: 'capabilities', slot: 'capabilities' as const },
  { label: t('detail.tabs.run'), value: 'run', slot: 'run' as const },
  { label: t('detail.tabs.calls'), value: 'calls', slot: 'calls' as const },
  { label: t('detail.tabs.logs'), value: 'logs', slot: 'logs' as const },
  { label: t('detail.tabs.auth'), value: 'auth', slot: 'auth' as const },
])
</script>

<template>
  <UContainer class="space-y-4 py-6">
    <UButton
      to="/"
      size="xs"
      color="neutral"
      variant="ghost"
      icon="i-lucide-chevron-left"
    >
      {{ t('detail.back') }}
    </UButton>

    <UAlert
      v-if="problem"
      color="error"
      variant="subtle"
      :title="problem.message"
      :description="problem.detail ?? undefined"
    />

    <template v-if="server">
      <div class="flex flex-wrap items-center gap-3">
        <h1 class="text-xl font-semibold">
          {{ server.displayName ?? server.alias }}
        </h1>
        <ServerStateBadge :status="server.status" />
        <span class="text-sm text-[var(--ui-text-muted)]">
          {{ t('detail.since', { when: relativeTime(server.statusSince, locale) }) }}
        </span>
      </div>
      <p
        v-if="server.description"
        class="text-sm"
      >
        {{ server.description }}
      </p>

      <UTabs
        v-model="tab"
        :items="tabs"
        variant="link"
      >
        <template #overview>
          <div class="space-y-4 pt-3">
            <ServerProblem :server="server" />
            <TemplateUpdateNotice :server-id="server.id" />
            <dl class="grid grid-cols-[auto_1fr] gap-x-6 gap-y-2 text-sm">
              <dt>{{ t('detail.alias') }}</dt>
              <dd><code class="font-mono">{{ server.alias }}</code></dd>
              <dt>{{ t('detail.transport') }}</dt>
              <dd>{{ t(`server.transport.${server.transport}`) }} · <code class="font-mono">{{ server.target }}</code></dd>
              <dt>{{ t('detail.startPolicy') }}</dt>
              <dd>{{ t(`server.policy.${server.startPolicy}`) }}</dd>
              <template v-if="server.counts">
                <dt>{{ t('detail.offers') }}</dt>
                <dd>
                  {{ t('server.tools', { count: server.counts.tools }, server.counts.tools) }},
                  {{ t('server.resources', { count: server.counts.resources + server.counts.resourceTemplates }, server.counts.resources + server.counts.resourceTemplates) }},
                  {{ t('server.prompts', { count: server.counts.prompts }, server.counts.prompts) }}
                </dd>
              </template>
              <template v-if="detail?.reported">
                <dt>{{ t('detail.reported') }}</dt>
                <dd>{{ detail.reported.name }} {{ detail.reported.version }}</dd>
              </template>
              <template v-if="detail?.protocolVersion">
                <dt>{{ t('detail.protocol') }}</dt>
                <dd>{{ detail.protocolVersion }}</dd>
              </template>
              <template v-if="server.probe">
                <dt>{{ t('detail.probe') }}</dt>
                <dd>
                  <code class="font-mono">{{ server.probe.target }}</code> ·
                  {{ server.probe.reachable
                    ? t('detail.reachable', { ms: server.probe.milliseconds ?? 0 })
                    : (server.probe.error ?? t('detail.unreachable')) }}
                </dd>
              </template>
            </dl>
          </div>
        </template>

        <template #configuration>
          <div
            v-if="detail"
            class="space-y-3 pt-3 text-sm"
          >
            <UButton
              :to="`/servers/${server.id}/edit`"
              size="sm"
              icon="i-lucide-pencil"
              data-test="edit"
            >
              {{ t('detail.edit') }}
            </UButton>
            <UButton
              :to="`/servers/${server.id}/template`"
              size="sm"
              color="neutral"
              variant="outline"
              icon="i-lucide-copy-plus"
              class="ms-2"
              data-test="save-as-template"
            >
              {{ t('saveAs.button') }}
            </UButton>
            <dl class="grid grid-cols-[auto_1fr] gap-x-6 gap-y-2">
              <template v-if="detail.command">
                <dt>{{ t('detail.command') }}</dt>
                <dd><code class="break-all font-mono">{{ detail.command }}</code></dd>
                <dt>{{ t('detail.args') }}</dt>
                <dd>
                  <code
                    v-if="detail.args.length"
                    class="break-all font-mono"
                  >{{ detail.args.join(' ') }}</code>
                  <span v-else>—</span>
                </dd>
                <dt>{{ t('detail.cwd') }}</dt>
                <dd><code class="font-mono">{{ detail.cwd ?? t('detail.defaultCwd') }}</code></dd>
              </template>
              <template v-if="detail.url">
                <dt>{{ t('detail.url') }}</dt>
                <dd><code class="break-all font-mono">{{ detail.url }}</code></dd>
              </template>
              <dt>{{ detail.command ? t('detail.env') : t('detail.headers') }}</dt>
              <dd>
                <ul v-if="detail.values.length">
                  <li
                    v-for="value in detail.values"
                    :key="value.name"
                  >
                    <code class="font-mono">{{ value.name }}</code>
                    <UBadge
                      size="sm"
                      variant="outline"
                      :color="value.kind === 'secret' ? 'success' : 'neutral'"
                      class="ms-2"
                    >
                      {{ t(`detail.kind.${value.kind}`) }}
                    </UBadge>
                  </li>
                </ul>
                <span v-else>—</span>
              </dd>
              <template v-if="detail.tags.length">
                <dt>{{ t('detail.tags') }}</dt>
                <dd>{{ detail.tags.join(', ') }}</dd>
              </template>
            </dl>
          </div>
        </template>

        <template #capabilities>
          <div class="space-y-4 pt-3 text-sm">
            <p
              v-if="capabilitiesProblem"
              class="text-[var(--ui-text-muted)]"
            >
              {{ capabilitiesProblem.code === 'notRunning' ? t('detail.notRunning') : capabilitiesProblem.message }}
            </p>
            <template v-else-if="capabilities">
              <section>
                <h2 class="mb-2 font-semibold">
                  {{ t('server.tools', { count: capabilities.tools.length }, capabilities.tools.length) }}
                </h2>
                <ul class="space-y-2">
                  <li
                    v-for="tool in capabilities.tools"
                    :key="tool.exposed"
                  >
                    <code class="font-mono">{{ tool.exposed }}</code>
                    <UBadge
                      v-if="tool.readOnly"
                      size="sm"
                      variant="outline"
                      color="neutral"
                      class="ms-2"
                    >
                      {{ t('detail.readOnlyHint') }}
                    </UBadge>
                    <UBadge
                      v-if="tool.destructive"
                      size="sm"
                      variant="outline"
                      color="warning"
                      class="ms-2"
                    >
                      {{ t('detail.destructiveHint') }}
                    </UBadge>
                    <p
                      v-if="tool.description"
                      class="text-[var(--ui-text-muted)]"
                    >
                      {{ tool.description }}
                    </p>
                  </li>
                </ul>
                <p
                  v-if="capabilities.tools.some(tool => tool.readOnly !== null || tool.destructive !== null)"
                  class="mt-2 text-xs text-[var(--ui-text-muted)]"
                >
                  {{ t('detail.hintsNote') }}
                </p>
              </section>
              <section v-if="capabilities.resources.length || capabilities.resourceTemplates.length">
                <h2 class="mb-2 font-semibold">
                  {{ t('server.resources', { count: capabilities.resources.length + capabilities.resourceTemplates.length }, capabilities.resources.length + capabilities.resourceTemplates.length) }}
                </h2>
                <ul class="space-y-1">
                  <li
                    v-for="resource in [...capabilities.resources, ...capabilities.resourceTemplates]"
                    :key="resource.exposed"
                  >
                    <code class="font-mono">{{ resource.exposed }}</code> {{ resource.name }}
                  </li>
                </ul>
              </section>
              <section v-if="capabilities.prompts.length">
                <h2 class="mb-2 font-semibold">
                  {{ t('server.prompts', { count: capabilities.prompts.length }, capabilities.prompts.length) }}
                </h2>
                <ul class="space-y-1">
                  <li
                    v-for="prompt in capabilities.prompts"
                    :key="prompt.exposed"
                  >
                    <code class="font-mono">{{ prompt.exposed }}</code>
                    <span v-if="prompt.description"> — {{ prompt.description }}</span>
                  </li>
                </ul>
              </section>
            </template>
          </div>
        </template>

        <template #run>
          <div class="pt-3">
            <p
              v-if="capabilitiesProblem"
              class="text-sm text-[var(--ui-text-muted)]"
              data-test="run-not-running"
            >
              {{ capabilitiesProblem.code === 'notRunning' ? t('runner.notRunning') : capabilitiesProblem.message }}
            </p>
            <ToolRunner
              v-else-if="capabilities"
              :key="server.id"
              :server-id="server.id"
              :capabilities="capabilities"
            />
          </div>
        </template>

        <template #calls>
          <div class="pt-3">
            <CallLog :server-id="server.id" />
          </div>
        </template>

        <template #logs>
          <div class="pt-3">
            <LogViewer :server-id="server.id" />
          </div>
        </template>

        <template #auth>
          <div class="space-y-3 pt-3 text-sm">
            <AuthBlockNotice
              v-if="server.status === 'authBlocked'"
              :server="server"
            />
            <p v-else-if="server.login">
              {{ t('auth.used', { count: server.login.failedAttempts }, server.login.failedAttempts) }}
            </p>
            <p v-else>
              {{ t('auth.clean') }}
            </p>
            <p class="text-[var(--ui-text-muted)]">
              {{ t('auth.policy') }}
            </p>
          </div>
        </template>
      </UTabs>
    </template>

    <p v-else-if="servers.loaded">
      {{ t('detail.gone') }}
    </p>
  </UContainer>
</template>
