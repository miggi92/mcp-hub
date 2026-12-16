<script setup lang="ts">
// The app's own logo component (ADR-0058), so the site and the app show the
// same mark in the same colours.
import HubLogo from '../../app/app/components/HubLogo.vue'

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
      <template #title>
        <span class="flex items-center gap-2">
          <HubLogo class="size-6 shrink-0" />
          mcp-hub
        </span>
      </template>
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
