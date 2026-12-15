<script setup lang="ts">
/**
 * The bundled help describes the installed version; the site may be newer
 * (DOCS.md §5). Its address is shown to copy: the WebView opens nothing on
 * the web.
 */
const { t } = useI18n()
const { meta } = useHelp()

async function copy() {
  if (!meta.value) return
  await navigator.clipboard.writeText(meta.value.site)
  useToast().add({ title: t('help.copied'), color: 'success' })
}
</script>

<template>
  <UAlert
    v-if="meta"
    color="neutral"
    variant="subtle"
    icon="i-lucide-book-open"
    data-test="help-banner"
    :title="t('help.banner', { version: meta.version, date: meta.date })"
  >
    <template #description>
      <span class="inline-flex flex-wrap items-center gap-1">
        {{ t('help.online') }}
        <code class="font-mono">{{ meta.site }}</code>
        <UButton
          size="xs"
          color="neutral"
          variant="ghost"
          icon="i-lucide-copy"
          :aria-label="t('help.copy')"
          @click="copy"
        />
      </span>
    </template>
  </UAlert>
</template>
