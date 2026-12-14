<script setup lang="ts">
import type { ParameterView } from '~/types/generated/ParameterView'

/**
 * A template's parameters as a form (FRONTEND.md §6). A secret field is a
 * password field; its value leaves the page with the install. Problems come
 * from the hub's own check, by parameter key. A secret in `kept` already
 * has a stored value, which an empty field keeps (ADR-0049).
 */
type Value = string | number | boolean | null
const props = defineProps<{
  parameters: ParameterView[]
  errors: Record<string, string>
  aliasKey: string | null
  kept?: string[]
}>()
const values = defineModel<Record<string, Value>>({ required: true })
const { t } = useI18n()

const keeps = (p: ParameterView) => p.secret && (props.kept ?? []).includes(p.key)

function placeholder(p: ParameterView): string | undefined {
  if (keeps(p)) return t('update.keepSecret')
  // The alias's default is a pattern of the other values: a hint, not a value.
  if (p.key === props.aliasKey && typeof p.default === 'string') return p.default
  return p.placeholder ?? undefined
}

function set(key: string, value: Value) {
  values.value = { ...values.value, [key]: value }
}
</script>

<template>
  <div class="grid gap-4 md:grid-cols-2">
    <UFormField
      v-for="p in parameters"
      :key="p.key"
      :label="p.label"
      :required="p.required && !keeps(p)"
      :help="p.help ?? undefined"
      :error="errors[p.key]"
      :data-test="`param-${p.key}`"
    >
      <USwitch
        v-if="p.kind === 'boolean'"
        :model-value="values[p.key] === true"
        @update:model-value="set(p.key, $event)"
      />
      <USelect
        v-else-if="p.kind === 'enum'"
        :model-value="(values[p.key] as string | null) ?? undefined"
        :items="p.options"
        class="w-full"
        @update:model-value="set(p.key, $event as string)"
      />
      <UInputNumber
        v-else-if="p.kind === 'number'"
        :model-value="(values[p.key] as number | null) ?? undefined"
        class="w-full"
        @update:model-value="set(p.key, $event ?? null)"
      />
      <UInput
        v-else
        :model-value="(values[p.key] as string | null) ?? ''"
        :type="p.secret ? 'password' : 'text'"
        :placeholder="placeholder(p)"
        :autocomplete="p.secret ? 'off' : undefined"
        class="w-full"
        :class="p.kind === 'path' || p.kind === 'url' ? 'font-mono' : ''"
        @update:model-value="set(p.key, $event as string)"
      />
      <template
        v-if="p.secret"
        #hint
      >
        <span class="text-xs">{{ t('catalog.secretHint') }}</span>
      </template>
    </UFormField>
  </div>
</template>
