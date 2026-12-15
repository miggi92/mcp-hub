<template>
  <UApp>
    <div class="flex h-screen flex-col">
      <main class="min-h-0 flex-1 overflow-auto">
        <NuxtPage />
      </main>
      <HubStatusBar />
    </div>
    <UnlockDialog />
    <AutostartOffer />
    <WhatsNewOffer />
  </UApp>
</template>
