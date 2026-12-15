<script setup lang="ts">
import type { HelpPage } from '~/composables/useHelp'

/** One help page, rendered from the bundle (DOCS.md §5, ADR-0054). */
const { t } = useI18n()
const route = useRoute()
const help = useHelp()
// shallowRef: the page is replaced whole, and its recursive tree needs no
// deep reactivity.
const page = shallowRef<HelpPage | null>(null)
const notFound = ref(false)

const slug = computed(() => {
  const parts = route.params.slug
  return (Array.isArray(parts) ? parts : [parts]).filter(Boolean).join('/')
})

async function show() {
  notFound.value = false
  await help.load()
  page.value = help.missing.value ? null : await help.page(slug.value)
  notFound.value = !help.missing.value && !page.value
  await nextTick()
  scrollToAnchor()
}

function scrollToAnchor() {
  const id = route.hash.slice(1)
  if (!id) return
  document.getElementById(id)?.scrollIntoView({ block: 'start' })
}

async function copy(url: string) {
  await navigator.clipboard.writeText(url)
  useToast().add({ title: t('help.copied'), color: 'success' })
}

onMounted(show)
watch(slug, show)
watch(() => route.hash, () => nextTick(scrollToAnchor))
</script>

<template>
  <UContainer class="space-y-4 py-6">
    <UButton
      to="/help"
      size="xs"
      color="neutral"
      variant="ghost"
      icon="i-lucide-chevron-left"
    >
      {{ t('help.title') }}
    </UButton>

    <UAlert
      v-if="help.missing.value"
      color="warning"
      variant="subtle"
      :title="t('help.missing')"
    />
    <UAlert
      v-else-if="notFound"
      color="warning"
      variant="subtle"
      :title="t('help.notFound', { slug })"
      data-test="help-not-found"
    />

    <article
      v-if="page"
      class="max-w-3xl"
      data-test="help-page"
    >
      <h1 class="text-xl font-semibold">
        {{ page.title }}
      </h1>
      <p
        v-if="page.summary"
        class="mt-1 text-[var(--ui-text-muted)]"
      >
        {{ page.summary }}
      </p>
      <HelpBody
        :nodes="page.body"
        :slug="page.slug"
        class="mt-4"
        @copy="copy"
      />
    </article>
    <HelpBanner v-if="page" />
  </UContainer>
</template>
