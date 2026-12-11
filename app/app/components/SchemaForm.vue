<script setup lang="ts">
import type { Field } from '~/utils/schemaForm'

/**
 * The fields of a tool's or prompt's arguments. Nothing is filled in for the
 * person: a default the server names shows as a hint only (FRONTEND.md §4).
 */
defineProps<{ fields: Field[] }>()
const values = defineModel<Record<string, string>>({ required: true })
const { t } = useI18n()

function set(name: string, value: unknown) {
  values.value = { ...values.value, [name]: value === undefined || value === null ? '' : String(value) }
}

const booleanItems = computed(() => [
  { label: t('runner.unset'), value: '' },
  { label: 'true', value: 'true' },
  { label: 'false', value: 'false' },
])
</script>

<template>
  <div class="space-y-3">
    <p
      v-if="!fields.length"
      class="text-sm text-[var(--ui-text-muted)]"
    >
      {{ t('runner.noArguments') }}
    </p>
    <UFormField
      v-for="field in fields"
      :key="field.name"
      :label="field.name"
      :description="field.description ?? undefined"
      :hint="field.hint ? t('runner.defaultHint', { value: field.hint }) : (field.kind === 'json' ? t('runner.jsonHint') : undefined)"
      :required="field.required"
    >
      <USelect
        v-if="field.kind === 'boolean'"
        :model-value="values[field.name] ?? ''"
        :items="booleanItems"
        class="w-40"
        :data-test="`field-${field.name}`"
        @update:model-value="set(field.name, $event)"
      />
      <USelect
        v-else-if="field.kind === 'enum'"
        :model-value="values[field.name] ?? ''"
        :items="[{ label: t('runner.unset'), value: '' }, ...field.options.map(o => ({ label: o, value: o }))]"
        class="w-full"
        :data-test="`field-${field.name}`"
        @update:model-value="set(field.name, $event)"
      />
      <UTextarea
        v-else-if="field.kind === 'json'"
        :model-value="values[field.name] ?? ''"
        :rows="3"
        autoresize
        class="w-full font-mono"
        :data-test="`field-${field.name}`"
        @update:model-value="set(field.name, $event)"
      />
      <UInput
        v-else
        :model-value="values[field.name] ?? ''"
        :type="field.kind === 'string' ? 'text' : 'number'"
        class="w-full"
        autocomplete="off"
        :data-test="`field-${field.name}`"
        @update:model-value="set(field.name, $event)"
      />
    </UFormField>
  </div>
</template>
