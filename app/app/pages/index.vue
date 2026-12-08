<script setup lang="ts">
import { invoke } from '@tauri-apps/api/core'

interface RuntimeInfo {
  version: string
  milestone: string
  ready: boolean
}

const info = ref<RuntimeInfo | null>(null)
const error = ref<string | null>(null)

onMounted(async () => {
  try {
    info.value = await invoke<RuntimeInfo>('hub_runtime_info')
  }
  catch (e) {
    // Shown verbatim: a failure here means the shell and the WebView are not
    // talking, which is exactly what M0 exists to prove.
    error.value = e instanceof Error ? e.message : String(e)
  }
})
</script>

<template>
  <UContainer class="py-16">
    <div class="max-w-xl space-y-6">
      <div>
        <h1 class="text-2xl font-semibold">
          mcp-hub
        </h1>
        <p class="text-[var(--ui-text-muted)]">
          Scaffolding. No servers are configured, started or served yet.
        </p>
      </div>

      <UAlert
        v-if="error"
        color="error"
        variant="subtle"
        title="Could not reach the Tauri backend"
        :description="error"
      />

      <UCard v-else-if="info">
        <dl class="grid grid-cols-[auto_1fr] gap-x-6 gap-y-2 text-sm">
          <dt class="text-[var(--ui-text-muted)]">
            Version
          </dt>
          <dd class="font-mono">
            {{ info.version }}
          </dd>
          <dt class="text-[var(--ui-text-muted)]">
            Milestone
          </dt>
          <dd class="font-mono">
            {{ info.milestone }}
          </dd>
          <dt class="text-[var(--ui-text-muted)]">
            Hub ready
          </dt>
          <dd>
            <UBadge
              :color="info.ready ? 'success' : 'neutral'"
              variant="subtle"
            >
              {{ info.ready ? 'yes' : 'not yet' }}
            </UBadge>
          </dd>
        </dl>
      </UCard>

      <USkeleton
        v-else
        class="h-28 w-full"
      />

      <p class="text-sm text-[var(--ui-text-muted)]">
        Next: M1 proves the MCP proxy path end to end. See
        <code>.agents/ROADMAP.md</code>.
      </p>
    </div>
  </UContainer>
</template>
