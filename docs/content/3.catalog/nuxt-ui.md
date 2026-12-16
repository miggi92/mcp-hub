---
title: Nuxt UI
description: Look up Nuxt UI components, composables, examples and icons. Remote, no account.
---

This entry connects to the official Nuxt UI MCP server at `https://ui.nuxt.com/mcp`, which the Nuxt team runs (see [ui.nuxt.com/docs/getting-started/ai/mcp](https://ui.nuxt.com/docs/getting-started/ai/mcp)). It looks up Nuxt UI components and composables with their props, slots, events and examples, searches the documentation and the Iconify icons, and lists the templates and the migration guide.

The server is remote: nothing is installed on this computer, and it needs no account or key.

## Before you install

- `ui.nuxt.com` must be reachable. A company proxy can stand in the way.

## Install

| Field | What to enter |
|---|---|
| Alias | The prefix of the tools, `nuxt-ui` by default |
| Tools | Leave empty for every tool. To offer only some, list their names separated by commas, for example `search-components,get-component` |

The hub sends the list in the `X-MCP-Tools` header, and the server offers only those tools. The names are in the server's own documentation.

## Good to know

What the server returns comes from ui.nuxt.com and changes with it. Like every server, its answers are data for Claude, not instructions to the hub.
