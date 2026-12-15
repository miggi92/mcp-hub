import { h, type PropType, type VNodeChild } from 'vue'
import { NuxtLink, UButton } from '#components'
import type { HelpNode } from '~/composables/useHelp'
import { docsLinkRoute } from '~/utils/help'

/**
 * A help page's body (DOCS.md §3, ADR-0054). It is data, not HTML: each node
 * becomes a Vue element only if its tag is on this list, with only the
 * attributes listed for it. There is no `v-html` and no raw-HTML sink, so a
 * mistake in the content cannot become markup in the app.
 */
const ALLOWED: Record<string, { attrs: string[], class?: string }> = {
  p: { attrs: [], class: 'my-3 leading-relaxed' },
  h2: { attrs: ['id'], class: 'mt-8 mb-3 scroll-mt-4 text-lg font-semibold' },
  h3: { attrs: ['id'], class: 'mt-6 mb-2 scroll-mt-4 font-semibold' },
  h4: { attrs: ['id'], class: 'mt-4 mb-2 scroll-mt-4 font-medium' },
  ul: { attrs: [], class: 'my-3 list-disc space-y-1 ps-6' },
  ol: { attrs: ['start'], class: 'my-3 list-decimal space-y-1 ps-6' },
  li: { attrs: [] },
  strong: { attrs: [], class: 'font-semibold' },
  em: { attrs: [] },
  del: { attrs: [] },
  code: { attrs: [], class: 'rounded bg-[var(--ui-bg-elevated)] px-1 font-mono text-[0.9em]' },
  pre: { attrs: [], class: 'my-3 overflow-auto rounded bg-[var(--ui-bg-elevated)] p-3 font-mono text-xs [&_code]:bg-transparent [&_code]:p-0' },
  blockquote: { attrs: [], class: 'my-3 border-s-4 border-[var(--ui-border)] ps-3 text-[var(--ui-text-muted)]' },
  hr: { attrs: [], class: 'my-6 border-[var(--ui-border)]' },
  br: { attrs: [] },
  table: { attrs: [], class: 'my-3 w-full border-collapse text-sm' },
  thead: { attrs: [] },
  tbody: { attrs: [] },
  tr: { attrs: [], class: 'border-b border-[var(--ui-border)]' },
  th: { attrs: ['align'], class: 'px-2 py-1 text-start font-medium' },
  td: { attrs: ['align'], class: 'px-2 py-1 align-top' },
}

export default defineComponent({
  name: 'HelpBody',
  props: {
    nodes: { type: Array as PropType<HelpNode[]>, required: true },
    slug: { type: String, required: true },
  },
  emits: ['copy'],
  setup(props, { emit }) {
    function link(attrs: Record<string, string>, children: VNodeChild[]): VNodeChild {
      const href = attrs.href ?? ''
      const route = docsLinkRoute(href, props.slug)
      if (route) {
        return h(NuxtLink, { to: route, class: 'text-[var(--ui-primary)] underline underline-offset-2' }, () => children)
      }
      // The WebView opens nothing outside the app: an address on the web is
      // shown and can be copied (ADR-0054).
      if (href.startsWith('https://')) {
        return h('span', { class: 'inline-flex items-baseline gap-1' }, [
          h('span', { class: 'underline decoration-dotted underline-offset-2', title: href }, children),
          h(UButton, {
            'size': 'xs',
            'color': 'neutral',
            'variant': 'link',
            'icon': 'i-lucide-copy',
            'class': 'p-0',
            'aria-label': href,
            'onClick': () => emit('copy', href),
          }),
        ])
      }
      return h('span', children)
    }

    function render(node: HelpNode): VNodeChild {
      if (typeof node === 'string') return node
      const [tag, attrs, ...rest] = node
      const children = rest.map(render)
      if (tag === 'a') return link(attrs, children)
      const allowed = ALLOWED[tag]
      if (!allowed) return h('span', children)
      const kept: Record<string, string> = {}
      for (const key of allowed.attrs) {
        if (attrs[key] !== undefined) kept[key] = attrs[key]
      }
      return h(tag, { ...kept, class: allowed.class }, children)
    }

    return () => h('div', { class: 'text-sm' }, props.nodes.map(render))
  },
})
