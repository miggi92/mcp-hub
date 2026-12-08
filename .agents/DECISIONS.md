# Decisions

Architecture Decision Records for mcp-hub. Append-only: supersede an ADR with a new
one instead of rewriting it. Every agent working on this repo MUST read this file
before proposing a change to stack or structure.

Status values: `accepted` | `superseded by ADR-xxxx` | `proposed`

---

## ADR-0001 — The hub is an aggregating MCP proxy, not a config generator

**Status:** accepted · 2026-12-08

**Context.** Two ways to let a user manage MCP servers for Claude: (a) write the
client's config files (`.mcp.json`, `claude_desktop_config.json`) and have the client
spawn each server itself, or (b) register a single MCP server with the client that
owns all downstream servers and republishes their capabilities.

**Decision.** (b). The hub is one MCP server from Claude's point of view. It starts,
supervises and talks to every downstream server itself and re-exposes their tools,
resources and prompts under a namespace.

**Consequences.**
- Enable/disable/add/remove takes effect immediately via `notifications/tools/list_changed`; no client restart.
- Secrets never have to be written into a client config file in plaintext.
- The hub becomes a single point of failure and must be robust about child-process lifecycle.
- Tool names get longer because of namespacing (see ADR-0007).
- One extra hop of latency per call; negligible next to model latency.

---

## ADR-0002 — Desktop shell is Tauri v2, core logic is Rust

**Status:** accepted · 2026-12-08

**Context.** The hub must run locally as an installable desktop app with a tray
presence. Electron and Tauri v2 were both considered. Electron would allow one
TypeScript codebase (UI + proxy core) with the mature TS MCP SDK, at roughly 150 MB
bundle size.

**Decision.** Tauri v2 with the core in Rust, using the official Rust MCP SDK
(`rmcp`, 3.x line) for both the server and the client side.

**Consequences.**
- Small installer (single-digit MB), low idle memory — matters for a process that runs all day.
- The proxy core, process supervisor and secret store are Rust. The UI is the only TypeScript.
- `rmcp` is younger than the TypeScript SDK; expect to track its releases and occasionally work around gaps. Pin the version and review on upgrade.
- No Node runtime in the bundle. Downstream servers that need Node use the user's own install (see ADR-0009).

---

## ADR-0003 — Frontend is Nuxt 4 + Nuxt UI 4, built as a static SPA

**Status:** accepted · 2026-12-08

**Context.** The user wants Nuxt with Nuxt UI. Tauri serves a static frontend bundle;
there is no Node server at runtime.

**Decision.** Nuxt 4 in SPA mode (`ssr: false`) with Nuxt UI 4, built to static assets
that Tauri serves from the app bundle. Nuxt UI 4 requires Nuxt 4 — do not mix with
Nuxt 3.

**Consequences.**
- No Nitro server routes, no SSR, no server-side data fetching. All data comes from Tauri IPC commands.
- Nuxt's dev server is used during development, with Tauri in dev mode pointing at it.
- Nuxt UI 4 includes the former Pro components; no license needed.

---

## ADR-0004 — Claude attaches two ways: a stdio bridge and a local HTTP endpoint

**Status:** accepted · 2026-12-08

**Context.** Claude Desktop launches MCP servers as stdio child processes. Claude Code
additionally supports a streamable-HTTP transport. The hub is a long-running GUI app,
so it cannot itself be the process the client spawns.

**Decision.** Ship both:

1. `mcp-hub-bridge` — a small stdio binary the client spawns. It forwards JSON-RPC over
   a local IPC channel (named pipe on Windows, Unix domain socket elsewhere) to the
   running hub. Full duplex, so server-initiated requests (sampling, elicitation, roots)
   work.
2. `http://127.0.0.1:<port>/mcp` — streamable HTTP per MCP revision `2026-07-28`,
   bearer-token protected, bound to loopback only.

**Consequences.**
- The bridge is the primary and most compatible path; the HTTP endpoint is for clients that prefer it and for debugging with `curl`.
- Revision `2026-07-28` made streamable HTTP POST-based without protocol-level sessions, which constrains server-to-client requests. The IPC bridge is not subject to that, which is why it stays primary.
- Two transports to keep in sync; both must route into the same core rather than duplicate logic.

---

## ADR-0005 — Secrets live in the OS keychain, with an encrypted-file fallback

**Status:** accepted · 2026-12-08

**Context.** API keys and OAuth tokens for downstream servers must not sit in a
plaintext config. Tauri's own secrets plugin (Stronghold) is an encrypted vault with a
password callback; a native keychain plugin exists only as a third-party crate.

**Decision.** Define a `SecretStore` trait in the core with two implementations:

- `KeychainStore` — the Rust `keyring` crate (Windows Credential Manager, macOS Keychain, Secret Service). Default.
- `FileVaultStore` — AES-256-GCM over a file, key derived from a master password with Argon2id. Used when no native store is available, or when the user explicitly picks portability.

The config file never contains a secret value, only a reference (see DATA-MODEL.md).

**Consequences.**
- No dependency on a third-party Tauri plugin for the default path.
- Export/import of a configuration is possible without exporting secrets.
- The file vault needs an unlock step at hub start; design the UI for it from the beginning.

---

## ADR-0006 — Claude first, but the core stays client-neutral

**Status:** accepted · 2026-12-08

**Decision.** MVP targets Claude Code and Claude Desktop. No Claude-specific logic in
the core: everything client-specific (config file locations, install snippets) lives in
a `clients` module behind a trait, so Cursor and VS Code can be added later.

---

## ADR-0007 — Namespacing by alias prefix with deterministic collision handling

**Status:** accepted · 2026-12-08

**Decision.** Downstream capabilities are republished prefixed with the server's alias:

- tools: `{alias}_{toolName}`
- prompts: `{alias}_{promptName}`
- resources: URI rewritten to `mcphub://{alias}/{original-uri}`

The alias is user-editable, constrained to `^[a-z0-9][a-z0-9-]{0,30}$`, and unique per
hub. Names are clamped to MCP's 128-character limit; on overflow the middle is elided
and a 4-character hash of the full original name is appended, so the result stays
stable and unique. The `hub_` prefix is reserved for the hub's own meta tools.

**Consequences.** Predictable, readable names. Renaming an alias changes tool names,
which can invalidate a model's learned habits — warn in the UI before renaming.

---

## ADR-0008 — Configuration is a single JSON file, atomically written

**Status:** accepted · 2026-12-08

**Decision.** `config.json` in the app config dir, schema-versioned, written
write-to-temp-then-rename. No database in the MVP. Runtime state (process status,
health, last error) is in memory only and never persisted.

**Consequences.** Human-readable, diffable, easy to back up and share (minus secrets).
Revisit if per-call history or metrics are ever persisted — that belongs in SQLite,
not here.

---

## ADR-0009 — The hub does not bundle runtimes

**Status:** accepted · 2026-12-08

**Decision.** Downstream stdio servers are launched with the user's own `node`, `npx`,
`uvx`, `python` or a plain binary path. The hub detects which runtimes are present and
surfaces a clear error when a server's required runtime is missing, but ships none.

**Consequences.** Small bundle, no runtime-version fights. The hub must give good
diagnostics ("`npx` not found on PATH") instead of a cryptic spawn failure.

---

## ADR-0010 — Auto-update through the Tauri updater against GitHub Releases

**Status:** accepted · 2026-12-08

**Context.** The project will be public on GitHub. Users should not have to hunt for
new versions.

**Decision.** Use `tauri-plugin-updater`. The update manifest and artifacts are
published as GitHub Releases assets from a tagged CI build. Artifacts are signed with
the Tauri updater keypair; the public key is compiled into the app, the private key
lives only in GitHub Actions secrets. Updates are checked on start and then daily,
downloaded on the user's confirmation, and installed on next restart.

**Consequences.**
- Losing the private key means no user can be updated again — back it up offline, outside the repo.
- Release channels: `stable` from tags `vX.Y.Z`, `beta` from `vX.Y.Z-beta.N`. The channel is a user setting, default `stable`.
- CI must build for every target platform; an unsigned or missing platform artifact breaks updates for those users.
- The app must keep working offline: an update check that fails is a silent no-op, never a blocking dialog.

---

## ADR-0011 — The server catalog is a remote manifest, versioned independently of the app

**Status:** accepted · 2026-12-08

**Context.** The user wants a catalog of ready-made MCP server entries that can be
refreshed without shipping a new app version.

**Decision.** The catalog is a set of JSON files published from the public GitHub repo
and served over HTTPS (GitHub Pages from `docs/`, or `raw.githubusercontent.com` as a
fallback). The app fetches an index with ETag/`If-None-Match`, caches it in the app
data dir, and falls back to the cache when offline. A small seed catalog ships inside
the app so a fresh install is useful without network access.

Users can add additional catalog sources by URL. Each source is listed with its origin
in the UI; entries always show which source they came from.

**Consequences.**
- Catalog updates are a repo commit, not a release.
- A catalog entry describes a command line to execute, which is a code-execution vector. Installing from the catalog always requires an explicit confirmation showing the exact command, args and env (see SECURITY.md). Third-party sources are marked untrusted.
- The catalog schema needs its own `schemaVersion` and a documented compatibility rule, so an older app ignores entries it cannot understand instead of failing.

---

## ADR-0012 — Catalog entries are parameterised templates that can be instantiated many times

**Status:** accepted · 2026-12-08

**Context.** The motivating case: one SAP-system template instantiated once per system
(dev, test, prod), each with its own host, client and credentials.

**Decision.** A catalog entry carries a `parameters` schema (typed fields with label,
description, default, validation, and a `secret` flag). Instantiating an entry renders
the command, args, env and headers from those parameters. Secret-flagged parameters go
straight into the secret store and are referenced, never written to `config.json`.
An instance records the template id and version it came from, so the UI can offer
"template updated, review changes".

**Consequences.**
- One template, N server instances with distinct aliases — the alias itself is a parameter with a sensible default.
- Template rendering must not permit arbitrary code; use strict placeholder substitution with explicit escaping, not a general-purpose template engine.
- Users can save a configured server back as a local template, and export it for the public catalog.

---

## ADR-0013 — Documentation is Markdown in the repo, published as a site and reused in-app

**Status:** accepted · 2026-12-08

**Decision.** All user-facing docs live as Markdown under `docs/content/` in this repo.
A Nuxt Content + Nuxt UI site builds from it and deploys to GitHub Pages on push to
`main`. The desktop app ships the same Markdown as bundled help, so help works offline,
and deep-links to the online version for anything newer.

**Consequences.**
- One source of truth for help text; no copy that drifts.
- Catalog entries can link to a docs page by slug, so a SAP template can point at a setup guide.
- The docs site and the catalog can be served from the same GitHub Pages deployment.

---

## Open questions

Tracked here until decided; do not silently resolve one in code.

- **OQ-1** Tray-only mode: should closing the window keep the hub running in the tray (needed, since Claude depends on it) and should the hub autostart on login? Leaning yes to both, with autostart as an opt-in on first run.
- **OQ-2** What happens to in-flight tool calls when a downstream server is disabled or restarted — cancel with an error, or drain with a timeout?
- **OQ-3** Whether to sign the catalog manifest (minisign) in addition to HTTPS, and whether third-party sources are allowed to carry templates at all in v1.
- **OQ-4** Whether the hub should support per-client server sets (Claude Code sees a different set than Claude Desktop) or one global set in v1. Leaning one global set.
