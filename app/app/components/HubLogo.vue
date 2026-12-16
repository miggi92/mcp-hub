<script setup lang="ts">
// The logo's mark (build-assets/logo-mark.svg, ADR-0058), inline so it
// follows the colour mode: the light surfaces get the mark's colours, the
// dark mode those of the app icon. Decorative: the text next to it names
// the page.
</script>

<template>
  <svg
    viewBox="12 12 96 96"
    aria-hidden="true"
    focusable="false"
    class="hub-logo"
  >
    <g
      fill="none"
      stroke-linecap="round"
      class="hub-logo-lines"
    >
      <path d="M32 90 C32 72 60 72 60 58" />
      <path d="M88 90 C88 72 60 72 60 58" />
      <path d="M60 90 L60 58" />
    </g>
    <line
      x1="60"
      y1="58"
      x2="60"
      y2="36"
      stroke-linecap="round"
      class="hub-logo-uplink"
    />
    <g class="hub-logo-servers">
      <circle
        cx="32"
        cy="90"
        r="8"
      />
      <circle
        cx="60"
        cy="90"
        r="8"
      />
      <circle
        cx="88"
        cy="90"
        r="8"
      />
    </g>
    <circle
      cx="60"
      cy="58"
      r="11"
      class="hub-logo-hub"
    />
    <circle
      cx="60"
      cy="29"
      r="9"
      class="hub-logo-client"
    />
  </svg>
</template>

<style scoped>
.hub-logo-lines { stroke: #4A64A0; stroke-width: 4.5; }
.hub-logo-uplink { stroke: var(--color-hub-500); stroke-width: 5; }
.hub-logo-servers { fill: var(--color-mint-500); }
.hub-logo-hub { fill: var(--color-hub-500); }
.hub-logo-client { fill: var(--ui-bg); stroke: var(--color-hub-500); stroke-width: 5; }

:global(.dark) .hub-logo-uplink,
:global(.dark) .hub-logo-client { stroke: var(--color-hub-400); }
:global(.dark) .hub-logo-hub { fill: var(--color-hub-400); }
:global(.dark) .hub-logo-servers { fill: var(--color-mint-300); }
</style>
