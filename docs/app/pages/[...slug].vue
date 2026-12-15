<script setup lang="ts">
// One documentation page, rendered from content/ (DOCS.md §2).
const route = useRoute()
const { data: page } = await useAsyncData(route.path, () => queryCollection('docs').path(route.path).first())
if (!page.value) {
  throw createError({ statusCode: 404, statusMessage: 'Page not found', fatal: true })
}

const { data: surround } = await useAsyncData(`${route.path}-surround`, () =>
  queryCollectionItemSurroundings('docs', route.path, { fields: ['description'] }),
)

// Every page links to its source (DOCS.md §2).
const editUrl = computed(() =>
  `https://github.com/miggi92/mcp-hub/edit/main/docs/content/${page.value!.stem}.${page.value!.extension}`,
)

useSeoMeta({
  title: page.value.title,
  description: page.value.description,
})
</script>

<template>
  <UPage v-if="page">
    <UPageHeader
      :title="page.title"
      :description="page.description"
    />
    <UPageBody>
      <ContentRenderer :value="page" />
      <USeparator />
      <UButton
        :to="editUrl"
        target="_blank"
        color="neutral"
        variant="link"
        icon="i-lucide-pencil"
        class="px-0"
      >
        Edit this page
      </UButton>
      <UContentSurround :surround="surround ?? []" />
    </UPageBody>
    <template
      v-if="page.body?.toc?.links?.length"
      #right
    >
      <UContentToc :links="page.body.toc.links" />
    </template>
  </UPage>
</template>
