<script setup lang="ts">
const { t } = useI18n()
const servers = useServersStore()
const { info } = useHubStatus()

onMounted(() => servers.follow())
</script>

<template>
  <UContainer class="space-y-4 py-6">
    <div class="flex items-center justify-between">
      <h1 class="flex items-center gap-2 text-xl font-semibold">
        <HubLogo
          class="size-7 shrink-0"
          data-test="logo"
        />
        {{ t('dashboard.title') }}
      </h1>
      <div class="flex items-center gap-3">
        <span
          v-if="servers.loaded"
          class="text-sm text-[var(--ui-text-muted)]"
        >
          {{ t('dashboard.count', { count: servers.list.length }, servers.list.length) }}
        </span>
        <UButton
          to="/servers/new"
          size="sm"
          icon="i-lucide-plus"
          data-test="add-server"
        >
          {{ t('dashboard.add') }}
        </UButton>
        <UButton
          to="/catalog"
          size="sm"
          color="neutral"
          variant="outline"
          icon="i-lucide-library"
          data-test="catalog-link"
        >
          {{ t('catalog.title') }}
        </UButton>
        <UButton
          to="/calls"
          size="sm"
          color="neutral"
          variant="outline"
          icon="i-lucide-activity"
          data-test="calls-link"
        >
          {{ t('calls.title') }}
        </UButton>
        <UButton
          to="/clients"
          size="sm"
          color="neutral"
          variant="outline"
          icon="i-lucide-plug"
          data-test="clients-link"
        >
          {{ t('clients.title') }}
        </UButton>
        <UButton
          to="/settings"
          size="sm"
          color="neutral"
          variant="ghost"
          icon="i-lucide-settings"
          :aria-label="t('settings.title')"
        />
      </div>
    </div>

    <UAlert
      v-if="info?.configIssue"
      color="error"
      variant="subtle"
      icon="i-lucide-file-warning"
      :title="t('dashboard.configIssue')"
      :description="info.configIssue"
    />

    <UAlert
      v-if="servers.error"
      color="error"
      variant="subtle"
      :title="servers.error.message"
      :description="servers.error.detail ?? undefined"
      data-test="dashboard-error"
    />

    <div
      v-else-if="!servers.loaded"
      class="grid gap-4 md:grid-cols-2"
    >
      <USkeleton
        v-for="n in 2"
        :key="n"
        class="h-36"
      />
    </div>

    <UCard
      v-else-if="!servers.list.length"
      data-test="dashboard-empty"
    >
      <p>{{ t('dashboard.empty') }}</p>
      <UButton
        to="/servers/new"
        class="mt-3"
        icon="i-lucide-plus"
      >
        {{ t('dashboard.add') }}
      </UButton>
    </UCard>

    <div
      v-else
      class="grid gap-4 md:grid-cols-2"
    >
      <ServerCard
        v-for="server in servers.list"
        :key="server.id"
        :server="server"
      />
    </div>
  </UContainer>
</template>
