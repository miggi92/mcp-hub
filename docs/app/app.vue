<script setup lang="ts">
// The site's frame (DOCS.md §2): header with search, the page navigation on
// the left, the page in the middle. Navigation and search come from the
// same content collection, at build time.
const { data: navigation } = await useAsyncData('navigation', () => queryCollectionNavigation('docs'))
const { data: files } = useLazyAsyncData('search', () => queryCollectionSearchSections('docs'), { server: false })

provide('navigation', navigation)

useSeoMeta({ titleTemplate: '%s · mcp-hub' })
</script>

<template>
  <UApp>
    <UHeader title="mcp-hub">
      <template #right>
        <UContentSearchButton />
        <UColorModeButton />
        <UButton
          to="https://github.com/miggi92/mcp-hub"
          target="_blank"
          color="neutral"
          variant="ghost"
          icon="i-lucide-github"
          aria-label="mcp-hub on GitHub"
        />
      </template>
      <template #body>
        <UContentNavigation
          :navigation="navigation ?? []"
          highlight
        />
      </template>
    </UHeader>

    <UMain>
      <UContainer>
        <UPage>
          <template #left>
            <UPageAside>
              <UContentNavigation
                :navigation="navigation ?? []"
                highlight
              />
            </UPageAside>
          </template>
          <NuxtPage />
        </UPage>
      </UContainer>
    </UMain>

    <UFooter>
      <template #left>
        <p class="text-sm text-muted">
          mcp-hub · MIT licence
        </p>
      </template>
    </UFooter>

    <ClientOnly>
      <LazyUContentSearch
        :files="files ?? []"
        :navigation="navigation ?? []"
      />
    </ClientOnly>
  </UApp>
</template>
