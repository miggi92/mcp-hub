<script setup lang="ts">
import type { RenderedView } from '~/types/generated/RenderedView'

/**
 * Exactly what installing writes and runs (CATALOG.md §5, ADR-0047): the
 * command and every argument, each env variable or header, secrets masked,
 * the probe and the source with its trust. Required from every source.
 */
defineProps<{ rendered: RenderedView }>()
const { t } = useI18n()
</script>

<template>
  <div
    class="space-y-3 text-sm"
    data-test="install-confirmation"
  >
    <UAlert
      v-if="rendered.sourceId === 'local'"
      color="neutral"
      variant="subtle"
      icon="i-lucide-file-json"
      :title="t('catalog.fromLocal')"
      :description="t('catalog.template', { id: rendered.templateId, version: rendered.templateVersion })"
    />
    <UAlert
      v-else
      :color="rendered.trusted ? 'neutral' : 'warning'"
      variant="subtle"
      :icon="rendered.trusted ? 'i-lucide-shield-check' : 'i-lucide-shield-alert'"
      :title="rendered.trusted ? t('catalog.fromTrusted', { source: rendered.sourceId }) : t('catalog.fromUntrusted', { source: rendered.sourceId })"
      :description="t('catalog.template', { id: rendered.templateId, version: rendered.templateVersion })"
    />
    <dl class="space-y-2">
      <div>
        <dt class="text-[var(--ui-text-muted)]">
          {{ t('catalog.alias') }}
        </dt>
        <dd><code class="font-mono">{{ rendered.alias }}</code></dd>
      </div>
      <div v-if="rendered.command !== null">
        <dt class="text-[var(--ui-text-muted)]">
          {{ t('catalog.runs') }}
        </dt>
        <dd>
          <ol
            class="space-y-1"
            data-test="argv"
          >
            <li><code class="font-mono break-all">{{ rendered.command }}</code></li>
            <li
              v-for="(arg, i) in rendered.args"
              :key="i"
              class="ps-4"
            >
              <code class="font-mono break-all whitespace-pre-wrap">{{ arg }}</code>
            </li>
          </ol>
        </dd>
      </div>
      <div v-if="rendered.url !== null">
        <dt class="text-[var(--ui-text-muted)]">
          {{ t('catalog.connects') }}
        </dt>
        <dd><code class="font-mono break-all">{{ rendered.url }}</code></dd>
      </div>
      <div v-if="rendered.values.length || rendered.bearer !== null">
        <dt class="text-[var(--ui-text-muted)]">
          {{ rendered.command !== null ? t('catalog.env') : t('catalog.headers') }}
        </dt>
        <dd>
          <ul class="space-y-1">
            <li
              v-for="value in rendered.values"
              :key="value.name"
              data-test="rendered-value"
            >
              <code class="font-mono">{{ value.name }}</code> =
              <code
                v-if="!value.secret"
                class="font-mono break-all"
              >{{ value.value }}</code>
              <span
                v-else
                class="text-[var(--ui-text-muted)]"
              >{{ t('catalog.secretValue') }}</span>
            </li>
            <li
              v-if="rendered.bearer !== null"
              data-test="rendered-bearer"
            >
              <code class="font-mono">Authorization</code> =
              <code class="font-mono">Bearer</code>
              <span class="text-[var(--ui-text-muted)]">{{ t('catalog.bearer', { label: rendered.bearer }) }}</span>
            </li>
          </ul>
        </dd>
      </div>
      <div v-if="rendered.probe || rendered.hint">
        <dt class="text-[var(--ui-text-muted)]">
          {{ t('catalog.probe') }}
        </dt>
        <dd>
          <code
            v-if="rendered.probe"
            class="font-mono"
          >{{ rendered.probe }}</code>
          <span v-if="rendered.hint"> — {{ rendered.hint }}</span>
        </dd>
      </div>
      <div v-if="rendered.failurePatterns || rendered.lockoutAfterAttempts">
        <dt class="text-[var(--ui-text-muted)]">
          {{ t('catalog.login') }}
        </dt>
        <dd>
          {{ t('catalog.patterns', { count: rendered.failurePatterns }, rendered.failurePatterns) }}<template v-if="rendered.lockoutAfterAttempts">
            · {{ t('catalog.lockout', { count: rendered.lockoutAfterAttempts }, rendered.lockoutAfterAttempts) }}
          </template>
        </dd>
      </div>
      <div>
        <dt class="text-[var(--ui-text-muted)]">
          {{ t('catalog.starts') }}
        </dt>
        <dd>{{ t(`catalog.startPolicy.${rendered.startPolicy}`) }}</dd>
      </div>
    </dl>
  </div>
</template>
