<script setup lang="ts">
import type { RunResult } from '~/types/generated/RunResult'

/** How a manual run ended: its outcome, what went wrong, and the answer. */
defineProps<{ result: RunResult }>()
const { t } = useI18n()
</script>

<template>
  <div
    class="space-y-2"
    data-test="run-result"
  >
    <div class="flex flex-wrap items-center gap-2 text-sm">
      <RunOutcomeBadge :outcome="result.outcome" />
      <span class="text-[var(--ui-text-muted)]">{{ t('calls.ms', { ms: result.durationMs }) }}</span>
    </div>
    <p
      v-if="result.message"
      class="whitespace-pre-wrap break-words text-sm"
      data-test="run-message"
    >
      {{ result.message }}
    </p>
    <ul
      v-if="result.issues.length"
      class="list-inside list-disc text-sm"
      data-test="run-issues"
    >
      <li
        v-for="issue in result.issues"
        :key="`${issue.path}:${issue.message}`"
      >
        <code
          v-if="issue.path"
          class="font-mono"
        >{{ issue.path }}</code>
        {{ issue.message }}
      </li>
    </ul>
    <JsonView
      v-if="result.result"
      :payload="result.result"
      data-test="run-answer"
    />
  </div>
</template>
