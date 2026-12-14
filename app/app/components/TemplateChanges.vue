<script setup lang="ts">
import type { ChangeView } from '~/types/generated/ChangeView'
import type { ShownView } from '~/types/generated/ShownView'

/**
 * What taking a newer template changes (CATALOG.md §5, ADR-0049): each field
 * as it is and as it would be. A secret is named, never shown.
 */
defineProps<{ changes: ChangeView[] }>()
const { t } = useI18n()

function text(shown: ShownView | null) {
  if (!shown) return null
  return shown.secret ? t('catalog.secretValue') : shown.value
}
</script>

<template>
  <div
    class="space-y-2 text-sm"
    data-test="template-changes"
  >
    <p
      v-if="!changes.length"
      class="text-[var(--ui-text-muted)]"
    >
      {{ t('update.nothing') }}
    </p>
    <table
      v-else
      class="w-full table-fixed border-collapse"
    >
      <thead>
        <tr class="text-left text-[var(--ui-text-muted)]">
          <th class="w-1/4 pb-1 font-normal">
            {{ t('update.field') }}
          </th>
          <th class="pb-1 font-normal">
            {{ t('update.before') }}
          </th>
          <th class="pb-1 font-normal">
            {{ t('update.after') }}
          </th>
        </tr>
      </thead>
      <tbody>
        <tr
          v-for="change in changes"
          :key="change.field"
          class="border-t border-[var(--ui-border)] align-top"
          data-test="template-change"
        >
          <td class="py-1 pe-2">
            <code class="font-mono text-xs break-all">{{ change.field }}</code>
          </td>
          <td class="py-1 pe-2">
            <code
              v-if="text(change.before) !== null"
              class="font-mono text-xs break-all whitespace-pre-wrap text-[var(--ui-error)]"
            >{{ text(change.before) }}</code>
            <span
              v-else
              class="text-xs text-[var(--ui-text-muted)]"
            >{{ t('update.absent') }}</span>
          </td>
          <td class="py-1">
            <code
              v-if="text(change.after) !== null"
              class="font-mono text-xs break-all whitespace-pre-wrap text-[var(--ui-success)]"
            >{{ text(change.after) }}</code>
            <span
              v-else
              class="text-xs text-[var(--ui-text-muted)]"
            >{{ t('update.absent') }}</span>
          </td>
        </tr>
      </tbody>
    </table>
  </div>
</template>
