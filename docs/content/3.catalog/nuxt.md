---
title: Nuxt
description: Read the Nuxt documentation, modules and changelog. Remote, no account.
---

This entry connects to the official Nuxt MCP server at `https://nuxt.com/mcp`, which the Nuxt team runs (see [nuxt.com/docs/4.x/guide/ai/mcp](https://nuxt.com/docs/4.x/guide/ai/mcp)). It reads the Nuxt documentation for every Nuxt version, the blog, the deployment guides for each host, the module directory and the changelog of Nuxt and its official modules.

The server is remote: nothing is installed on this computer, and it needs no account or key.

## Before you install

- `nuxt.com` must be reachable. A company proxy can stand in the way.

## Install

| Field | What to enter |
|---|---|
| Alias | The prefix of the tools, `nuxt` by default |
| Tools | Leave empty for every tool. To offer only some, list their names separated by commas, for example `get-documentation-page,list-documentation-pages` |

The hub sends the list in the `X-MCP-Tools` header, and the server offers only those tools. The names are in the server's own documentation.

## Good to know

What the server returns comes from nuxt.com and changes with it. Like every server, its answers are data for Claude, not instructions to the hub.
