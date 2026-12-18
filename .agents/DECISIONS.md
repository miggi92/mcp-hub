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

**Status:** accepted · 2026-12-08 · amended by ADR-0063 (GitHub Copilot in VS Code), ADR-0064 (the GitHub Copilot app and CLI)

**Decision.** MVP targets Claude Code and Claude Desktop. No Claude-specific logic in
the core: everything client-specific (config file locations, install snippets) lives in
a `clients` module behind a trait, so Cursor and VS Code can be added later. VS Code
(GitHub Copilot) was added by ADR-0063.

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

**Status:** accepted · 2026-12-08 · amended by ADR-0054 (the help ships as data in the app's bundle)

**Decision.** All user-facing docs live as Markdown under `docs/content/` in this repo.
A Nuxt Content + Nuxt UI site builds from it and deploys to GitHub Pages on push to
`main`. The desktop app ships the same content as bundled help, so help works offline,
and deep-links to the online version for anything newer.

**Nuxt Content runs at build time only.** The app does *not* embed the Content runtime.
Content v3 resolves queries in the browser from a WASM SQLite database, which would
require `wasm-unsafe-eval` in the app's CSP and would add the WASM runtime plus a
database dump to a bundle whose small size is the point of ADR-0002. Instead a build
step renders the same Markdown to static HTML fragments plus a small JSON index, shipped
as Tauri resources.

**Consequences.**
- One source of truth for help text; no copy that drifts.
- The app keeps its strict CSP, and the help view is a few hundred KB rather than megabytes.
- Cost: a build script, and in-app search is a simple index lookup rather than Content's query API. Acceptable for a help view of a few dozen pages.
- The site and the app can render the same page differently; a visual check belongs in the release checklist.
- Catalog entries can link to a docs page by slug, so a SAP template can point at a setup guide.
- The docs site and the catalog can be served from the same GitHub Pages deployment.

---

## ADR-0014 — Every MCP call is recorded in a bounded, level-controlled call log

**Status:** accepted · 2026-12-08

**Context.** The user needs to see what was sent to an MCP server and what came back,
without the log growing without bound and without being forced to keep it on.

**Decision.** The hub records one `CallRecord` per request/response pair — not per raw
frame — in a bounded in-memory ring buffer, with a capture level that controls how much
of each call is kept:

| Level | Kept |
|---|---|
| `off` | nothing |
| `summary` | method, tool name, timing, status, payload sizes — no payload content. **Default.** |
| `full` | plus request arguments and response content, each truncated at a per-payload cap |
| `trace` | plus raw JSON-RPC frames including notifications, progress and pings |

The level is a global default with a per-server override, changeable at runtime without
a restart. The buffer is capped by entry count *and* total bytes, evicting oldest first;
pinned entries survive eviction. Persisting the call log to disk is a per-server opt-in,
off by default, with both a retention period and a size cap.

**Consequences.**
- "What did Claude send?" is answerable at `full`, at a known and bounded memory cost.
- The default keeps timing and errors visible while storing no payload content, so the hub is not silently a data store.
- Payloads can contain anything the user's systems hold. Redaction stays at capture time, and the disk option carries an explicit warning (SECURITY.md).
- A separate concern from the technical file log, which stays at `tracing` level and never contains payloads unless the opt-in is on.

---

## ADR-0015 — Tools can be executed manually from the hub

**Status:** accepted · 2026-12-08 · amended by ADR-0043 (schema check, saving, cancel)

**Context.** Verifying that a server answers a handshake says nothing about whether its
tools work. Testing currently requires driving Claude, which is slow and conflates two
sources of error.

**Decision.** The hub ships a tool runner: pick a tool, fill a form generated from its
`inputSchema` (or edit raw JSON), execute, see the result. The same exists for reading a
resource and getting a prompt. A manual call travels the **same path as a client call** —
through the aggregator, under the exposed name — so it tests real routing, not a
shortcut. It is recorded in the call log with `origin: manual`.

Arguments can be saved as named **saved calls** per server and re-run, which gives a
cheap regression check after a configuration or template change.

**Consequences.**
- A manual call really executes. It is not a dry run: a tool that writes, writes. The UI says so.
- MCP tool annotations (`readOnlyHint`, `destructiveHint`) are used to warn before running a non-read-only tool, but they come from an untrusted server and are a courtesy, not a safety control.
- The runner must handle a tool with no schema, a schema it cannot render, and a server that returns `isError` — all three are normal, not edge cases.

---

## ADR-0016 — Reachability is probed before anything authenticates

**Status:** accepted · 2026-12-08

**Context.** Several target systems are only reachable over VPN. A server started
without the VPN produces a connection error that looks like a failure, when the honest
answer is "not reachable from here right now". Worse, for a system behind a login it
wastes an authentication attempt.

**Decision.** Before a server is started or reconnected, the hub runs a **credential-free
reachability probe** against a declared target: a TCP connect, TLS handshake, or an
unauthenticated HTTP request that expects any response at all, including `401`. A `401`
proves reachability and is a success for this purpose.

If the probe fails, the server enters a new state **`Unreachable`**, distinct from
`Failed`. It is not started, no credential is read from the secret store, and no login is
attempted. The hub re-probes on an interval while in that state, so restoring the VPN
brings the server back by itself. Re-probing is safe precisely because no credential is
involved.

The probe target comes from the transport (host and port of the URL) or, for stdio
servers whose endpoint the hub cannot infer, from an explicit `reachability` block in the
server config, which a catalog template can supply.

**Consequences.**
- "VPN is off" is visible as such on the dashboard, instead of hiding behind a generic error.
- A server with no inferable and no declared probe target simply skips the probe; this is not a failure, and the UI says the probe is unavailable rather than implying a check happened.
- A reachable-but-broken service still fails at the next step; the probe narrows the cause, it does not replace error handling.

---

## ADR-0017 — Credentials are never retried automatically

**Status:** accepted · 2026-12-08 · amended by ADR-0061 (servers that share a secret share a login block)

**Context.** SAP and many other systems lock an account after a small number of failed
logins — often three. The restart policy of ADR-0001's supervisor would, with wrong or
expired credentials, retry up to `maxConsecutiveFailures` times and lock the account.
This is a way for the hub to cause real harm to the user outside itself.

**Decision.** Authentication failure and transport failure are different categories with
different policies:

| Failure | Policy |
|---|---|
| Reachability / transport / crash | exponential backoff, up to `maxConsecutiveFailures` |
| Authentication | **no automatic retry at all.** The server moves to `AuthBlocked` and stays there until the user acts. |

`maxAuthFailures` defaults to `1`. Only an explicit user action — editing the
credential, or "try again" — resumes. Restarting the hub does not reset the block; the
block is part of the server's state and is re-established from a persisted marker, so an
accidental restart loop cannot spend attempts either.

Because a stdio server's authentication failure may be indistinguishable from any other
startup failure, the hub applies a **conservative default**: a server that has
secret-backed credentials and fails during startup or handshake is retried **once** at
most, unless the failure was positively classified as a reachability or transport
problem. Templates may declare `authFailurePatterns` to classify more precisely.

**Consequences.**
- Under-retrying is chosen over the risk of locking an account. A user may occasionally have to press "try again" for a failure that would have resolved itself; that is the correct trade.
- The UI must make `AuthBlocked` obviously actionable, and must say *why* the hub stopped — "stopped after 1 failed attempt to protect the account from being locked".
- Detection is heuristic for arbitrary stdio servers. The docs state this plainly rather than implying a guarantee.
- The relevant counter is persisted (an exception to ADR-0008's "state is never persisted"), because its entire purpose is to survive a restart.

---

## ADR-0018 — The changelog is generated with changelogen from conventional commits

**Status:** accepted · 2026-12-08

**Context.** UPDATES.md originally called for a hand-maintained `CHANGELOG.md`. That
drifts: entries get forgotten in the pull request that should have added them, and the
release body then under-reports what shipped. Generating from conventional commits makes
the commit message the single place the information is written.

**Decision.** `changelogen` generates `CHANGELOG.md` from conventional commits. The
generated section for the tagged version becomes the GitHub Release body, and the same
content feeds the in-app release notes (ADR-0019).

`git-cliff` was the alternative and is a better fit on paper for a Rust-majority repo —
one binary, no Node. It loses on the fact that Node is already in the release path for
the Nuxt build, and that the maintainer has used both and prefers changelogen.

**Consequences.**
- Commit messages become user-visible output. A sloppy subject line ships.
- The repo's commit style puts a gitmoji after the type (`feat: :sparkles: …`). A dry run
  in M0 confirmed changelogen does **not** strip it, and that it already prints an emoji
  per section heading — so the subject's emoji arrives a second time, with the double
  space the shortcode leaves behind. `scripts/strip-gitmoji.mjs` removes a leading emoji
  from list items only; headings keep theirs. Commits stay gitmoji-styled, because that is
  pleasant in `git log` and costs nothing once the changelog is post-processed.
- `--hideAuthorEmail` keeps author addresses out of the output (ADR-0027). In this repo
  changelogen resolves the author to a GitHub handle anyway, so the flag changed nothing
  in the M0 dry run; it matters in the fallback case where an author cannot be resolved,
  which is exactly when it would otherwise leak.
- `chore(deps)` commits are filtered out, which matters because Renovate will produce
  many of them (ADR-0020).
- Version lives in three files — `package.json`, the workspace `Cargo.toml` and
  `tauri.conf.json`. changelogen bumps the first. A `scripts/sync-version` step
  propagates it to the other two, and CI fails the release if the three disagree.
- A generated changelog is developer-facing by nature. ADR-0019 addresses what users see.

---

## ADR-0019 — The app shows what changed after it updates

**Status:** accepted · 2026-12-08 · amended by ADR-0053 (highlights in `release-notes/`, compiled in), ADR-0062 (a notification for a new version)

**Context.** An auto-updating app that changes silently teaches users to ignore it. New
capabilities — the call log, the tool runner — are invisible unless something points at
them.

**Decision.** The app records the last version it ran as `lastSeenVersion`. When it
starts on a newer one, it offers a **What's new** panel covering every version crossed,
not just the newest, so skipping releases loses nothing.

Content comes from a build artifact generated from `CHANGELOG.md`:

- If a release section contains a hand-written `## Highlights` block, that is shown. This
  is the curated, user-facing text, written in the release pull request.
- Otherwise the `feat:` entries are shown.
- If neither exists, nothing is shown. The app does not dump `chore` and `refactor`
  entries at a user to prove something happened.

Highlight entries may carry a deep link into the app or into the bundled help, so
"call log" can open the call log.

**Consequences.**
- The panel is informational and dismissible. It is **never modal over startup**: the
  hub's MCP endpoints come up and serve Claude regardless of whether anyone has looked at
  it. An update notice must not be the reason a tool call fails.
- Reachable again later from Settings, so dismissing it is not destructive.
- A release with no user-visible change shows nothing, which is the honest outcome.
- `lastSeenVersion` goes in `state.json`; a fresh install sets it to the installed
  version so a first run does not open a changelog for software the user has not used.

---

## ADR-0020 — Dependency updates come through Renovate

**Status:** accepted · 2026-12-08

**Decision.** Renovate manages `Cargo.toml`, the frontend `package.json`, GitHub Actions
and the Rust toolchain, configured in `renovate.json` at the repo root.

Policy, shaped by what this project is:

- **`minimumReleaseAge`** before a version is proposed, so a freshly published malicious
  release is not pulled in minutes after it appears. This is a supply-chain control for an
  app that holds credentials, not a convenience setting.
- **`rmcp` is never grouped and never auto-merged.** ADR-0002 pins it deliberately; each
  bump is reviewed against the MCP revision it implements.
- **Tauri and its plugins move as one group**, because a partial bump breaks the build in
  confusing ways.
- **Auto-merge only where a green CI run is real evidence**: lockfile maintenance and
  GitHub Actions digest pins. Everything else is reviewed.
- Security advisories bypass the schedule.

**Consequences.**
- Renovate will produce a steady stream of `chore(deps)` commits; ADR-0018's changelog
  filters them so they do not drown the release notes.
- The config can land before the manifests exist; Renovate simply finds nothing to do
  until M0 creates them.

---

## ADR-0021 — Closing the window keeps the hub running; autostart is offered, not assumed

**Status:** accepted · 2026-12-08 · resolves OQ-1 · amended by ADR-0045, ADR-0062 (desktop notifications while the window is closed)

**Context.** Claude's MCP servers exist only while the hub runs. If closing the window
quit the process, closing it would silently break every connected client.

**Decision.** Closing the window hides it to the tray and the hub keeps serving. The
first time this happens, a one-off notice explains it, so nobody is left wondering where
the app went. A real **Quit** exists in the tray menu and in the window menu, and it
warns that Claude will lose its servers, naming how many are running.

Autostart on login is **not** enabled by default. It is offered once, after a client has
been successfully connected — the moment the user has demonstrated they actually want
this running. The offer is made once and never repeated; the setting stays in Settings.

**Consequences.**
- The first tool call after a reboot pays a cold start when autostart is off. The bridge
  can launch the hub on demand (ADR-0004), so this degrades latency, not correctness.
- An app that writes itself into autostart unasked is overstepping; asking at the moment
  of demonstrated intent is the honest version of the same convenience.
- Tray behaviour differs by platform. Where a tray is unavailable, closing the window
  must still not kill the hub — fall back to keeping the window minimised and say so.

---

## ADR-0022 — In-flight calls get a short grace period, then a real error

**Status:** accepted · 2026-12-08 · resolves OQ-2

**Context.** Disabling or restarting a server while a tool call is running forces a
choice between a responsive UI and not throwing away work.

**Decision.** It depends on who initiated the stop:

| Trigger | Behaviour |
|---|---|
| User disables, restarts or removes a server | Drain for `drainGraceMs` (default 5000), then cancel. The UI shows "waiting for N calls" with a button to cancel now. |
| Crash, transport failure, failed health check | Cancel immediately. There is nothing left to drain. |
| Hub shutdown | Drain with the same grace, then cancel, then exit. |

A cancelled call always returns a JSON-RPC error naming the server and the reason. It is
never dropped, never left hanging until the client's own timeout, and never answered with
an empty result.

**Consequences.**
- Disabling feels immediate in the common case and does not silently discard a call that
  was one second from finishing.
- Five seconds is a compromise: a two-minute SAP query will still be cancelled. That is
  correct — the user asked for the server to stop.
- Where the downstream server supports MCP cancellation, send it, so the work actually
  stops rather than continuing unobserved.

---

## ADR-0023 — The official catalog is signed; third-party sources stay untrusted

**Status:** accepted · 2026-12-08 · resolves OQ-3

**Decision.** The official catalog manifest carries a minisign signature alongside HTTPS,
produced by the same CI that signs releases, with its own key. The app verifies it and
refuses to load an official catalog whose signature does not match, falling back to the
cached copy.

Third-party catalog sources remain allowed — an internal company catalog of SAP templates
is exactly the use case — but are permanently marked untrusted, whether or not they are
signed, and their entries say so on the card, in the detail view and in the install
confirmation.

**Consequences.**
- A second signing key to manage. Less critical than the updater key (ADR-0010): if it is
  lost, a new public key ships with the next app release, whereas a lost updater key ends
  updates permanently. Back it up anyway.
- Signature verification does not change the execution rule: the confirmation showing the
  exact command is required from every source, signed or not. Signing protects against a
  compromised distribution path, not against a bad entry.
- Supporting a signature from a third-party source is deliberately out of scope; it would
  invite the idea that such a source can become trusted.

---

## ADR-0024 — One global server set in v1

**Status:** accepted · 2026-12-08 · resolves OQ-4

**Decision.** Every connected client sees the same set of servers. No per-client sets, no
profiles in v1.

**Consequences.**
- Simpler data model, routing and UI, and no per-client state to keep consistent.
- The real cost is tool-list bloat: with many servers, Claude Code is offered tools it
  will never use in a coding session, which measurably affects tool selection.
- The later shape is **named profiles**, with each client attachment selecting one — not a
  per-server client checkbox, which does not scale past a handful of servers. The config
  migration harness (ADR-0008) is what makes adding this later cheap.
- `capabilityFilter` on a server already allows trimming an over-broad server's tool list,
  which blunts the worst of the bloat without a profile concept.

---

## ADR-0025 — The HTTP endpoint is stable; the bridge path is not required to be

**Status:** accepted · 2026-12-08

**Context.** A review of the specs found a contradiction. ADR-0004 has Claude Code attach
over `http://127.0.0.1:<port>/mcp` with a bearer token, and the `clients` module writes
that URL and header into Claude Code's configuration. But ARCHITECTURE.md bound the
listener to an *ephemeral* port and SECURITY.md generated the token *per hub run*. Both
change on every restart, so the client's stored configuration would be stale the next
morning, every morning. The HTTP attach path as specified could not work.

**Decision.** Split the two credentials, because the two paths have genuinely different
needs:

| | Bridge (IPC) | HTTP endpoint |
|---|---|---|
| Address | named pipe / socket, fixed name | fixed port, default `7801`, configurable |
| Credential | per-run token from `runtime.json` | long-lived **client token**, stored in the secret store |
| Why | the bridge reads the descriptor at every start, so rotation is free | the client holds it in its own config and cannot re-read ours |

The client token is 256-bit, generated on first use, kept in the secret store, rotatable
from the UI, and shown only when the user asks to copy it. If the default port is taken,
the hub tries the next few, reports the port it actually bound, and the `clients` module
detects a stale entry and offers a one-click fix.

**Consequences.**
- The client token ends up in Claude Code's config file in plaintext. That is inherent to
  this attach path, which is a further reason ADR-0004 makes the bridge primary: the
  bridge needs no long-lived credential on disk outside the owner-only runtime descriptor.
- Scope of that token: it permits use of every configured tool, but it is not a path to
  any downstream credential. Rotating it is cheap and the UI says so.
- SECURITY.md §3's "per-run, never persisted" now describes the bridge token only.

---

## ADR-0026 — Only one hub instance runs at a time

**Status:** accepted · 2026-12-08

**Context.** Nothing prevented a second instance. Two hubs would both try to bind the
pipe and the port, both hold a registry built from the same `config.json`, and both write
it back — last writer wins, with the loser's changes silently gone.

**Decision.** Single instance, enforced twice over: Tauri's single-instance plugin for
the normal case, where a second launch focuses the existing window and exits; and the
bind of the IPC endpoint as the authoritative lock, because it is the thing that actually
must be exclusive.

On a failed bind the hub reads `runtime.json`, checks whether that pid is alive, and
either focuses the running instance and exits, or treats the descriptor as stale, removes
it and continues.

**Consequences.**
- A crashed hub leaves a stale descriptor; the pid check is what makes the next start
  recover without the user deleting a file.
- `runtime.json` is written after a successful bind, never before, so it cannot advertise
  an endpoint that does not exist.

---

## ADR-0027 — Changes land through pull requests, and no email address is ever published

**Status:** accepted · 2026-12-08

**Context.** Two requirements from the maintainer, both touching the generated changelog
of ADR-0018.

**Decision — pull requests.** Every change goes through a pull request, squash-merged.
The pull request title is the squashed commit subject, so it must be a valid conventional
commit subject: it is what changelogen reads and what ends up in the release notes. `main`
is protected against direct pushes.

**Decision — no email addresses.** Generated output never contains an email address.
Contributors are credited by GitHub handle, linked to their profile; never by address.
This covers `CHANGELOG.md`, the GitHub Release body, `whats-new.json` and the in-app
panel.

This is not cosmetic. Git author identities and `Co-Authored-By:` trailers carry real
addresses, including the maintainer's work address, and this repository is public. A
changelog generator that passes author metadata through would publish them, permanently
and in a form that is mirrored and indexed.

**Consequences.**
- Configure changelogen to credit by handle rather than author identity, and verify it on
  a dry run — do not assume a default is safe.
- CI fails the release if the generated changelog or release body matches an email
  pattern. A guard, because this is the kind of leak nobody notices until it is indexed.
- The spec commits made before this ADR went directly to `main`. From here the rule holds;
  the history is not rewritten for it.

---

## ADR-0028 — A failed downstream call reaches the client as a tool error

**Status:** accepted · 2026-12-08

**Context.** ARCHITECTURE.md §3.2 had a timeout or transport failure return a JSON-RPC
error naming the server and the cause. The M1 spike showed why that misses its own goal:
MCP clients render protocol-level errors opaquely. Claude shows something like "tool
result missing due to internal error", and the message naming the server never reaches
the user or the model. The MCP specification draws the same line: errors from *executing*
a tool belong in the result with `isError: true`; protocol errors are for requests that
are malformed or cannot be routed at all.

**Decision.** When the hub accepted a `tools/call` and routed it to a server, every
failure after that point — timeout, transport closed, the downstream process gone, or
a JSON-RPC error the downstream returned — comes back as a `CallToolResult` with
`isError: true`. Its text names the server alias and the cause, and keeps the original
message verbatim. A request the hub cannot route at all (unknown exposed name, malformed
params) stays a JSON-RPC error, as the specification wants.

**Consequences.**
- The honesty rule holds where it matters: the person reading Claude's answer sees which
  server failed and why, instead of a generic internal error.
- A downstream JSON-RPC error loses its numeric code on the wire to the client. The code
  is kept in the text and, from M2, in the call log, so nothing is lost for debugging.
- The hub still never fabricates a result: an error result is marked as one.

---

## ADR-0029 — The IPC endpoint is named after the user profile, and the bridge says hello

**Status:** accepted · 2026-12-08

**Context.** BACKEND.md named the pipe `\\.\pipe\mcp-hub.<user-sid-hash>`. Reading the
SID needs Win32 calls, which means `unsafe` code, and `hub-core` forbids it. The name's
job is only to keep two users on one machine apart — named pipes share one namespace
across sessions. Its security comes from elsewhere: the pipe's ACL and the token. The
hello frame that carries the token was mentioned but never specified.

**Decision.**
- **Name.** `\\.\pipe\mcp-hub.<h>` on Windows, where `<h>` is 16 hex characters of a
  stable FNV-1a hash of the user's `%LOCALAPPDATA%` path, lower-cased. That path contains
  the user name and is unique per profile. Elsewhere, `$XDG_RUNTIME_DIR/mcp-hub.sock`, or
  `mcp-hub.sock` in the app data dir when that variable is unset; mode `0600`.
- **Hello.** The first line the bridge sends is a JSON object, newline-terminated:
  `{"type":"hello","bridge":"<version>","token":"<64 hex chars>"}`. The hub reads at most
  1 KiB for it, within 5 seconds, and compares the token in constant time. Anything else —
  a mismatch, a timeout, malformed JSON, an oversized line — closes the connection without
  a reply. After a valid hello the stream is plain MCP stdio framing: newline-delimited
  JSON-RPC in both directions.
- The hub creates the pipe as the first instance and rejects remote clients.

**Consequences.**
- No `unsafe` code for a name. If two profiles ever hashed alike, the bind fails loudly —
  ADR-0026's single-instance check — rather than crossing users.
- Another user on the same machine could create a pipe of that name before the hub starts.
  The hub then fails to bind and says so; the bridge would hand that impostor only a
  per-run token that is useless to it. Documented in SECURITY.md, not engineered away in
  v1.
- The hello carries no capability negotiation. A version mismatch between bridge and hub
  shows up as a closed connection, and the bridge reports that in its error message.

---

## ADR-0030 — Windows npm shims are resolved, never run; other batch files are refused

**Status:** accepted · 2026-12-09 · resolves OQ-5 · amended 2026-12-09 (M2.2, below)

**Context.** Most published MCP servers start through `npx`. On Windows `npx` is
`npx.cmd`, and so is `npm`, `pnpm` installed through npm, and every MCP server installed
with `npm install -g`. Windows runs a batch file only through `cmd.exe`: `CreateProcess`
does it implicitly, so an argv-only spawn of `npx.cmd` still ends in a shell that parses
the arguments — and with templates, those arguments carry user-supplied hostnames, paths
and names. Rust's standard library escapes batch-file arguments since 1.77.2
(CVE-2024-24576), but that makes `cmd.exe` parsing *safer*, not absent, and the rule is
"no shells, ever".

These files are not hand-written. npm generates them with `cmd-shim`, in a fixed form
whose only variable part is the target. The current form, as found on a real install:

```bat
IF EXIST "%dp0%\node.exe" (
  SET "_prog=%dp0%\node.exe"
) ELSE (
  SET "_prog=node"
)
... & set PATHEXT=%PATHEXT:;.JS;=;% & "%_prog%"  "%dp0%\node_modules\npm\bin\npx-cli.js" %*
```

Everything a shim does can be done without it: pick `node.exe` next to the shim or from
`PATH`, drop `.JS` from `PATHEXT`, and run `node.exe <target.js> <args…>`. The other
launchers that matter — `uvx`, `uv`, `docker`, `python`, Volta's shims — are real `.exe`
files and need nothing.

**Decision.**
- **The hub resolves the program itself.** A command without a path separator is looked
  up in the child's `PATH`, directory by directory, trying the `PATHEXT` extensions in
  order — the lookup Windows users expect. (Rust's own lookup only appends `.exe`, so
  `npx` would not be found at all.) The current directory is never searched. The
  resolved absolute path is what runs, what is logged, and what the UI shows before
  first run (SECURITY.md §4).
- **An `.exe` runs as is.**
- **A `.cmd` or `.bat` is read, never executed.** If its whole content matches one of the
  known `cmd-shim` templates, with only the target path varying, the hub runs the target
  directly:
  - a script target as `node.exe <target> <args…>`, with `node.exe` taken from the
    shim's own directory if present and from `PATH` otherwise — exactly what the shim
    would have chosen — and with `.JS` removed from the child's `PATHEXT`, as the shim
    does;
  - an `.exe` target as `<target> <args…>`.
  The arguments are passed through unchanged. The target must exist, and it is what is
  shown and logged, together with the shim it came from.
- **Anything else is refused** before a process is created: a batch file that is not a
  recognised shim, a shim whose target is missing or whose interpreter is not `node`,
  `.ps1`, `.vbs`, `.js`, `.lnk`. The error names the file and says what to enter instead
  — the `.exe`, or `node.exe` with the script path.
- **Known templates are fixtures.** Each accepted template is checked in as a test
  fixture taken from a real install, and the matcher accepts nothing beyond them.
  Supporting a new template — pnpm's own shims, a future npm version — is a reviewed
  change with its fixture, never a loosened pattern.
- macOS and Linux are unaffected: `npx` there is a script with a shebang that the kernel
  executes, without a shell.

**Consequences.**
- "No shells, ever" keeps no exception: the hub never starts `cmd.exe`, and no argument
  the hub passes is parsed by it. What a server starts in turn is up to the server, and
  `npx` is the notable case: on Windows npm itself runs the package's bin through
  `cmd.exe`, escaping the arguments on its own. The hub cannot prevent that; a server
  installed with `npm install -g` and started through its own shim avoids it.
- `"command": "npx"` in a catalog template or `config.json` works on Windows unchanged,
  and so do servers installed with `npm install -g`.
- A batch file written by hand cannot be a server command. The user writes the program
  it would have called. That is a real restriction, and the error message carries it.
- The hub depends on the shape of npm's generated shims. A new template fails closed
  with a clear message rather than running something unvetted, and is fixed by adding a
  fixture.
- Reading a shim trusts it exactly as much as running it would have: it comes from the
  same `PATH`, and its resolved target is shown to the user like any other command.

**Amendment (2026-12-09, M2.2).** Collecting the fixtures turned up more than the one
template above; implementing the decision settled these details:
- **Node's bundled `npx.cmd` and `npm.cmd`.** The files in the Node.js install directory,
  which is where `npx` resolves on a fresh install, are not `cmd-shim` output. Before
  running the bundled `npx-cli.js`/`npm-cli.js` they run `node npm-prefix.js` to find
  npm's global prefix, and prefer the CLI script of a globally updated npm found there.
  The hub does the same without `cmd.exe`. It runs `node.exe npm-prefix.js` once, argv
  only, with the server's environment and working directory, and takes the last line
  printed, as `FOR /F` does, if it is an absolute path. It uses the global script if that
  exists, and the bundled one otherwise. The lookup is bounded at 10 s; on timeout the
  bundled script runs. These two files are accepted only verbatim.
- **Two `cmd-shim` generations for node scripts.** The current one trims `.JS` from
  `PATHEXT` on its last line; an older one trims it only when `node` comes from `PATH`.
  The hub follows each one's rule. Either way `node` is looked up with `.JS` already
  trimmed, as the shim does, and must be an `.exe`.
- **`cmd-shim` without an interpreter.** The target runs directly, and is accepted when
  it is an `.exe`. A target without an extension, as pnpm's standalone build installs,
  is refused: `CreateProcess` would not run it as written, and it is not a case decided
  here.
- **Resolution details the decision left open:**
  - A relative command path (`.\server.exe`, `bin/server`) is refused, and relative or
    empty `PATH` entries are skipped, since both would depend on the current directory.
  - A bare name is tried with each `PATHEXT` extension appended, in lower case, unless
    it already ends in one. So the extensionless `npx` shell script npm installs next
    to `npx.cmd` is never picked.
  - A path written out with an extension is taken as is. So `server.ps1` is refused by
    name, not reported missing.
  - The lookup uses the child's environment, so a `PATH` set in the server's own `env`
    counts.
- The fixtures are in `crates/hub-core/tests/fixtures/shims/`, the code in
  `hub-core::launch`.

---

## ADR-0031 — `lazy` servers start when the first client connects

**Status:** accepted · 2026-12-09

**Context.** `startPolicy: "lazy"` was described as "start on first use". A server that
has never run, however, has reported no tools. The client therefore never sees one of its
tools to use, and the tool list is not persisted (ADR-0008). Taken literally, a lazy
server would never start.

**Decision.**
- A `lazy` server is not started with the hub. It starts when the first client completes
  its MCP initialisation (`notifications/initialized`), over any transport. Protocol
  `2026-07-28` has no initialisation, so there the client's first request counts,
  `subscriptions/listen` included.
- From then on it runs for the rest of the hub run, like an `eager` one, and later
  clients find it running.
- It takes the same start path as any other server: the probe first once the probe
  exists (ADR-0016), and the same restart and failure rules.
- `manual` is unchanged: only an explicit action starts it.

**Consequences.**
- While no client is attached, a lazy server costs nothing: no process, no login.
- A client sees a lazy server's tools only once it is ready, and is told with
  `tools/list_changed` when they appear.
- A lazy server added to the configuration after a client connected starts at once.
- A call to a server that is not serving, lazy or not, is answered at once with a tool
  error that says why. It is never queued behind a start (ARCHITECTURE.md §3.2).

---

## ADR-0032 — The hub follows edits to `config.json` while it runs

**Status:** accepted · 2026-12-09

**Context.** Enabling, disabling, adding and removing servers must take effect without
restarting the hub or the client (ROADMAP.md M2). The UI that will make these changes
arrives in M4. Until then the only way to change a server is to edit `config.json`, and
a hub that reads the file only at start would need a restart for every edit.

**Decision.**
- The hub reads `config.json` once a second and compares the bytes with the last seen.
  When they differ, it loads the file and brings the running servers in line with it.
  There is no file-system notification API: the file is small, a read a second costs
  nothing, and polling behaves the same for every editor's way of saving and on every
  platform. It adds no dependency.
- **What a change does:**
  - A removed server is stopped, then forgotten.
  - A disabled server is stopped and shown as `Disabled`.
  - An added or enabled server starts if its `startPolicy` says so. A `lazy` one starts
    at once if a client has connected (ADR-0031).
  - A change to what runs restarts a running server: command, arguments, environment,
    working directory, alias, health, restart and the limits it starts with. It also
    resets the failure count, so a `Failed` server whose configuration was fixed starts
    again.
  - A change that only describes the server does not restart it: display name,
    description, tags, origin and timestamps. Neither does the call timeout, which is read
    on every call.
  - Stops drain in-flight calls first, as user-initiated stops do (ADR-0022).
- **A file that does not load changes nothing.** If it is invalid, or missing, the
  servers keep running as last configured. `hub_status` shows why, and the next good
  save is applied. A missing file is not "no servers": an editor that deletes before it
  writes must not stop everything for a moment.
- **Settings** in the file are read when the hub starts. A changed setting is logged as
  taking effect at the next start.
- When the UI arrives, it saves through the same store, and the same comparison applies
  its changes. A save that changes nothing in effect starts and stops nothing.

**Consequences.**
- An edit reaches the running hub within about a second, and connected clients within
  `list_changed`'s debounce after that.
- The hub never writes `config.json` in response to reading it. Following the file
  cannot loop.
- A half-written file seen mid-save is reported for at most a second and then
  superseded. Nothing is stopped because of it.

---

## ADR-0033 — Resources and prompts go through the hub like tools

**Status:** accepted · 2026-12-09

**Context.** ADR-0007 names how resources and prompts are republished, but not where a
resource URI appears besides a listing, how a read is routed back, or what a failed read
returns. A URI is not only listed: a tool result can carry a `resource_link` or an
embedded resource, and so can a prompt message. A client that is handed a server's own
URI there asks the hub to read it, and the hub cannot tell which server it came from.

**Decision.**
- **Every URI a server hands out is rewritten** to `mcphub://{alias}/{original-uri}`:
  in `resources/list`, in `resources/templates/list` (the template is prefixed the same
  way, which keeps it a valid RFC 6570 template), in the `contents` of `resources/read`,
  and in `resource_link` and embedded-resource blocks of tool results and prompt
  messages. Structured content and `_meta` are opaque and left alone.
- **A read is routed by the URI itself**: the hub strips `mcphub://`, takes everything up
  to the next `/` as the alias, and forwards the rest unchanged. An alias cannot contain
  `/`, so the split is unambiguous. This is the one place the hub derives an original
  from an exposed name instead of looking it up (DATA-MODEL.md §5): a template expands to
  URIs that no listing contains, so there is nothing to look up. A URI that does not start
  with `mcphub://` or names no known server is "resource not found" (`-32002`).
- **Prompts** are `{alias}_{promptName}` and routed through the session's name map, like
  tools. Their names pass the same character check as tool names (SECURITY.md §5): a
  name outside it is not republished. Resource *names* are not prefixed: they are labels,
  not identifiers, and the URI already carries the alias.
- **Listing.** The hub lists resources, templates and prompts only from a server that
  declares the capability. A server that declares resources but answers
  `resources/templates/list` with "method not found" has no templates; the same holds
  for every list but tools. Any other failure to list fails the start, as it does for
  tools.
- **Errors.** `resources/read` and `prompts/get` have no error result to put a message
  in, so ADR-0028 does not apply. A failure after routing is a JSON-RPC error whose
  message starts with `[alias]`; a downstream error keeps its code and its message
  verbatim behind that prefix. A server that is not serving is answered at once, with the
  same wording a tool call gets.
- **`list_changed`** works for all three kinds as it does for tools (BACKEND.md §2
  `aggregator`): per kind, debounced, sent only when that kind's exposed list changed.
- **Resource subscriptions are not offered.** The hub does not declare `subscribe` and
  does not forward `resources/subscribe` or `notifications/resources/updated`. Clients
  read again when they need fresh content. Revisit when a server the hub carries needs
  push updates to be useful.

**Consequences.**
- A client can read every resource a server points it to, wherever the pointer appeared.
- A server's own `mcphub://` URIs, for example from another hub, nest:
  `mcphub://a/mcphub://b/x` reaches server `a` as `mcphub://b/x`.
- A downstream that only sends `notifications/resources/updated` is quiet through the
  hub until subscriptions are added.

---

## ADR-0034 — The login budget before the secret store and the UI exist

**Status:** accepted · 2026-12-09 · amends ADR-0016 and ADR-0017 · amended by ADR-0061 (a new account user or password lifts the blocks of every server that uses it)

**Context.** ADR-0017 protects accounts by never retrying a login automatically, and
ADR-0016 probes before anything authenticates. Both were written against a hub with a
secret store, catalog templates and a UI. M2 has none of them, yet it is what gets used
day to day after M2: passwords sit in `config.json` as literal values, nothing tells
the hub what a login failure looks like, and there is no "try again" button. Several
parts of ADR-0017 had no answer for that situation.

**Decision.**
- **A server has credentials** when any value is set in its environment, literal or a
  secret reference, and for a remote server when it has a header or an `auth` block.
  Literal values count because before M3 that is where a password is. A harmless variable
  such as `LOG_LEVEL` makes a server count as well: under-retrying is the side to err on
  (ADR-0017).
- **What a login failure looks like** is declared per server in `auth.failurePatterns`:
  regular expressions matched against the failure's message and the stderr lines of the
  run that failed. A catalog template supplies them; in `config.json` they can be written
  by hand. `auth.lockoutAfterAttempts` records what the target system tolerates and is
  shown, not enforced: the hub stays below it anyway.
- **Classification by stage.**
  - Before the process ran — program resolution, spawning, the working directory — no
    credential was used: a transport failure.
  - During startup — the process exits, the handshake fails or times out, listing fails
    — a pattern match is an authentication failure; otherwise the failure is unknown.
  - After the server was ready — it crashes or stops answering health checks — a pattern
    match is an authentication failure; otherwise it is a transport failure.
- **The budget.** An authentication failure blocks at once. An unknown failure of a server
  with credentials counts as a possible login failure; the server is blocked once that
  count exceeds `restart.maxAuthFailures` (default `1`: one retry, two attempts in all;
  `0`: no retry). An unknown failure of a server without credentials is a transport
  failure. A successful start sets the count back to zero. The count and the block are
  kept in `state.json`, so a hub restart neither resets nor spends them.
- **Leaving `AuthBlocked`** before the UI exists: a change to the server's transport in
  `config.json` — command, arguments, environment, working directory, and for a remote
  server URL, headers and auth — counts as editing the credential. It clears the block
  and the count, and the server starts as its policy says. Enabling, a hub restart,
  `hub_reconnect` and a client calling the server do not. `hub_reconnect` refuses a
  blocked server and says what to do; the model must not be able to spend a login.
- **`state.json`** holds `schemaVersion` and, per server id, `failures`, `blockedSince` and
  the `reason` the server was blocked for. It is written atomically like `config.json`,
  keeps unknown keys, and drops the entry of a server that is removed from the
  configuration. If the file exists but cannot be read, the hub does not overwrite it,
  and every server with credentials starts `AuthBlocked`, saying so: a lost record of
  earlier failures must not turn into fresh attempts.
- **The probe kinds** (ADR-0016) without new trust:
  - `tcp` connects.
  - `tls` connects and completes a TLS handshake without checking the certificate. The
    probe sends nothing and trusts nothing it receives, and a certificate the hub would
    reject still proves the host is reachable. A peer that answers with something other
    than TLS fails the probe.
  - `http` sends one `HEAD` request for `probe.url`, over TLS for `https`, with no
    credentials, cookies or redirects. Any HTTP status line is success, `401` and `403`
    included.
  - A configuration that cannot run in this build fails before it is probed: the probe
    answers "is it reachable", not "can it start".
  - Inferring the target from a remote transport's URL arrives with remote servers (M2.7).

**Consequences.**
- A wrong password typed into `config.json` costs one login, or two when the hub cannot
  tell, and stays that way across hub restarts: the M2 done-check holds without the
  secret store.
- A server that fails at startup for an unrelated reason and has environment values may
  end up `AuthBlocked` after two attempts. Its status says that the hub could not tell
  whether the failure was a login, and the fix is the same edit that fixes the cause.
- Detection stays heuristic. A pattern that is too narrow leaves failures unknown, where
  the conservative budget still applies.

---

## ADR-0035 — Remote servers before the secret store

**Status:** accepted · 2026-12-09 · amends ADR-0016, ADR-0017 and ADR-0034 · amended by ADR-0055 (OAuth runs; a refused OAuth server goes `NeedsAuth`)

**Context.** M2 step 7 lets the hub connect to MCP servers over streamable HTTP. The
secret store arrives with M3 and OAuth with M6, so for now a remote server can only
authenticate with a header written into `config.json`. A remote server also differs
from a stdio one in what the hub can know: HTTP says plainly when a login was refused,
there is no process and no stderr, and the configured headers go over the network on
every request.

**Decision.**
- **The transport.** The transport is rmcp's streamable HTTP client over `reqwest`.
  - TLS is rustls with the `ring` provider, as for the probes. Certificates are checked
    against the operating system's trust store (`rustls-platform-verifier`), so a
    company CA or a TLS-inspecting proxy that IT has rolled out works. There is no option
    to skip certificate checks.
  - The system proxy settings apply.
  - ring is deprecated in rustls for lacking post-quantum key exchange. That protects
    recorded traffic against a future quantum computer. aws-lc-rs would close the gap
    but needs cmake and NASM to build on Windows. This is revisited when ring gains it,
    or when the build can carry aws-lc-rs.
- **Headers.**
  - A header may hold a literal value, including a credential such as `Authorization`,
    until the secret store exists. Every header counts as a credential for the login
    budget (ADR-0034).
  - The hub logs and shows header names, never values, and marks the values sensitive
    in the HTTP client.
  - Headers the transport sets itself are refused at validation: `Accept`,
    `Content-Type`, `Content-Length`, `Host`, `Connection`, `Transfer-Encoding`,
    `Mcp-Session-Id`, `MCP-Protocol-Version`, `Last-Event-Id`, `Mcp-Method`,
    `Mcp-Name` and `Mcp-Param-*`.
  - `auth.kind` `bearer` and `oauth` validate but cannot run yet. They fail once, saying
    so, like a secret reference in a stdio server's environment.
- **Plain `http://`** is accepted only for `localhost`, `*.localhost`, `127.0.0.0/8` and
  `::1`, where the headers never leave the machine. Any other host needs `https://`.
  Validation reports a violation at the URL.
- **Redirects** are followed only within the origin first requested, at most five, so a
  server cannot send its headers on to another host. A redirect elsewhere fails the
  connection and says where it pointed.
- **Legacy SSE.** `type: "sse"` stays loadable, but rmcp 3.12 has no client for it. Such
  a server fails once and says to switch to `http` if the server speaks streamable HTTP.
- **Classification** (amends ADR-0034's stages for remote servers):
  - No connection was made (DNS, refused, TLS) → transport failure. Nothing was sent.
  - HTTP `401` or `403` → authentication failure, with or without a `WWW-Authenticate`
    challenge. No pattern is needed: the server blocks at once.
  - Any other HTTP error (5xx, 429, 404, a refused redirect) → transport failure,
    unless a pattern in `auth.failurePatterns` matches.
  - Anything else during startup, such as a JSON-RPC error answering `initialize`, is
    unknown, and the budget applies as for stdio.
  - A server with no header that gets a `401` is blocked all the same. Its reason says it
    wants a login that is not configured, since retrying cannot help. With OAuth (M6) this
    becomes `NeedsAuth`.
- **The probe target is inferred** from the transport's URL when the server has no
  `reachability.probe` block (ADR-0016). The probe is one bare `HEAD` for that URL
  without its query: no headers, so no credential. `probe.kind: "none"` turns it off.
- **What the server says** in an error, which may be an error page, is cut to 1 KiB,
  reduced to one line without control characters, and named with the URL less its user
  info, query and fragment.

**Consequences.**
- A remote server with a wrong key in its header costs exactly one request carrying that
  key, across hub restarts (ADR-0017), without any pattern configured.
- Until M3, a token for a remote server sits in `config.json` as plain text, as stdio
  passwords already do (A6 in SECURITY.md is not met until then).
- A service that redirects its MCP endpoint to another host has to be configured with
  the final URL.

---

## ADR-0036 — The call log before its screen

**Status:** accepted · 2026-12-10 · amends ADR-0014 · amended by ADR-0042 (frames, persistence)

**Context.** M2 step 8 builds the call log of ADR-0014. Its screen, the tool runner
and the inspector arrive with M4, and redaction arrives with the secret store in M3. A
log of everything would be swamped by the hub's own health checks: a ping every 30
seconds fills 500 entries in about four hours. BACKEND.md §8.2 also asks for two things
that pull against each other: payload sizes at `summary`, and no serialising of payload
bytes below `full`.

**Decision.**
- **What is recorded.** Calls a client makes — `tools/call`, `resources/read`,
  `prompts/get` — are recorded from `summary` up. The hub's own requests to a server are
  recorded only at `trace`, with `origin: hub`: `initialize` as one record, each list,
  and each health check. A call that never reaches a server is not recorded: an unknown
  name, or a server that is not serving.
- **Frames.** `trace` holds everything `full` holds plus the hub's own requests. Raw
  JSON-RPC frames need a tap on the transport that matches frames to calls by id, and
  arrive with the inspector in M4. Until then `frames` is always empty.
- **Sizes at `summary`.** The size is measured by serialising into a counter that keeps
  nothing. No copy of the payload exists at any time. That meets the point of the rule,
  that the log holds no content below `full`, at a cost linear in the payload and with
  no allocation for it.
- **Cut payloads.** A payload over `maxPayloadBytes` is kept as the start of its JSON
  text, as a string, with `truncatedBytes` saying how much is missing. A cut payload is
  never shown as complete JSON.
- **Bounds.**
  - Entry and byte caps count unpinned records. Pinned ones are capped by
    `maxPinnedPerServer` alone.
  - A record's size is an estimate: the payload bytes kept plus its strings plus a fixed
    overhead.
  - Clearing removes unpinned records and leaves pinned ones.
  - Records outlive their server, under the alias they were made with.
- **Changes apply at once.** A server's `callLog.captureLevel` takes effect with the next
  call without restarting the server. A change to `settings.callLog` also applies while
  the hub runs, and the caps evict at once what no longer fits.
- **Persistence** waits for M4, where switching it on comes with the warning SECURITY.md
  §9 asks for. Until then `callLog.persistToDisk` is loaded and kept. If it is set, the
  hub logs that nothing is written to disk.
- **Seeing it before M4.** The development hub prints one line per finished call: server,
  target, outcome, duration and sizes, never content. The core offers list, get, pin,
  clear, usage, level changes and a live feed for the UI to come.
- **Redaction** is M3 (ROADMAP.md). Until then `redactions` is always 0. At `full`, a
  payload holds whatever the server sent, a credential included.
- **`CallId`** is a ULID without a prefix, monotonic within one hub run.

**Consequences.**
- The default log answers "what did Claude call, how long did it take, what failed"
  without holding any content, and is not drowned by health checks.
- Turning a server up to `full` or `trace` is a hand edit of `config.json` until M4, which
  keeps it a deliberate step.
- Diagnosing the hub's own traffic needs `trace` on that server.

---

## ADR-0037 — What the first dogfooding run changed in the bridge

**Status:** accepted · 2026-12-10 · amends ADR-0004 and ADR-0029

**Context.** The first run of the development hub with real servers found two faults in
the bridge.
- **The bridge outlived its client on Windows.** An MCP client ends a stdio server by
  closing its stdin and waiting for it to exit. The bridge passed that end on with a
  half-close. A named pipe has none, so the hub never saw the end and kept the session
  open. The bridge in turn waited for the hub until the client killed it.
- **A stale descriptor was misread.** A development hub started from a shell inside the
  Claude desktop app is a packaged (MSIX) process. Windows keeps what such a process
  writes under `%LOCALAPPDATA%` in a private copy, which only processes of that app see.
  When that hub did not shut down cleanly, its descriptor stayed behind in the private
  copy. It hid the real descriptor of every later hub from every bridge the app started.
  The hub refused the old token without a word, as ADR-0029 wants. The bridge then said
  "restart the hub", which cannot help.

**Decision.**
- **Hang up after the client.** When stdin ends, the bridge passes the end on where the
  transport can (a Unix socket). It then gives the hub up to 2 seconds to finish what it
  is still sending, and closes the connection. Closing it is how the hub learns, on every
  platform, that the session is over. A client that closed stdin expects no answer
  (MCP lifecycle, "Shutdown"), so nothing it waits for is cut off.
- **Say which file and why.** A refused hello now names:
  - the descriptor's path;
  - the pid and version of the hub that wrote it, and how long ago;
  - both causes: a hub that has since stopped, or a copy the packaged app keeps for itself.
- **No reply to a refused hello.** The hub still sends none (ADR-0029). Its log says the
  token came from another hub run.
- **Development.** Run the development hub in a terminal outside the Claude desktop app.
  The packaged app's sandbox is not the hub's problem to engineer around; the shipped
  hub is a Tauri app of its own and is not affected.

**Consequences.**
- A bridge exits within about 2 seconds of its client closing stdin, and the hub ends
  that session at the same time.
- A stale or hidden descriptor names itself, so the fix is a file to delete, not a hunt.
- Neither change touches the wire contract between bridge and hub.

---

## ADR-0038 — Logins a running server makes

**Status:** accepted · 2026-12-10 · resolves OQ-6 · amends ADR-0034

**Context.** ADR-0017 and ADR-0034 guard the logins a server makes while it starts. The
first dogfooding run used the SAP servers of `marianfoo/sap-mcp-servers`. They log in only
when a tool is first called, through a headless browser. After a wrong password the SAP
sign-in page stays where it is. The server then waits up to 120 seconds for MFA or a
redirect, and only then reports that no session came of it. The hub's call timeout is
also 120 seconds by default, so the call has ended by the time the server says what
happened. The server stays `Ready` throughout, the login budget never sees the failure,
and every further call by the model spends another attempt on the same account.

**Decision.**
- **What is watched.** While a server runs, the hub matches its `auth.failurePatterns`
  against two things:
  - every line the server writes to stderr during that run, including lines written
    after the call that caused them has ended;
  - the error text of each call to it: the text content of a tool result with
    `isError: true`, and the message of a JSON-RPC error. This covers a remote server,
    which has no stderr.
- **What a match does.** A match is a failed login, and the server is not given another
  chance.
  - The attempt is counted in `state.json`, and the server is blocked there before
    anything else happens.
  - The hub stops the process at once, without waiting for calls in flight, so the
    server cannot try again by itself.
  - The server becomes `AuthBlocked`. The reason names where the match came from and the
    matching line.
  - Leaving the block works as in ADR-0034: only a change to the server's transport in
    `config.json` lifts it.
- **Without patterns** the hub cannot recognise a failed login after the start. For a
  server that has credentials but no `auth.failurePatterns`, the hub warns once per start,
  and `hub_describe_server` says that its logins during calls are not guarded. Treating
  unknown call errors as possible logins is not an option: tool errors are ordinary, and
  the hub would block working servers.
- **Patterns must name a submitted login**, not a missing prerequisite. For the SAP
  servers, a missing browser or an unset password is not a login attempt. A message that
  only follows a submitted password is.

**Consequences.**
- A wrong password for a server that logs in on demand costs one attempt, and stays one
  across hub restarts. This now holds whether the server logs in while starting or while
  running.
- The check runs on text the hub already handles: stderr lines are capped where they are
  read, and patterns are linear-time regular expressions (BACKEND.md §2).
- A server that prints a matching line for another reason is blocked by mistake. The fix
  is a narrower pattern. Erring on the side of blocking is ADR-0017's choice.
- Calls that are in flight when the server is stopped fail with a closed transport.
- How long a call may take is separate. A server whose login can wait for MFA needs a
  `limits.callTimeoutMs` longer than that wait, or the client sees a timeout before the
  login has finished.

---

## ADR-0039 — The secret store before the UI

**Status:** accepted · 2026-12-10 · amends ADR-0005, ADR-0034, ADR-0035 · amended by ADR-0055 (long values in parts), ADR-0061 (account secrets, `account/<accountId>/password`)

**Context.** M3 builds the secret store of ADR-0005. Some things ADR-0005 and BACKEND.md
§6 leave open have to be settled now:
- how a secret gets into the store before the UI exists, which arrives with M4;
- how a locked file vault is unlocked without that UI;
- which values are redacted at capture;
- what the `keyring` crate's version 4 means for the keychain backend.

The first dogfooding run makes the first question practical. The SAP servers read a
user name and password from a `.env` file that the hub never sees.

**Decision.**
- **The keychain backend uses `keyring-core` with one native store per platform:**
  Windows Credential Manager, macOS Keychain, and Secret Service on Linux. keyring 4 asks
  applications to link these directly instead of the `keyring` crate. Each secret is one
  entry, with service `de.miggi92.mcp-hub` and the `SecretRef` as the user name. On
  Windows the entry's target name is `de.miggi92.mcp-hub:<ref>`, and it is stored for
  this computer only (`CRED_PERSIST_LOCAL_MACHINE`), so a secret does not travel with a
  roaming profile.
- **The keychain backend keeps an index.** The native stores offer no common way to
  enumerate entries, so `secrets.index.json` in the config directory lists the
  references the hub has stored. It holds references only, never values, and is written
  atomically. `list` reads it. A reference in the index whose entry has gone, for example
  because it was deleted in the Credential Manager, reads as "not set".
- **One test touches the real keychain.** Every other test uses `MemoryStore`.
  `tests/keychain.rs` sets, lists, reads and removes one entry in the OS store, under the
  separate service `de.miggi92.mcp-hub.test`, and removes what it wrote. It runs only
  when `MCP_HUB_KEYCHAIN_TEST` is set, or on CI outside Linux, where runners have no
  Secret Service daemon. A user's own entries are never read.
- **When secrets are resolved.** Each `kind: secret` value is resolved when its server
  starts:
  - in `env`, in `headers`, and the bearer `tokenRef`, which becomes
    `Authorization: Bearer <token>`;
  - on a blocking thread, because native stores may block;
  - the values are dropped once the process is spawned or the connection is built.

  A secret that is not set, or a store that cannot be reached, makes the server `Failed`
  before anything runs. The message names the reference and how to set it. No login is
  counted, because no credential was used. A locked file vault makes the server
  `NeedsUnlock` instead (ARCHITECTURE.md §3.1).
- **Until the UI exists, secrets are entered with `mcp-hub-secrets`.** It is a
  command-line program next to the hub and never part of the MCP surface: no hub tool
  takes or returns a secret value, so none reaches a model. It can:
  - `set <alias> <NAME>`: reads the value from a hidden terminal prompt, never from the
    command line, stores it, and points the server's `env` entry at it;
  - `import <alias> <file>`: moves every entry of a `.env` file into the store and
    rewrites the server's `env` to references. Deleting the file is left to the user, and
    the program says so;
  - `list [<alias>]`: references and whether each is set, never values;
  - `remove <alias> <NAME>`;
  - `migrate <keychain|fileVault>`.

  It writes `config.json` the way the hub does, so a running hub follows the change
  (ADR-0032).

  How the commands behave:
  - `NAME` is an `env` entry for a process and a header for a remote server. Its value
    is stored under `<serverId>/<NAME>`.
  - Every name and value is checked before anything is written, and the store is
    written before `config.json`, so the file never refers to a value that is not
    there. An empty value is refused.
  - Giving a reference a new value raises the optional `revision` of its entry
    (DATA-MODEL.md §3.2). The entry changes, so the hub restarts the server with the
    value and lifts a login block, as editing a literal does (ADR-0034). Without it, a
    password fixed after a lockout would leave the server blocked.
  - `.env` files follow the common format: `#` comments, `export `, and single, double
    or no quotes. Nothing is expanded. A name set twice is an error, and an error
    names the line, never its content.
  - `remove` is the reverse of `set`: the entry leaves the server and the value leaves
    the store. A literal is not touched.
  - `migrate` switches `secretBackend` only after every secret has moved. A running
    hub keeps the backend it started with, so the program asks for a restart.
  - It lives in its own crate, `hub-secrets`, and holds prompts and printing only. What
    it does is `hub_core::secrets_admin`, which is tested without a terminal.
- **The file vault is complete in M3.** `FileVaultStore`, the `NeedsUnlock` state and
  migration between backends all land now. The core offers `unlock(password)`, which the
  UI will call. Until then the development hub asks for the master password on its own
  terminal when it starts with the file vault selected and a terminal attached. A wrong
  password leaves the vault locked and can be tried again; Argon2id makes each guess
  slow.
- **The vault file.** `secrets.vault` sits next to `config.json`, like the keychain's
  index, so a portable setup moves as one directory. Its format is in DATA-MODEL.md
  §1.1:
  - Argon2id with 64 MiB, 3 passes and 4 lanes (RFC 9106's second recommendation)
    derives the key for a new vault. The parameters and the salt sit in the file's
    header. A header that asks for more than 1 GiB, 16 passes or 16 lanes is refused.
  - A sealed check value tells a wrong password from a damaged file.
  - Each entry is sealed with AES-256-GCM under a fresh nonce, with its reference as
    associated data, so an entry moved to another reference does not open.
  - References are stored in the clear, like the keychain's index: listing works while
    the vault is locked, and a reference is safe to show.
  - The file is read again for every operation, so a change `mcp-hub-secrets` makes is
    seen by a running hub at once.
- **Waiting for the vault.** While the vault is locked, a server that needs a secret
  waits in `NeedsUnlock`, without probing, starting or counting anything, and starts
  once the vault is unlocked. A server that needs no secret does not wait. A running
  server keeps running when the vault is locked again; its next start waits.
- **Migration** moves one secret at a time: it writes the value to the target, reads it
  back and compares it, and only then removes it from the source. It stops at the
  first failure and reports what moved; the rest stays in the source. A value the
  target already holds under the same reference is replaced, because the source is the
  backend in use. Switching `secretBackend` in `config.json` is left to whoever
  migrated: `mcp-hub-secrets migrate` does both.
- **Redaction at capture covers more than stored secrets.** Before any text reaches the
  stderr buffer, the logs or the call log, these values are replaced with `[redacted]`:
  - every secret value resolved for that server's run;
  - every literal `env` or header value that looks like a credential: an `env` name
    containing `PASSWORD`, `PASSWD`, `TOKEN`, `SECRET`, `KEY`, `CREDENTIAL` or `AUTH` (in
    any case), or one of the headers `Authorization`, `Cookie` and `X-Api-Key`.

  Values shorter than four characters are not redacted, since replacing them would
  mangle ordinary output. The loader warns about each literal that looks like a
  credential and suggests moving it into the store.

**Consequences.**
- A secret never has to sit in `config.json`, and the SAP credentials can move out of
  their `.env` with one command.
- Credentials entered before the UI go through a terminal the user controls, not
  through Claude.
- A secret passed to a server through `env` can still be read by that server, by
  anything it starts, and by tools that can read another process's environment. That is
  how stdio servers receive credentials, and it is the reason ADR-0005 keeps secrets off
  the command line.
- The index can drift from the native store if entries are changed outside the hub.
  Such entries read as "not set" rather than failing.
- Redaction cannot catch a value the server transforms first, for example by
  base64-encoding it, nor a secret the hub never knew, such as one read from a server's
  own `.env`.
- Redaction covers what the hub keeps, not what it forwards: a client still receives a
  server's answer as the server sent it. To mask, the hub holds each value, zeroized on
  drop, for as long as the server's run lasts.

---

## ADR-0040 — The app runs the hub, and the WebView's types come from ts-rs

**Status:** accepted · 2026-12-11 · settles the generator FRONTEND.md §3 left open · amended 2026-12-11 (M4.2, below)

**Context.** Until M4 only a development example started the hub, with its own copy of
the startup sequence. The app now has to run the same hub, and the two must not drift.
FRONTEND.md §3 required the command DTOs' TypeScript types to be generated, but left
the generator open: `ts-rs`, or `schemars` → JSON Schema → TypeScript.

**Decision.**
- `hub_core::host` is the hub as one running thing: it loads `config.json`, opens the
  secret store, binds the endpoint, publishes the descriptor, starts the servers and
  serves the bridges, and shuts all of it down again. The app and the development hub
  both start it; neither repeats the sequence.
- The app starts the hub when it starts. A hub that cannot start, for example because
  another one holds the endpoint, leaves the app open, saying why in the status bar.
  The hub stops on Quit and on every other way the process ends.
- DTOs live in the shell (`src-tauri`) and derive `ts_rs::TS`. `cargo test` writes the
  TypeScript types to `app/app/types/generated`, where the frontend imports them. They
  are committed, and CI fails when the committed ones differ from what the Rust types
  produce.
- The status bar reads `hub_runtime_info` once and then follows a `hub:status` event,
  sent whenever a server changes state or the vault locks or unlocks.

**Consequences.**
- One Rust derive per DTO and no build step on the JavaScript side. Generated files show
  up in reviews, so a change to the wire contract is visible as one.
- `schemars` stays for the JSON Schemas of `config.json` and the catalog (BACKEND.md §1),
  which are a different contract with a different reader.
- The quit warning and the one-off tray notice are native dialogs raised from Rust. The
  WebView gets no dialog permission.
- Until an icon set ships with the app, the UI uses no icons: fetching them at run time
  is what the CSP forbids. The status label carries the meaning on its own.

**Amendment (M4.2).** The icon set ships now. `@iconify-json/lucide` is bundled at build
time, and the icon module's provider is `none`, so an icon missing from the bundle shows
as nothing rather than as a request. Icons stay an addition to a label, never a
replacement for one (FRONTEND.md §6).

---

## Open questions

- **OQ-7 — JSON Schemas for config and catalog.** DATA-MODEL.md and DOCS.md planned
  them, ADR-0040 chose ts-rs for the WebView's types, and none exist. A schema would
  let editors check `config.json` and catalog entries, and generate the catalog schema
  page. Settled by deciding whether `schemars` is worth the dependency for that.
- **OQ-9 — A link that opens the app at a catalog entry.** ADR-0067 wants
  `hub_search_catalog` to hand Claude a link such as `mcp-hub://catalog/<source>/<id>`
  that opens the entry in the app. That needs a URL scheme registered with the
  operating system (the Tauri deep-link plugin), and any program on the machine can
  then open such a link. Settled by an ADR on the scheme, what a link may do (open a
  screen, never install or change anything) and how a link with an unknown or hostile
  path is handled.
OQ-6 was resolved by ADR-0038, OQ-8 (`mcp-hub-secrets` not in the installers) by
ADR-0065.

Tracked here until decided; do not silently resolve one in code. When something genuinely
cannot be decided yet, add it here with what would settle it — not as a vague note.

---

## ADR-0041 — Adding and editing servers in the app

**Status:** accepted · 2026-12-11 · drops `servers_test(draft)` from BACKEND.md §3

**Context.** BACKEND.md §3 listed `servers_test(draft)`: start a server from the form
before it is saved, to show whether it works. A test start is a login with whatever
credential the draft holds, made outside the server's login budget (ADR-0017), which
exists because a target system such as SAP locks the account after a few failed
attempts. Two further questions came with M4.3: what happens after the secret backend
changes, since the hub opens its store only at start; and where importing a pasted
`mcpServers` block belongs.

**Decision.**
- No test start. The form checks the draft against the rules as the person types, without
  saving; saving applies it at once, and the server starts under its login budget like
  any start. Its detail page shows the handshake or the failure (ARCHITECTURE.md §3.4,
  step 4).
- A draft covers what a person sets by hand. Everything else in the entry stays, unknown
  keys included (DATA-MODEL.md §2). A value marked secret goes to the store, never into
  `config.json`; an existing secret is shown only as set or not and stays unless a new
  value is typed. A literal that looks like a credential is hidden, with the offer to
  move it to the store.
- Moving the secrets to another backend in Settings restarts the hub inside the app
  afterwards, after a confirmation that says Claude loses the servers until they are
  ready again. The vault's master password unlocks the new hub's vault and is dropped.
- Importing from a client config or a pasted JSON block arrives with client detection
  (M4.6), which reads those files anyway.

**Consequences.**
- A wrong credential costs a login attempt when the server first starts, as it would
  later; the budget stops it at the first failure, and the block names the fix.
- The restart is the same one the Settings page offers for settings read only at start.
- Removing a server deletes its secrets only when asked: deleting is not undone, and
  values left behind show as unused in `mcp-hub-secrets list`.

---

## ADR-0042 — The call log's screen: raw frames, export, curl

**Status:** accepted · 2026-12-11 · amends ADR-0036

**Context.** M4.4 brings the call log's screen (FRONTEND.md §2, §5) and the inspector
that ADR-0036 deferred: raw JSON-RPC frames at `trace`. Three things needed deciding:
how a raw frame finds the call it belongs to, how an export leaves the app, and what
"copy as curl" can show when the request needs credentials. Writing the log to disk is
also due in M4.

**Decision.**
- **Frames.** A tap on the transport to each server sees every message, sent and
  received, the handshake included. It does nothing below `trace`: the level is
  checked before a message is serialised. At `trace` the message is masked with the
  run's redactor, then cut at `maxPayloadBytes`, like a payload.
  - A request the hub sends belongs to the oldest call in flight with the same method
    and target that has no request yet. A second request of the same call, a paged
    list, joins the call it fits. The call notes the JSON-RPC id and any progress token.
  - An answer belongs to the call that sent its id; progress belongs to the call that
    sent its token; the hub cancelling a request belongs to that request's call.
  - Two identical calls in flight at once may swap frames. Their content is the same.
  - A call keeps at most 64 frames and counts the ones it drops.
  - A frame that belongs to no call goes to a stream per server: notifications, the
    server's own requests, the hub's `initialized`. The stream keeps the last 200
    frames, each cut at 4 KiB, so at most 800 KiB a server beside the record caps.
    Clearing the log clears it.
- **Live updates.** The log announces a call when it starts and when it ends.
  `call:resync` tells the window to list again: after it fell behind, and when the hub
  started anew, with an empty log. The window keeps at most 2000 rows; a call the hub
  pushed out stays listed until the next listing, and its detail then says it is gone.
- **Export.** `calls_export` writes a JSON file through the native save dialog opened
  from Rust; the WebView gets no file access. Without `includePayloads` the file holds
  rows only. With it, payloads and frames, masked as kept.
- **curl.** "Copy as curl" exists for a remote server whose request was kept whole. The
  URL goes without user info, query or fragment. Each configured header appears by name
  with a shell variable for its value (`$AUTHORIZATION`), and the session id the server
  handed out at the handshake is `$MCP_SESSION_ID`. A header name that is not a token
  is left out rather than quoted. A process has no curl.
- **Capture level.** Changing it from the screen writes `config.json`: the default
  through the settings, a server's own level into its entry, where `null` means the
  default. It applies with the next call and never restarts the server.
- **Persistence** gets its own step before M4 closes, with the warning SECURITY.md §9
  asks for, its retention and its size cap. Until then `callLog.persistToDisk` is kept
  and nothing is written.

**Consequences.**
- "What did Claude send, and what came back?" is answered on screen at `full`; `trace`
  adds the hub's own traffic and the wire messages, for finding a fault.
- The frame tap costs one level check per message below `trace`.
- A curl command needs its variables set and a live session before it runs; it is a
  copy aid, not a replay, and it never carries a credential.

---

## ADR-0043 — The tool runner: schema check, saved calls, cancel

**Status:** accepted · 2026-12-11 · amends ADR-0015

**Context.** M4.5 brings the tool runner and saved calls (ADR-0015). Four things were
open. BACKEND.md §8.3 wants arguments checked against `inputSchema` before they are
sent, and no JSON Schema crate is in the tree. DATA-MODEL.md §10 has the UI warn when a
saved argument matches a secret, but saved calls are a plain file. ADR-0015 names
resources and prompts besides tools. And a manual call can hang for the server's whole
call timeout.

**Decision.**
- **One path.** A manual call is addressed by server id and the server's own name for
  the tool or prompt, or its own URI for a resource. The hub maps that to the exposed
  name and sends it through the same routing a client's call takes: the same timeout,
  the same in-flight count, the same login watch, the same call-log record, with
  `origin: manual`. Tools, resources, prompts and a ping are all in.
- **Schema check.** The hub has its own small check, no new dependency. It knows
  `type`, `enum`, `const`, `required`, `properties`, `additionalProperties`, `items`,
  the length, size and count bounds, `pattern`, `allOf`, `anyOf` and `oneOf`. It
  ignores what it does not know, `$ref` and `format` among them, rather than guessing,
  and it stops at a depth of 32. A `pattern` longer than 1 KiB, or one that does not
  compile under a size limit, is skipped. A call that does not fit is not sent: the
  answer lists each problem with its path, and nothing reaches the server or the log.
  The check covers manual calls only. A client's call goes on as the client sent it.
- **The form.** The app builds a form from the schema's top-level properties. A
  property the form cannot express is a JSON field. A schema that is not an object, or
  has more than 100 properties, leaves raw JSON only. Nothing is filled in for the
  person: a default the server names shows as a hint. A new tool starts with an empty
  form.
- **Confirmation.** A tool that the server does not mark `readOnlyHint: true` is
  confirmed before every run. A tool marked destructive is confirmed in stronger words.
  Run all confirms once and names every such tool. The marks come from the server and
  the dialog says so.
- **Saved calls are never written with a credential.** Saving is refused when an
  argument holds one of the values the server's current run must not show, or a
  non-empty value under a name that says it is a credential: `password`, `secret`,
  `token`, `apiKey`, `access_key` and similar, matched word by word, so `keyword` and
  `maxTokens` pass. The error names the argument, never its value. A server that is not
  running has no run's values to compare, so only the names are checked then.
- **Cancel.** Each manual run carries an id from the WebView. `servers_cancel_run`
  cancels it the way a client's cancel does: the server is told, and the log records
  `cancelled`. The end of a run is not a cancel.
- **Run all** runs one call at a time. It stops when the server stops taking calls, a
  refused login for one, so a server that locks accounts is not asked again by the
  rest of the set.
- **The answer** shown is masked with the run's redactor and cut at 1 MiB, like a
  payload. URIs in it point at the hub, as a client sees them.

**Consequences.**
- A tool can be tried with the exact routing Claude uses, and the call log shows it
  beside Claude's calls.
- The schema check can let through what a full validator would stop. The server still
  checks its own input; the hub's check only spares a round trip for what a form gets
  wrong.
- A saved call can be shared or backed up as a plain file without leaking a credential.
  A call that needs one has to take it from the server's configuration, not from its
  arguments.


---

## ADR-0044 — Clients: who is connected, installing the hub, importing servers

**Status:** accepted · 2026-12-11 · splits M4.6 in two · amended by ADR-0048 (the bridge ships with the app), ADR-0063 (GitHub Copilot in VS Code), ADR-0064 (the GitHub Copilot app and CLI)

**Context.** M4.6 brings the `/clients` page: the clients connected right now, Claude
Desktop and Claude Code with the hub installed or not, and importing their servers into
the hub (ADR-0041). Several things were open:
- The bridge does not ship with the app yet, and the HTTP endpoint does not exist yet.
- Claude Code keeps its user settings in `~/.claude.json`. That file is large and Claude
  Code rewrites it constantly.
- On Windows, Claude Desktop can be a packaged (MSIX) app with a private copy of its
  `%APPDATA%` (ADR-0037).
- Client config files hold other servers' credentials in plain text.

The milestone also listed the autostart offer and the diagnostics bundle. Those touch
nothing above and move to M4.7.

**Decision.**
- **Connected clients.** Each connection the hub accepts after a valid hello is one
  session.
  - Its client's name and version come from `initialize`, or from the first request
    that carries them. They are untrusted text, shown as text.
  - Its calls are the `tools/call`, `resources/read` and `prompts/get` requests it
    sent. The hub's own tools count too.
  - The list lives in memory only. `clients:changed` carries all of it when a session
    opens, introduces itself or ends. A call does not send it; the page asks again as
    calls finish.
  - The link to the call log filters by client name, so two sessions of one client
    share it.
- **Which files.** Two clients:
  - **Claude Desktop:** `claude_desktop_config.json`.
    - macOS: `~/Library/Application Support/Claude`.
    - Linux: `~/.config/Claude`.
    - Windows: `%APPDATA%\Claude`. If Claude Desktop is installed as a package, its
      private copy under `%LOCALAPPDATA%\Packages\Claude_*\LocalCache\Roaming\Claude`
      is used instead, when that copy exists, because the packaged app reads it first.
  - **Claude Code, user scope:** `~/.claude.json`, or `$CLAUDE_CONFIG_DIR/.claude.json`
    when that is set. A project's `.mcp.json` is not touched.

  The page shows the path of each file.
- **The entry.** The `mcp-hub` member of the file's top-level `mcpServers` is
  `{"command": "<bridge>", "args": []}`. For Claude Code it also has `"type": "stdio"`.
  - `<bridge>` is `mcp-hub-bridge` next to the app's executable. In development that is
    the cargo target folder. Without it, nothing can be installed and the page says why.
    Shipping the bridge with the app comes with the release pipeline (M6).
  - The HTTP endpoint and its client token come when the endpoint exists.
- **The client's state** is read from that member only:
  - absent: the hub is not installed;
  - the bridge's path: installed;
  - another command: different, and installing replaces it.

  Another member that runs a `mcp-hub-bridge` is named on the page, since Claude would
  see the hub twice. It is never changed.
- **Writing a client's file.**
  - **Preview first.** The diff shows that one member before and after. The file's
    other servers are named but not shown, because they can hold credentials. A replaced
    member shows its `env` and `headers` as names only.
  - **Apply.** The file is read again and the write is refused if it changed since the
    preview.
  - **Backup.** The old file goes to `<file>.mcp-hub-backup` beside it, owner-only, one
    backup that each write replaces.
  - **Surgical edit.** Only the text of that member changes. Every other byte stays as
    the client wrote it. The result is parsed and must equal the old file with exactly
    that change, or nothing is written. The write is atomic and is read back.
  - **No repair.** A file that does not parse is not written. The page shows why and
    offers the snippet to copy instead.
  - **Removing** takes away the `mcp-hub` member only.
- **Importing servers.** The source is a detected client's file, or a pasted JSON
  block: either `{"mcpServers": {...}}` or the object of entries itself.
  - **The preview** lists each entry: its name, command and arguments, or its URL, and
    the names of its `env` values or headers. Values never reach the WebView. An
    argument that follows a credential-looking flag, such as `--token x` or
    `--api-key=x`, is shown as `[hidden]`.
  - **On import**, a value under a credential's name (BACKEND.md §8.5) goes to the
    secret store; every other value is written into `config.json` as it is. An argument
    stays as it was, and the preview says that a hidden one ends up in `config.json`.
  - **Not imported:** an entry for `sse`, which the form does not take yet; one that
    runs a `mcp-hub-bridge`; and one with values that are not strings. Each says why.
  - **Adding.** Each picked entry is added under an alias the person can change. It
    goes through the same check and add as the manual form, and an entry whose check
    fails is not added.
  - The client's file is not touched. The page says that the old entries still run in
    the client until the person removes them.

**Consequences.**
- One click puts the hub into a client, and the diff says exactly what changes.
- If Claude Code is running, it may write its own copy of `~/.claude.json` back over the
  change. The page reads the files again when it gets focus, so a lost entry shows as
  not installed instead of being hidden.
- A backup of a client's file sits next to it and holds the same credentials as the
  file itself. It is the client's file, under the client's protection.
- An imported server runs twice, in the client and in the hub, until the person removes
  it from the client. Once it is removed there, Claude sees it once, through the hub.

---

## ADR-0045 — The file log, the diagnostics bundle, and the autostart offer

**Status:** accepted · 2026-12-14 · amends BACKEND.md §8.1 and §8.4 and ADR-0021

**Context.** M4.7 brings the diagnostics bundle (BACKEND.md §8.4) and the one-time
autostart offer (ADR-0021). The bundle is meant to hold the recent file log, but the
hub had none yet: it logged to stderr only. §8.4 calls the bundle an archive without
saying of what. Autostart needs a way into the operating system's login items, and a
development build should not end up there.

**Decision.**
- **The file log.** `tracing-appender` writes `logs/mcp-hub.<date>.log` under the local
  app directory, rolling daily, as DATA-MODEL.md §1 has it.
  - Its level is `settings.logLevel`, read at start. `RUST_LOG` overrides it.
  - At start, files older than `logRetentionDays` go, and then the oldest until all of
    them together are under 64 MiB.
  - stderr keeps its own output as before.
  - What reaches the log is what reached `tracing`: masked at capture (§8.5), never a
    payload.
- **The bundle is one JSON file**, saved through the native save dialog like the
  call-log export. It is readable before it is shared, and it needs no archive crate.
  - **The manifest** comes first and names every section and what it holds. The
    Settings page shows the same manifest before anything is saved.
  - **`hub`:** version, platform and the hub's status.
  - **`config`:** `config.json` as on disk, with every `env` and header literal
    replaced by `[redacted]`, references kept as references, and URLs without user
    info, query or fragment. Arguments after a credential-looking flag are hidden. A
    file that does not parse is left out and only its error is given.
  - **`servers`:** each server's state, last error, login and probe state, and its
    last 50 stderr lines, all as already masked.
  - **`clients`:** the connected clients' names, versions and call counts.
  - **`calls`:** the call log at `summary`, rows only.
  - **`log`:** the last 512 KiB of the file log, newest file first.
  - **Payloads.** With the separate, explicitly ticked option, the `calls` section holds
    the payloads and frames as kept, already masked, and the manifest says so.
- **The canary** (ROADMAP.md M3) builds the bundle with payloads and searches it. The
  call-log export carries the records the canary already searches, reshaped for the
  window, so it is not searched a second time.
- **Autostart** uses `tauri-plugin-autostart`: the Run key on Windows, a launch agent on
  macOS, an XDG autostart entry on Linux. The entry starts the app with `--autostart`.
  - **The offer** comes once: the first time the window sees a connected client that
    gave its name, and autostart is not on yet.
    - Yes turns it on. No, or closing the dialog, leaves it off.
    - Either way `state.json` records `autostartOffered`, and the offer never comes
      again.
    - The switch stays in Settings.
  - **What counts as on** is the operating system's own entry. `autostartOnLogin` in
    `config.json` follows it whenever the app changes it. At start the app neither
    writes nor removes the entry, so a person who turned it off in the system's own
    startup settings is not overruled.
  - **Development builds** never make the offer, and their switch is off with a note,
    so a `target/debug` executable never becomes a login item.
  - **Started at login**, the window stays hidden in the tray when
    `startMinimisedToTray` is on, the default. Without a tray it is minimised.

**Consequences.**
- A bug report can carry what the hub did and how it is configured without a single
  credential, and the person sees what is in it before saving it.
- A log level changed in Settings takes effect at the next start of the app.
- The offer may wait in a window that is hidden in the tray: it shows when the window
  is opened.

---

## ADR-0046 — Writing the call log to disk

**Status:** accepted · 2026-12-14 · settles the persistence step ADR-0036 and ADR-0042 deferred

**Context.** A server's calls can be written to disk (BACKEND.md §8.2, SECURITY.md §9),
and M4 closes with it. `callLog.persistToDisk`, `retentionDays` and `maxFileBytes` were
already part of `config.json` but did nothing. Left open were:
- what happens to the files when the app starts again, when the log is cleared, and when
  the switch goes off;
- what `maxFileBytes` bounds.

**Decision.**
- **Files.** `call-log/<serverId>.<date>.jsonl` under the local app directory, where
  `date` is the UTC day the call started.
  - Each finished call is one line: the record as the log keeps it. That is masked at
    capture, cut at `maxPayloadBytes`, with frames at `trace`.
  - The directory is owner-only.
  - A call is written when it finishes. Calls already in memory when the switch goes on
    are not written.
- **Off the proxy path.** One writer thread takes the records through a queue of 1024.
  When the queue is full, a record is not written; the drop is counted and logged, and
  the call itself is not delayed.
- **Back on start.** When the hub starts, each server that writes its calls gets its
  newest saved calls back into the log, up to the log's caps. They are marked as from
  an earlier run. Pins belong to a run and are not saved. Turning the switch on while
  the hub runs reads nothing back.
- **`maxFileBytes` bounds all of a server's files together**, 50 MiB by default.
  - The oldest files go first.
  - When today's file alone is over the cap, it is rewritten with its newest lines, to
    under three quarters of the cap.
  - A single call larger than the cap is not written, and that is logged.
- **Retention.** A file whose day is more than `retentionDays` before today is deleted.
  This runs at the start of the hub and when the day changes. It applies to every
  server, also one whose switch is off.
- **Deleting files.**
  - Files of a server that is no longer in `config.json` are deleted at start.
  - Removing a server deletes its files.
  - Clearing the log deletes the files too, for that server or for all. The
    confirmation says so; pinned calls stay in memory, as before.
- **The switch** is on the call log screen for one server.
  - Turning it on warns that payloads will be written to disk, names the directory, the
    retention and the cap, and asks to confirm.
  - Turning it off asks whether to delete the files now or keep them until their
    retention ends.
  - `calls_set_persistence(serverId, enabled, deleteFiles)` writes `config.json`.
    `calls_status` for one server says whether it writes, where, its retention and cap,
    and how much is on disk.
- **The canary test** turns the switch on and searches the files too.

**Consequences.**
- "What did Claude send yesterday?" is answered on screen after a restart, for a
  server that writes its calls.
- What reaches the disk is exactly what the log keeps: nothing a payload in memory
  would not already show.
- A crash loses at most the calls still in the queue and those still in flight.

---

## ADR-0047 — Templates: rendering, the bundled catalog, installing (M5.1)

**Status:** accepted · 2026-12-14 · splits M5 into four steps · amends CATALOG.md §3, §4 · amended by ADR-0061 (an entry may name an account)

**Context.** M5 brings the catalog and templates (ADR-0011, ADR-0012, ADR-0023). That is
too much for one change. The first step has to prove the SAP case without a network. It
must also settle what CATALOG.md §4 leaves open:
- where a secret parameter may appear;
- what an optional parameter without a value does.

**Decision.**
- **Four steps.**
  - **M5.1:** the template types, the strict renderer, the parameter form, the install
    confirmation and multi-instantiation, from the catalog bundled in the app.
  - **M5.2:** remote sources: fetch, cache, ETag, offline fallback, the minisign
    signature, trust badges, and "template updated" with its diff.
  - **M5.3:** local templates: save as, import, export.
  - **M5.4:** `catalog/` checked by CI and published to Pages.
- **The bundled catalog is `catalog/` at the repository root.** A build script of
  `hub-core` embeds `index.json` and every entry it names. The seed is therefore the
  official catalog as of the release, under the source id `official`, trusted.
  - Each entry's `entryHash` (`sha256-<base64>`) is checked against its bytes.
  - An entry that fails the hash, does not parse, or has a newer `schemaVersion` or
    `minAppVersion` than this app is skipped. It counts toward one "N entries need a
    newer version or could not be read" notice and never fails the catalog.
- **The SAP proving case is `mcp-abap-adt`** (`npx -y mcp-abap-adt`), with `SAP_URL`,
  `SAP_USERNAME`, `SAP_PASSWORD` and `SAP_CLIENT`. CATALOG.md's example is corrected to
  these names.
- **A secret parameter is only ever the whole value of an env variable or a header,**
  with no transform. It becomes a reference into the secret store under the new
  server's id, written by the same path as a secret typed into the add form. A template
  that uses a secret anywhere else is invalid and is refused as a whole:
  - in `command`, `args`, `url`, `cwd` or a probe;
  - as part of a value;
  - with a transform.

  A secret on a command line would be visible to every process on the machine, and
  `config.json` would hold it.
- **An optional parameter without a value.** An env variable or header whose whole value
  is that parameter is left out. Anywhere else, the placeholder is an error, as an
  unknown one is.
- **Rendering is one pass.** A substituted value is never read for placeholders again,
  so a value containing `${other}` stays as it is. Each value lands inside exactly one
  argv element, env value, header value or URL.
- **Checking values.** Each parameter is checked against its type before anything is
  rendered:

  | Type | A valid value |
  |---|---|
  | `string`, `alias` | any text |
  | `number` | a finite number |
  | `boolean` | true or false |
  | `url` | an absolute `http` or `https` URL |
  | `path` | non-empty text without NUL |
  | `enum` | one of its `options` |

  - `pattern` is a `regex` the whole value must match.
  - A parameter key the template does not declare is refused.
  - The alias parameter's `default` may hold placeholders of other parameters and is
    rendered with them.
- **Alias.** Instantiating again needs a new alias. When the rendered alias is taken,
  the confirmation refuses it and suggests the next free one, `<alias>-2`, `-3`, ….
- **Confirmation, then install.**
  - `catalog_preview` renders without writing anything. It returns either every problem,
    by parameter, or exactly what will be written:
    - the command and each argv element;
    - every env variable or header, literals shown, secrets masked by name;
    - the URL;
    - the reachability probe and hint, and the number of login failure patterns;
    - the start policy;
    - the source and its trust.
  - `catalog_instantiate` renders again from the same values and writes the server
    through the same checks as the add form. It sets `reachability`, `auth`, `limits`,
    `startPolicy` and an `origin` block that has no secret parameter. The server starts
    as its start policy says, and the WebView opens its page, where its handshake shows.
- **Not yet.** `requires.runtimes` is shown, not checked.

**Consequences.**
- The SAP template can be installed three times, for three systems, from a fresh install
  without network access.
- A template author can never get a secret into argv or `config.json`, however the
  template is written.
- An entry added to `catalog/` reaches the next app release. M5.2 makes it reach
  installed apps without one.

---

## ADR-0048 — Unsigned alpha pre-releases before M6

**Status:** accepted · 2026-12-14 · pulls part of M6 forward · amends ADR-0044, UPDATES.md §1, §2 · amended by ADR-0053 (alphas offered on their own line, signed), ADR-0065 (`mcp-hub-secrets` stays out; the AppImage bridge path moves to ROADMAP "Later")

**Context.** The app can only be tried from a development build. M6 brings the signed
release pipeline and the updater. It also needs the updater key, the docs site and the
What's new panel, which do not exist yet. An installable build is wanted before that.
ADR-0044 left the bridge out of the app until the release pipeline exists. Without it,
an installed app cannot be installed into a client.

**Decision.**
- **Alpha tags.** `v0.1.0-alpha.1` and on: a tag `vX.Y.Z-alpha.N` on a commit on
  `main` publishes a GitHub pre-release. `beta` stays reserved for the updater's beta
  channel (UPDATES.md §3), which an alpha does not join.
  - Until M6 the workflow publishes nothing else. A stable or beta tag fails at the first
    step, because those need the updater key.
  - The tag must equal the version in `package.json`, and the three version files must
    agree (ADR-0018), before anything is built.
- **No signing, no updater.** No `latest.json`, no updater signature, no code signing.
  - The release notes say so. They also say how to get past SmartScreen and Gatekeeper.
  - An alpha cannot update itself; the next one is installed over it by hand. The data
    directory is untouched by that.
- **What is built.** `.github/workflows/release.yml`, from GitHub Actions only, never from
  a developer machine (UPDATES.md §2):
  - **Windows:** NSIS only. WiX accepts no alphanumeric pre-release in the version, so
    MSI comes with the first stable version.
  - **macOS:** universal `.dmg`, ad-hoc signed (`signingIdentity: "-"`), not notarised.
  - **Linux:** AppImage and `.deb`, built on Ubuntu 22.04 for an older glibc.
  - `SHA256SUMS.txt` over every file.
- **The bridge ships.** The workflow builds `mcp-hub-bridge` for the target and
  bundles it as a Tauri external binary, which lands next to the app's executable,
  where ADR-0044 looks for it. On macOS both architectures are joined with `lipo`.
  `src-tauri/tauri.release.conf.json` carries this and is passed only by the workflow,
  so a development build does not need a built bridge.
- **Release notes.** changelogen writes the changes since the previous tag, or since the
  first commit for the first release. The notes are those changes behind a fixed notice
  (`.github/release-alpha.md`).
  - The workflow fails when there is no change to describe, or when the notes match an
    email pattern (ADR-0027).
  - `CHANGELOG.md`, `whats-new.json` and the help build stay with M6.
- **Permissions.** Only the publishing job can write to the repository. It runs after all
  three builds, so a failed platform publishes nothing.
- **The version** is `0.1.0-alpha.1` on `main` from this change. The catalog's
  `minAppVersion` comparison ignores a pre-release suffix, so the alpha offers every
  entry that needs `0.1.0`.

**Open.**
- **The AppImage** runs from a mount whose path changes on every start. The bridge path it
  would write into a client file is gone once the app quits. The notes point Linux users
  who install the hub into Claude to the `.deb`; M6 settles this, for example with a
  stable copy of the bridge in the data directory.
- **`mcp-hub-secrets`** is not shipped: the app's own secret screens replaced it for
  users. ADR-0065 confirms this and points the app's messages at the app.

**Consequences.**
- There is something to install and to try with Claude before M6, on all three systems.
- Each alpha is installed by hand. The first version with the updater is too.
- Windows and macOS warn about an unknown developer until code signing comes.

---

## ADR-0049 — Catalog sources, the signed official index, template updates (M5.2)

**Status:** accepted · 2026-12-14 · amends CATALOG.md §2, §5, §8, DATA-MODEL.md §1, §2, §3, SECURITY.md §8, BACKEND.md §6, §7 · amended by ADR-0052 (signature limit, the key)

**Context.** M5.1 installs from the catalog bundled with the app (ADR-0047). M5.2 makes
an entry merged into `catalog/` reach installed apps without a release (ADR-0011),
checks the official index's signature (ADR-0023), lets a person add their own sources,
and offers a newer template version to the servers built from an older one (ADR-0012).
The specs leave several things open:
- where the signature lives;
- what happens to a fetched index older than the one in use;
- when entries are fetched;
- where the last refresh is recorded;
- what "trusted" in `config.json` means for a source the person added;
- what taking a template update keeps.

**Decision.**
- **Fetching.**
  - Each source's index is fetched with `If-None-Match`. Only HTTPS is allowed, or plain
    HTTP to this machine, which never leaves it (as for remote servers, ADR-0035).
  - Certificates are checked against the system's store. Redirects are followed only
    within the same origin.
  - Each request times out after 30 s. Size limits:

    | File | Limit |
    |---|---|
    | Index | 1 MiB |
    | Entry | 256 KiB |
    | Signature | 8 KiB |

  - Entries are fetched with the index, not when one is opened (amends CATALOG.md §2).
    The catalog then works offline, and "template updated" knows every version. Only an
    entry whose `entryHash` differs from the cached copy is fetched again. An `entryUrl`
    resolves against the index URL, and an entry on another origin is never fetched; it
    is skipped with the others.
  - A fetched copy must read as a whole before it replaces the cached one. Entries that
    fail are skipped and counted as in M5.1.
- **The cache.**
  - Each source is kept in `catalog-cache/<sourceId>.json`, written atomically and
    readable by the owner only. It holds:
    - the URL;
    - the ETag;
    - when it was fetched;
    - the index as fetched and its signature;
    - each entry file by `entryUrl`.
  - A cache whose URL is not the source's URL is ignored.
  - The time of the last refresh lives there, not in `state.json` (amends DATA-MODEL.md
    §1).
  - Removing a source deletes its cache.
- **Refreshing.**
  - While the hub runs, it looks every hour for a source whose copy is older than
    `settings.catalogRefreshIntervalHours`, and fetches only that one. `0` turns this
    off.
  - "Refresh", in the catalog and in the settings, fetches every source now.
  - A source that fails keeps the copy in use. Its problem is shown with it until a
    refresh succeeds.
  - The window hears `catalog:changed` after every refresh and after a source is added
    or removed.
- **The official index is signed.**
  - The signature is `index.json.minisig` next to `index.json`. It covers the index
    only; each entry is bound to it by `entryHash`.
  - The public key is built into the app (`catalog::OFFICIAL_KEY`). A build without one
    never fetches the official source and keeps the bundled catalog.
  - Pre-hashed Ed25519 and SLH-DSA signatures verify; legacy ones are refused.
  - The signature is checked again whenever the cache is read, so a cache changed on disk
    is not used.
  - A fetched index whose `updatedAt` is older than the one in use (bundled or cached) is
    refused, even when signed, so an old signed index cannot be replayed. Between the
    bundled and the cached index, the newer `updatedAt` wins, so an app update is never
    shadowed by an older cache.
  - CI signs the index with a key kept as a repository secret, separate from the updater
    key (M5.4).
- **Trust.**
  - The official source is the source with id `official`, and only its signed index. It
    stays trusted wherever its URL points.
  - Every other source is untrusted, whatever `trusted` says in `config.json`. Nothing in
    the UI promotes one (amends SECURITY.md §8, as ADR-0023 already says).
  - A source id is also a file name: lower-case letters, digits and dashes, at most 40.
    It is made from the host of the URL.
  - The official source cannot be removed. A removed source's servers stay as they are.
- **Template updates.**
  - A server is offered an update when its source's entry has a version newer, compared
    as numbers, than `origin.templateVersion`. "Skip" writes `origin.ignoredVersion`,
    which hides that version and only that one.
  - The review is the entry's form, with `?server=<id>`, prefilled from
    `origin.parameters`. A secret parameter keeps its stored value when left empty, if
    every env variable or header the new version puts it in already holds a secret
    reference on the server. Otherwise it must be entered again.
  - The confirmation shows, field by field, the server as it is against as it would be:
    alias, command, each argument, URL, each env variable or header, probe, hint, login
    patterns, timeouts and template version. A secret is named, never shown. Then it
    shows exactly what will be written, as for an install.
  - Taking it writes through the same checks as an edit. The server keeps its id, display
    name, description, switch and start policy. The template decides the transport, env
    or headers, probe, login policy, its timeouts and `origin`, which loses any
    `ignoredVersion`. A secret no longer used is deleted from the store.
  - Nothing is re-rendered without that confirmation.

**Open.**
- **The official public key.** Until it is set, the official source is not fetched and the
  app behaves as in M5.1. The key pair is created by the maintainer, not in CI or by an
  agent.
- **Switching a source off** is in `config.json` (`enabled`) but not in the UI yet.

**Consequences.**
- An entry merged into `catalog/` reaches installed apps at their next refresh, once M5.4
  publishes and signs it.
- A compromised Pages deployment cannot serve an official entry: it cannot sign.
- A company catalog can be added by URL. Its entries are always marked untrusted, and
  installing them still needs the confirmation.
- A newer template never changes what runs until the person has seen the difference and
  taken it.

---

## ADR-0050 — Local templates: save a server as one, import, export (M5.3)

**Status:** accepted · 2026-12-14 · amends CATALOG.md §6, DATA-MODEL.md §1, BACKEND.md §7, FRONTEND.md §2, §4

**Context.** CATALOG.md §6 names three things: saving a configured server as a template,
importing one, and exporting one. It leaves open:
- where local templates show up;
- how a proposal is reviewed;
- whether the server is tied to the template it was saved as;
- how a local template is changed;
- what keeps a secret out of a file that is meant to be shared.

**Decision.**
- **Where they live.**
  - One file per template, `templates/<id>.json` in the config directory, written
    atomically and readable by the owner only. The file is the template as checked,
    pretty-printed.
  - A file whose name is not its id, or that does not read as a template, is listed as
    skipped with its reason. The others still load.
- **Where they show.**
  - In the catalog, as source `local`, untrusted, with a neutral "Local" badge instead of
    a trust badge. They install through the entry's page and the same confirmation as
    every other entry, which says "From your local templates".
  - `/templates` manages them: list, import from a file or pasted JSON, export, delete.
  - A source a person adds can never take the id `local`.
- **What a local template must be.** An import, and a template saved from a server, goes
  through the same check:
  - at most 256 KiB, and JSON;
  - a known `schemaVersion`;
  - an id of lower-case letters, digits and dashes, at most 64;
  - a version of three numbers;
  - the template's own check (CATALOG.md §3, §4).
  - An env variable or header whose name looks like a credential (the names the masking
    uses, SECURITY.md §2) may only hold placeholders. A literal there is refused, with its
    place, so no file that holds a password is ever kept or exported.
- **Changing one: import a newer version.** There is no editor.
  - A template replaces the local one of the same id only when its version is newer,
    compared as numbers. The same or an older version is refused, with the version kept.
  - Servers built from the older version are then offered the update, as for every
    source (ADR-0049).
  - Deleting a template leaves the servers built from it as they are.
- **Saving a server as a template.**
  - Every value of the server is a candidate: each argument, the working directory, the
    URL, each env variable or header. The form lists them with a checkbox, a key and a
    label.
  - Ticked when the form opens: env variables, headers, the URL, and arguments that look
    like a URL or a path. Other arguments stay literal.
  - Always a parameter, which cannot be unticked:
    - A secret reference becomes a `secret: true` parameter.
    - A literal whose name looks like a credential also becomes a secret parameter. Its
      value is never shown or kept.
    - A literal that holds `${` becomes a parameter without a default, since a template
      would read it as a placeholder (CATALOG.md §4 has no escape).
  - A ticked value becomes `${key}`, with the server's value as its default. A secret
    gets no default.
  - The template also gets:
    - an `alias` parameter whose default is the server's alias, with `aliasFrom` set to it
      and `multiple: true`;
    - the start policy and call timeout;
    - the probe and hint;
    - the login policy.
  - The probe's host, port or URL become `${key|host}`, `${key|port}` or `${key}` where
    they match a ticked URL, so each instance probes its own system.
  - The id is proposed from the alias. When a local template of that id exists, the
    proposed version is its next minor version.
  - The server is not changed and not tied to the template. Its `origin` stays as it is.
  - A legacy SSE server cannot be saved as a template, since templates know only `stdio`
    and `http`.
- **Export** writes the stored file where the person picks, through a save dialog that
  Rust opens, as with the diagnostics bundle. The WebView gets no file access. For a
  pull request against the catalog, `scripts/catalog-hashes.mjs` makes its index entry
  (CATALOG.md §7).

**Open.** None.

**Consequences.**
- A server set up by hand for one system becomes a form for the next system in a few
  clicks.
- Neither a saved nor an imported template can carry a password, so exporting one and
  sharing it is safe.
- Two machines share a template by exporting and importing it. Neither of them changes
  what runs until a person has seen the difference and taken it.

---

## ADR-0051 — The catalog checked by CI, signed and published to Pages (M5.4)

**Status:** accepted · 2026-12-15 · amends CATALOG.md §7, §8, SECURITY.md §8, BACKEND.md §1, ARCHITECTURE.md §7 · amended by ADR-0052 (the key), ADR-0054 (one Pages workflow, docsSlug checked)

**Context.** M5.2 made the app fetch the official index and verify its signature
(ADR-0049). Nothing publishes or signs it yet. CATALOG.md §7 asks CI to check every
entry. The specs leave open:
- what checks an entry;
- how far the `docsSlug` check can go without a docs site;
- who moves `updatedAt`;
- where the signing key lives and what can read it.

**Decision.**
- **One checker, the app's own code.** `crates/catalog-tool` builds `mcp-hub-catalog`,
  which is never shipped.
  - `check catalog [--base <dir>]` reads the catalog with `Catalog::read`, as the app
    does. Anything the app would skip fails the check. That covers:
    - the schema;
    - the `entryHash`;
    - the template's own check, including that every placeholder resolves;
    - id and version agreeing with the index.
  - It also applies the local-template rule: no credential written into an env variable
    or header (ADR-0050).
  - Each entry is `entries/<id>.json`, listed once. Every file in `entries/` is listed.
  - Each entry needs a `docsSlug` of lower-case words and dashes, separated by `/`.
    Whether the page exists is checked by `build-help` once the docs site exists (M6,
    DOCS.md §3), not here.
  - `updatedAt` must be an RFC 3339 time no more than an hour ahead. A time further
    ahead would make the app refuse every index published before then.
- **Against the catalog before.** With `--base`, the catalog on the base branch of a
  pull request, or before a push:
  - An entry whose file changed must have a higher version. No version goes down.
  - A changed index must have a later `updatedAt`.
  - `scripts/catalog-hashes.mjs` sets `updatedAt` to now whenever it writes a hash.
    `--touch` sets it for an index-only edit. The repository and Pages therefore hold the
    same index, byte for byte.
- **The workflow** is `.github/workflows/catalog.yml`.
  - It checks on every pull request that touches the catalog, the tool or the catalog
    code.
  - On main it checks, then signs and deploys `catalog/` to Pages at `/catalog/`.
- **Signing.**
  - The key is `CATALOG_MINISIGN_KEY` with `CATALOG_MINISIGN_PASSWORD`. Both are secrets
    of the `github-pages` environment, which deploys from main only. A workflow on
    another branch cannot read them.
  - The key pair is made by the maintainer. It is separate from the updater key.
  - The tool is built in a step without the key, then run in a step that has it. No
    dependency's build script ever sees the key.
  - The key is read from the environment only, never from an argument, and never
    printed. An error names neither it nor the password.
  - The signature is checked with the app's own `catalog::verify` against `OFFICIAL_KEY`
    before it is published. A key that does not match fails the deploy instead of
    publishing an index no app accepts. Until `OFFICIAL_KEY` is set, a warning says so.

**Open.**
- **The official public key.** Until it is set in `OFFICIAL_KEY`, the published index is
  signed but no app fetches it (ADR-0049).
- **Pages must be switched on** in the repository settings, with GitHub Actions as its
  source, and the two secrets set on the `github-pages` environment. Both are for the
  maintainer.

**Consequences.**
- An entry merged to main reaches installed apps at their next refresh, without a
  release.
- A pull request learns everything the app would object to before it is merged.
- The docs site (M6) joins the same deployment. The `docsSlug` check then becomes a
  check that the page exists.

---

## ADR-0052 — The official catalog key is SLH-DSA

**Status:** accepted · 2026-12-15 · amends ADR-0049, ADR-0051, CATALOG.md §8

**Context.** The maintainer made the catalog key pair with rsign2, which makes an SLH-DSA
key (`minisign2`) by default. The app already verifies SLH-DSA signatures (ADR-0049). An
SLH-DSA signature is about 10.6 KB, always, but ADR-0049 limits a signature file to 8 KiB,
so the app would refuse every signed index.

**Decision.**
- The official key is SLH-DSA, key id `A5B0DBA079BCAF8A`, built into the app as
  `catalog::OFFICIAL_KEY`. Its secret half lives only with the maintainer and in the
  `github-pages` environment (ADR-0051).
- A signature file may weigh 16 KiB (amends the table in ADR-0049). The size of an SLH-DSA
  signature is fixed, so the limit still stops an oversized answer.
- This resolves the open question of the official public key in ADR-0049 and ADR-0051.
  From this build on, the app fetches the official index from Pages and takes it only
  with a signature by this key.

**Consequences.**
- The signature resists a quantum computer, at the cost of about 10 KB per refresh and a
  few seconds of signing in CI.
- Replacing the key needs an app release, as before (UPDATES.md §4).

---

## ADR-0053 — The updater: channels from the release list, signing in its own job, What's new from the tags

**Status:** accepted · 2026-12-15 · amends ADR-0019, ADR-0048, UPDATES.md §1, §2, §3, §4, §5, DATA-MODEL.md §11, SECURITY.md §7, BACKEND.md §1, ROADMAP.md M6

**Context.** M6 is large and mixes unrelated work, so it is split. Its first step brings
the updater, the signed pipeline, channels and What's new (UPDATES.md §2, §3, ADR-0019).
Several things the specs leave open have to be settled for it:
- how a beta finds pre-releases, when GitHub's "latest release" is always a stable one;
- what happens to the alphas, which no channel offered (ADR-0048);
- where hand-written highlights live, when `CHANGELOG.md` is generated;
- how Linux packages are updated;
- where the updater key may be read;
- what "restart now" does while a tool call is still running.

**Decision.**
- **M6 in four steps.**
  - M6.1: the updater, the signed pipeline, channels and What's new.
  - M6.2: the docs site, `build-help` and the error-code index.
  - M6.3: OAuth for remote servers.
  - M6.4: README, CONTRIBUTING, issue templates and the security pass.
  Code signing of the installers stays for later (UPDATES.md §4).
- **Finding a release.** The shell reads GitHub's release list
  (`api.github.com/repos/miggi92/mcp-hub/releases`, the newest 30, at most 2 MiB) and
  picks one for the channel (`hub_core::updates`). The updater plugin then reads that
  release's `latest.json`. One manifest per release, not one per channel. The WebView
  makes no request; a failed automatic check stays a silent no-op.
- **Channels.**
  - `stable` is offered newer stable versions.
  - `beta` is also offered every newer pre-release.
  - A pre-release that is running is always offered the newer pre-releases of its own
    version (`0.2.0-alpha.1` gets `0.2.0-alpha.2`, `0.2.0-rc.1` and `0.2.0`), whatever
    the channel. Someone who installed a pre-release by hand has already chosen it. This
    amends ADR-0048: alphas are now offered on their own line.
  - Switching back to `stable` downgrades nothing, as before.
  - The versions are compared as semver, with the `semver` crate the updater also uses.
- **Signing.**
  - The updater key is the maintainer's minisign Ed25519 key, id `9719BBBFD6F3753C`,
    made with `tauri signer generate`. Its public half is in `tauri.conf.json`
    (`plugins.updater.pubkey`); a test checks that it reads as the updater reads it.
  - Each updater artifact is signed with `tauri signer sign --app-version <version>`.
    The app sets `requireSignedVersion`, so a manifest cannot pair an older, validly
    signed installer with a newer version number.
  - Signing happens in its own job, in the GitHub environment `release`, which deploys
    from `v*` tags only. The key and its password are secrets of that environment.
  - The bundles are built in jobs that never see the key, so no dependency's build
    script runs next to it. `bundle.createUpdaterArtifacts` stays off; the macOS `.app`
    is tarred on the Mac runner, because an artifact upload drops the executable bits.
  - Before anything is published, `mcp-hub-catalog verify-update` checks every signature
    against the key in `tauri.conf.json`, as the updater will, and checks the version it
    names. A release signed with another key would leave every install unable to update.
- **What updates itself.**
  - Windows: the NSIS installer. The MSI, built for stable versions only (WiX takes no
    alphanumeric pre-release), is signed and listed too.
  - macOS: the universal `.app.tar.gz`, for both architectures.
  - Linux: the AppImage.
  - A `.deb` install is not updated by the app. The plugin would install it through
    `pkexec` or a `sudo` password dialog the app opens, and mcp-hub does not ask for the
    root password. Such an install is told about the new version and gets its release
    page, with the address to copy.
  - A development build never checks by itself and never installs.
  - A build without an updater key (a fork, or before the key was made) shows a newer
    version with its release page and downloads nothing.
- **Installing.**
  - Nothing downloads until the person asks. The updater checks the signature after the
    download.
  - The default is to install when mcp-hub quits, after the hub has stopped. This is
    UPDATES.md §3's "install on next start": a running app cannot replace itself on
    Windows, so the install happens on the way out.
  - "Restart now" lets every server's running calls finish, for 30 s in total. If a call
    is still running then, it refuses and says so, rather than proceeding. Cutting off a
    call Claude is waiting for is what UPDATES.md §3 sets out to avoid. Otherwise it
    stops the hub, installs and restarts.
- **What's new.**
  - `whats-new.json` is written for each release by `scripts/whats-new.mjs`. For each
    `v*` tag up to the one being built, newest first and at most 20, it reads changelogen
    between that tag and the one before, with `--hideAuthorEmail` and the gitmoji
    stripped. The new features come from "Enhancements" and the fixes from "Fixes".
  - It is compiled into the binary (`include_str!`) instead of shipping as a Tauri
    resource: nothing to find at runtime, and nothing that can go missing. The committed
    file is empty; the release workflow writes the real one before the build.
  - Highlights come from an optional hand-written `release-notes/<version>.md`, not
    from a `## Highlights` block in `CHANGELOG.md`, which is generated and would lose a
    hand edit. The same highlights open the GitHub Release text. CI checks every such
    file.
  - Until M6.2 brings the help, a link is `app://<route>` only; `help://` fails the
    check.
  - A fresh install sets `lastSeenVersion` to its own version. After an update, a small
    card offers What's new and blocks nothing. Opening the page or waving the card away
    both count as seen.

**Open.**
- **The `release` environment** with a `v*` tag rule and the secrets
  `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` are for the
  maintainer to set up.
- `v0.1.0-alpha.1` has no updater. Its installs need one update by hand.

**Consequences.**
- From the first release with the key, a stable or pre-release install updates itself on
  Windows, macOS and as an AppImage, with every artifact checked against the key the app
  carries.
- Losing the updater key still strands every install (UPDATES.md §4).
- A pre-release tag needs no other switch: a `-` in the version makes it a GitHub
  pre-release.

---

## ADR-0054 — The docs site, the help as data, and the troubleshooting index (M6.2)

**Status:** accepted · 2026-12-15 · amends ADR-0013, ADR-0051, DOCS.md §1, §2, §3, §5, §6, FRONTEND.md §1, §2, CATALOG.md §7, DATA-MODEL.md §11, UPDATES.md §5, BACKEND.md §4

**Context.** M6.2 brings the docs site, the offline help and the error index (DOCS.md).
Several things the specs describe do not fit what exists:
- DOCS.md §3 ships the help as HTML fragments, to be rendered "never with a raw-HTML
  sink". Rendering HTML in Vue without one means parsing it again in the app.
- DOCS.md §6 asks for an anchor per variant of a `HubError` enum. No such enum exists.
  The app shows the IPC `ErrorCode` in its error messages and the `ServerStatus` on
  every server.
- GitHub Pages serves one site per repository, and the catalog workflow already
  deploys to it (ADR-0051).
- The page tree in DOCS.md §4 is about 25 pages; the release needs the ones the app
  links to and the ones a stranger needs.

**Decision.**
- **Pages in two steps.**
  - M6.2 writes the core pages: the start page, Getting started (install, connect
    Claude, first server), Credentials, Unreachable servers, Account lockout, Updating,
    Troubleshooting, the catalog page and one page per catalog entry, Security and
    Privacy.
  - The rest of DOCS.md §4 comes with the README in M6.4.
- **The site.**
  - `docs/` is a pnpm workspace package: Nuxt 4, Nuxt Content 3 and Nuxt UI 4, the
    versions the app uses.
  - It has navigation, full-text search, a table of contents, and "Edit this page" on
    every page.
  - SQLite runs on Node's own `node:sqlite` (`experimental.sqliteConnector: native`),
    so no native module is compiled.
  - Folders and pages carry an ordering prefix (`2.guides/5.troubleshooting.md`), which
    the slug drops (`guides/troubleshooting`).
- **One Pages deployment.** `.github/workflows/catalog.yml` becomes
  `.github/workflows/pages.yml`.
  - The site is at the root, `https://miggi92.github.io/mcp-hub/`.
  - The signed catalog stays at `/catalog/index.json` and `/catalog/entries/`, next to
    the docs pages under `/catalog/`.
  - It checks the catalog, builds the help and the site on every pull request that
    touches either, and publishes both on main. A docs file where a catalog file goes
    fails the deploy.
- **The help is data, not HTML** (amends ADR-0013, DOCS.md §3).
  - `docs/scripts/build-help.mjs` parses each page with the parser the site uses
    (`@nuxtjs/mdc`). It writes the body as a compact tree: text is a string, an element
    is `[tag, attributes, ...children]`.
  - Only an allowlist of tags and attributes is written. Anything else fails the build,
    since the content is ours and a silently dropped element would be a bug.
  - The app renders the tree with `HelpBody`, which keeps the same allowlist: no
    `v-html` anywhere.
  - Output: `help/index.json` (pages, headings, and search sections with their tokens),
    `help/pages/<slug>.json` and `help/meta.json` (version, commit, commit date). The
    same Markdown gives the same bytes.
  - The files go into `app/public/help/` and ship in the app's static bundle, not as a
    Tauri resource. The help reads them from its own origin; nothing new is allowed in
    the CSP. `app/public/help/` is git-ignored, and the app's `generate` builds it
    first.
- **Links in the help.**
  - A link to another page or heading of the docs opens it in the help. The build
    fails if the page or heading does not exist.
  - Every other link must be `https`. The WebView opens nothing on the web: such a link
    is shown with its address to copy, as the update card does.
- **The troubleshooting index** (amends DOCS.md §6, BACKEND.md §4).
  - It has one entry per IPC `ErrorCode` (`### Error: hub stopped` →
    `#error-hub-stopped`).
  - It has one entry per server state that needs the person or explains why a server
    does not serve: Unreachable, Failed, Degraded, NeedsAuth, AuthBlocked, NeedsUnlock
    (`#state-needs-auth`).
  - A test in `src-tauri` (`help.rs`) reads every variant's name from the type itself
    through ts-rs. It fails when an entry is missing, or when a new state is not sorted
    into "needs help" or "explains itself".
  - The app links there from every error toast and from the server card. Turning the
    core's errors into a `HubError` enum stays as BACKEND.md §4 describes it; the index
    follows the codes the person actually sees.
- **The catalog's docsSlug** must name a page. `build-help` checks every entry of
  `catalog/index.json`, which resolves the open half of ADR-0051's docsSlug check. An
  entry's page lives in `docs/content/3.catalog/<id>.md`. The app links an entry to its
  page when the bundled help has it.
- **`help://` links** are allowed in release-note highlights from now on. The release
  check requires the page to exist (amends DATA-MODEL.md §11, UPDATES.md §5).

**Consequences.**
- A dead link, a missing catalog page or an undocumented error code fails CI, not a user.
- The help is about 100 KB of JSON and is read only when it is opened.
- In-app search is a prefix match over tokens, which is enough for a few dozen pages.
- The site and the help render the same Markdown with different components, so a visual
  check of both belongs in the release checklist, as ADR-0013 says.

---

## ADR-0055 — Signing in to remote servers with OAuth (M6.3)

**Status:** accepted · 2026-12-15 · amends ADR-0035, ADR-0039, DATA-MODEL.md §3.1, BACKEND.md §2, SECURITY.md §6, ARCHITECTURE.md §3.5, FRONTEND.md §4, DOCS.md §4

**Context.** M6.3 makes `auth.kind: "oauth"` run (ARCHITECTURE.md §3.5, SECURITY.md §6).
Until now it validated but failed once, saying it arrives later (ADR-0035). Several
details were open:
- rmcp 3.12 has an OAuth client: discovery, dynamic registration, PKCE, code exchange
  and refresh. It needs an HTTP client and a credential store, and the hub has its own
  rules for both.
- A sign-in holds an access token, a refresh token, the client ID and the
  authorization server's endpoints. Together these are often longer than one Windows
  Credential Manager entry, which takes 2560 bytes, about 1280 characters.
- SECURITY.md §6 says the sign-in opens "in the user's real browser". The app has never
  opened anything; it shows addresses to copy.
- Some authorization servers do not register clients themselves.
- A remote server's 401 blocks it after one attempt (ADR-0035), so that a wrong
  password cannot lock an account. That was written for a header credential.

**Decision.**
- **rmcp does the protocol**, with rmcp's `auth` feature, `oauth2` 5 and no new TLS stack:
  - discovery: protected resource metadata (RFC 9728), then the authorization server's
    metadata (RFC 8414 or OpenID Connect);
  - dynamic client registration, as `mcp-hub`, application type `native`;
  - the authorization code flow with PKCE S256. rmcp refuses a server without it;
  - the `resource` indicator, the code exchange, and refresh ahead of expiry.
- **The hub's HTTP client** carries every request to an authorization server:
  - the same TLS as remote servers: rustls on ring with the system trust store, and the
    system proxy;
  - `https` only. Plain `http` is allowed only when the MCP server itself is on this
    machine, and then only to a loopback address;
  - redirects stay within one origin, or are not followed where rmcp asks;
  - answers are capped at 1 MiB and requests time out after 30 s;
  - discovered endpoints are checked against the same rule before they are used, and
    so is the authorization address before it is opened.
- **`auth.authorizationServer`**, when set, is the issuer whose metadata the hub reads
  instead of discovering it. Metadata that names another issuer is refused.
- **The redirect** is a listener on `127.0.0.1`, on a port the system picks, for one
  sign-in only. The redirect URI is `http://127.0.0.1:<port>/callback`.
  - Each connection is read on its own, so a browser's idle preconnect holds nothing up.
  - Requests are capped at 8 KiB and 10 s. Anything other than `GET /callback` gets a
    404 or 405 and is not counted.
  - The first `GET /callback` closes the listener. Its `state` must equal the one in
    the authorization address; otherwise the sign-in stops and says so. rmcp checks it
    once more against its own store.
  - An `error` answer stops the sign-in with the code and, cut to one line, the
    provider's description.
  - The browser gets a fixed page under `Content-Security-Policy: default-src 'none'`.
    Nothing from the request is echoed back.
  - A sign-in that gets no answer ends after 10 minutes. Starting another for the same
    server cancels the first, and so does the hub shutting down.
- **The browser.** The app opens the authorization address with `tauri-plugin-opener`'s
  `open_url`, called from Rust:
  - the plugin is not registered, so the WebView gains no command and no permission;
  - on Windows it uses ShellExecute, elsewhere the system's opener, never a shell;
  - the address is also shown on the server's card to copy, for when no browser opens.
- **Where the sign-in is kept.** One secret under the server's `auth.tokenRef`, which
  the form sets to `<serverId>/oauth`. It holds a versioned JSON envelope: the
  authorization server's metadata and rmcp's stored credentials (client ID, tokens,
  granted scopes, issuer).
  - A start needs no discovery and no network beyond the server and its token endpoint.
  - A refreshed token goes straight back to the store.
  - A run's redactor masks the tokens inside the envelope, not the envelope.
  - A header that refers to the same secret is refused at validation.
- **Long values in the keychain** (amends ADR-0039). The keychain store keeps a value
  longer than 1200 UTF-16 units in parts:
  - the first entry holds a mark and the number of parts;
  - the parts are entries `<reference>#<n>`, at most 64. A reference cannot hold `#`,
    so no reference names a part;
  - parts are written first, so a reader finds the value from before until the first
    entry names the new parts. Parts no longer needed are deleted;
  - a value that begins with the mark is always kept in parts, so it is never mistaken
    for one;
  - the file vault is unchanged; it has no such limit.
- **`auth.clientId`** (new, optional) names a client registered with the provider
  beforehand. It is only for `oauth`: 1 to 256 characters, no spaces. It is a public
  client: there is no client secret, as SECURITY.md §6 says. Scopes are words without
  spaces.
- **`NeedsAuth`** (amends ADR-0035's classification for OAuth servers):
  - A server that signs in with OAuth and holds no usable sign-in waits in `NeedsAuth`
    before anything is probed or sent. This covers no secret, an envelope the hub
    cannot read, and no tokens in it.
  - A 401 or 403, or a refresh the provider refuses, sends it back to `NeedsAuth`. rmcp
    first tries one refresh and one retry.
  - None of this counts towards the login budget, and none of it blocks. The hub never
    sends a password, and a refused token locks no account. An OAuth token therefore
    no longer makes a server "have credentials" for ADR-0034; headers and bearer tokens
    still do.
  - A refresh that fails for another reason, such as the network or the store, is an
    ordinary failure with backoff.
  - `NeedsAuth` is left by signing in. A completed sign-in restarts the server and
    lifts a login block it carried from before, since signing in is the person's own
    act.
- **The app**:
  - commands `servers_sign_in`, which returns the address and whether a browser
    opened, and `servers_sign_in_cancel`;
  - `signingIn` on a server's summary;
  - a new IPC error code `signIn`, documented under "Error: sign in";
  - the form gains "Sign in with OAuth", scopes and client ID. Switching OAuth off,
    or to it from a bearer token, deletes the secret the entry no longer refers to;
  - an unfinished sign-in's error shows on the card under the sign-in action.
- **Docs.** A guide, `guides/sign-in.md`, and the troubleshooting entries for
  `needs auth` and `sign in`. The troubleshooting page moves to the end of the guides
  (`9.troubleshooting.md`); its slug is unchanged.

**Consequences.**
- A remote server that wants a sign-in works with no token handling by the person, and
  its tokens never touch `config.json` or the WebView.
- Each sign-in registers a new client when no `clientId` is set, because the redirect
  port differs per sign-in. Providers that keep every registration accumulate
  them. A fixed port would avoid that but could collide; this is revisited if it proves
  a problem.
- The address bar shows the provider, but the hub cannot show its certificate. Checking
  it is the browser's job, which is why the sign-in is never in a WebView.
- rmcp's address filtering for discovered endpoints is replaced by the https rule.
  A malicious server can make the hub request metadata from any https host, but cannot
  reach plain-http services on the network.
- A provider that refuses loopback redirects on arbitrary ports (RFC 8252 §7.3 asks
  them to accept any port) cannot be used.

---

## ADR-0056 — README, contributing, the rest of the docs, and the security pass (M6.4)

**Status:** accepted · 2026-12-15 · amends ADR-0054, DOCS.md §4, AGENTS.md §3, §5, DATA-MODEL.md intro, §3, §7, CATALOG.md §1, §2, §4, BACKEND.md §1, FRONTEND.md §2, ROADMAP.md M6 · amended by ADR-0065 (OQ-8 resolved)

**Context.** M6.4 closes M6 (ADR-0053): the README, CONTRIBUTING, issue templates, the
pages of DOCS.md §4 that M6.2 left out (ADR-0054), and a security pass against the
SECURITY.md §12 checklist. Some details were open:
- DOCS.md §4 has eleven guides. With one-digit ordering prefixes the site and the help
  sort `10.` before `2.`.
- DOCS.md §4 says the catalog schema page is generated from a JSON Schema. The catalog
  has no JSON Schema; its shape is the Rust model and the checks of `catalog-tool`.
- GitHub reads a security policy from `SECURITY.md` in the root, `docs/` or `.github/`.
  `.agents/SECURITY.md` is the threat model for builders, not a policy for reporters.
- AGENTS.md §5 still described the specification phase.
- Writing the reference pages from the code turned up places where the specs no longer
  describe it.

**Decision.**
- **README** as DOCS.md §8 says: what mcp-hub is, install links, a three-step quick
  start, the docs site and the honest status (alpha, unsigned installers, servers not
  sandboxed). No screenshot until DOCS.md §7's light and dark screenshots exist; a
  stale or missing one is worse than none.
- **CONTRIBUTING.md** points to `.agents/AGENTS.md` and repeats its rules for people:
  specs lead code, secrets, untrusted downstream, no shells, no automatic credential
  retries. It lists the setup, the checks CI runs, the generated types, the
  troubleshooting rule, and the pull request title as the changelog entry.
- **Reporting vulnerabilities:** `.github/SECURITY.md`, through GitHub's private
  vulnerability reporting, which is switched on for the repository. Only the latest
  release gets fixes; the servers a person adds are out of scope, a harmful catalog
  entry is in scope.
- **Issue forms** for bugs, ideas and catalog entries; blank issues are off, and the
  chooser links the private report and the docs. The bug form asks for no secret and
  says what the diagnostics bundle holds. A pull request template carries the checks
  of AGENTS.md §3 and §4.
- **The rest of DOCS.md §4:**
  - guides: adding a server by hand, templates, enabling and disabling, testing
    tools, the call log;
  - `reference/`: configuration, catalog schema, hub tools, CLI;
  - `catalog/contributing`, `about/faq`.
- **Ordering prefixes** in `2.guides/` have two digits (`01.` … `10.`), so every
  sort agrees. Troubleshooting is `99.troubleshooting.md`, so it stays last and keeps
  its path when guides are added. `5.about/` follows the new `4.reference/`. Slugs do
  not change.
- **The catalog schema page is written by hand** from the catalog model and
  `catalog-tool`'s checks, and says so. It becomes generated if the catalog gets a
  JSON Schema.
- **The Pages workflow checks the docs for email addresses**, as the release workflow
  checks the release notes: the site and the help are published (ADR-0027).
- **The specs follow the code** where writing the reference showed they differ, and
  the code is what was meant:
  - the WebView's types come from ts-rs (ADR-0040), not through JSON Schema;
  - a long exposed name keeps the start of the original and appends a hash; `hub_*`
    is safe because the alias `hub` is refused;
  - `restart.maxAuthFailures` counts failures the hub cannot tell from a failed login;
    a recognised one blocks at once;
  - `capabilityFilter`, `limits.maxResponseBytes` and `settings.endpoint` are read and
    validated but not used yet, and the configuration reference says so;
  - the catalog has no icons yet;
  - placeholders are also substituted in `cwd` and the probe's `host`, `port` and
    `url`;
  - FRONTEND.md §2 lists `/templates` once, and the last server tab is "Login".
- **UI texts that promised something else**: a `lazy` server starts when the first
  client connects, not at its first call; the export saves every call of the log,
  including those the filters hide.
- **Raised, not settled:** JSON Schemas for config and catalog (OQ-7), and
  `mcp-hub-secrets`, which the app names but the installers do not ship (OQ-8,
  resolved by ADR-0065: the messages name the app).
- **The security pass** walked SECURITY.md §12 over the whole code base, the Tauri
  capabilities and CSP, the signature checks and the workflows. Its findings are
  fixed in their own pull requests, each with its tests and, where a rule changes, its
  ADR. None of them is recorded here before it is fixed.

**Consequences.**
- Every page DOCS.md §4 lists exists. A page is added by giving it the next free
  prefix in its folder.
- The catalog schema page can drift from the model. `catalog-tool` remains the check
  that counts; the page is updated with any change to the entry format.
- `main` is not yet protected as ROADMAP.md M0 asks: the repository allows merge
  commits, and its ruleset requires neither a pull request nor a passing check. That
  is a repository setting for the maintainer, raised with this step.

---

## ADR-0057 — Findings of the security pass (M6.4) fixed for beta.2

**Status:** accepted · 2026-12-16 · amends ADR-0034, ADR-0035, ADR-0038, ADR-0039, ADR-0053, ADR-0055, BACKEND.md §2, SECURITY.md §2, §6, §7, §10, DATA-MODEL.md §3, UPDATES.md

**Context.** The security pass of ADR-0056 walked SECURITY.md §12 over the code, the
capabilities and the workflows. ADR-0056 held its findings back until they were fixed.
This records the rules they change.

**Decision.**
- **A refused login while a remote server runs blocks it at once.** A `401` or `403`
  in answer to a call or a health check is a refused login, as at the start
  (ADR-0035). The first one blocks the server, and no further request reaches it, so a
  revoked key is not sent over and over until a missed-ping count trips. An OAuth
  server asks for a new sign-in instead and counts nothing (ADR-0055). Calls in flight
  when the block comes end with an error that names the HTTP status and not the
  credential.
- **Only what a login is made of lifts a block.** That is a process's arguments and
  environment, and a remote server's URL, headers and auth, as ADR-0034 listed. A
  change of the transport's kind counts as well. A new command or working directory
  does not: it leaves the same credential, and the UI's "try again" is the way to
  spend one more attempt on purpose. The hub's messages no longer name the command.
- **An OAuth answer counts only with the sign-in's state.** The loopback listener
  checks the state before anything else, an error answer included. Another program on
  this machine that finds the port cannot end a sign-in, or put words of its own into
  its message.
- **A URL is shown without its query, fragment and user info wherever an error names
  it.** HTTP errors name the request's full URL. A hosted MCP server may carry its key
  in the query. Error texts that reach `lastError`, `hub_status`, the UI and the logs
  go through `shown_url`. The diagnostics bundle does the same to the log it includes,
  where rmcp logs its own errors with the URL.
- **The `http` probe sends `HEAD /`**, never the configured path. It does not check the
  certificate (ADR-0034), and a path can hold a key as a query can. Any answer still
  means reachable.
- **`hub_describe_server` shows arguments as the UI does:** the value after a
  credential-looking flag is hidden.
- **A header is a credential by the same words as an `env` name** (ADR-0039): one
  whose name contains `PASSWORD`, `PASSWD`, `TOKEN`, `SECRET`, `KEY`, `CREDENTIAL` or
  `AUTH`, in any case, plus `Cookie` and `Proxy-Authorization`. So `X-Auth-Token`,
  `Api-Key` and `PRIVATE-TOKEN` are masked, warned about and offered to the secret
  store as `Authorization` is.
- **Plain `http` is allowed to `localhost`, `127.0.0.0/8` and `::1` only.** A name
  under `.localhost` is not this machine to the hub. Windows resolves it through DNS,
  and a resolver can answer with any address.
- **OAuth metadata is read up to its cap and no further**, as every other answer of an
  authorization server is.
- **Workflow hardening:**
  - CI declares `contents: read`.
  - The jobs that write or hold a key check out without keeping the token: the release
    publish job and the Pages deploy job build tools, which run dependencies' build
    scripts.
  - The signing job installs without install scripts: no dependency's own code runs
    next to the updater key (ADR-0053).
  - Third-party actions are pinned to a commit. Renovate keeps every action pinned and
    updates the pins (`helpers:pinGitHubActionDigests`), which UPDATES.md already lets
    it automerge.

**Consequences.**
- A server whose key is revoked while it runs is blocked on the first refused request
  instead of after the missed-ping budget. The person fixes the key or presses "try
  again".
- Moving a blocked server to another working directory or command no longer lets it
  try the same credential again.
- A header that only looks like a credential is masked too. That is the side the
  masking errs on everywhere (ADR-0039).
- A `*.localhost` server needs `https` or a loopback address.
- Bumping a pinned action is a Renovate pull request like any other.

---

## ADR-0058 — Logo and theme colours

**Status:** accepted · 2026-12-16 · amends FRONTEND.md §6

**Context.** The app used Nuxt UI's default colours, whose green `primary` is the same
hue as `success`, so a primary button looked like a ready server. The project had an
app icon but no logo for the docs, the README or the app itself.

**Decision.**
- **The logo is "merge":** three servers whose lines run together into one hub, and
  from it one line up to the client. It says what the hub does: many servers behind one
  endpoint. The sources live in `build-assets/`: `logo.svg` (the app icon, on its dark
  square), `logo-mark.svg` (the mark alone, for light surfaces), `logo-small.svg` (16
  to 32 pixels, fewer strokes), `logo-wordmark.svg` (mark and name, for light
  surfaces) and `logo-wordmark-dark.svg` (the same for dark ones). The wordmark's
  name is set in Noto Sans Bold (Apache License 2.0) and converted to paths, so it
  looks the same everywhere and needs no font.
- **The theme takes its colours from the logo.** `app/app/assets/css/theme.css`
  defines three palettes and `app/app/app.config.ts` maps Nuxt UI's colours onto them:
  - `primary` is `hub`, the blue of the hub.
  - `success` is `mint`, the green of the servers. Mint means a server is up and is
    used for nothing else.
  - `info` is Tailwind's `sky`, not blue, so a server that is starting does not look
    like a primary action.
  - `neutral` is `ink`, a cool grey whose 900 is the icon's background. The dark mode's
    background and the app icon are one colour.
  - `warning` and `error` keep Nuxt UI's defaults.

**Consequences.**
- Primary actions and the "ready" state no longer share a hue.
- A new colour in the UI goes through these names, not a raw Tailwind colour.
- The Tauri icons are made from the logo. `build-assets/icon-source.png` is
  `logo.svg` at 1024 pixels, and `pnpm tauri icon` makes `src-tauri/icons` from it.
  The 16, 24 and 32 pixel images (in `icon.ico`, `32x32.png` and
  `Square30x30Logo.png`) come from `logo-small.svg` instead, because the full mark
  blurs at that size. `tauri icon` cannot mix sources, so after a run those three
  are replaced by hand. The tray uses the window icon and needs nothing of its own.
- The app shows the mark next to the dashboard's heading, through `HubLogo`. It is
  drawn inline, not loaded as a file, so it takes the icon's colours in dark mode and
  the mark's on light surfaces, and it is hidden from screen readers: the heading
  names the page.
- The docs site imports the same `theme.css` and maps the colours the same way in
  `docs/app/app.config.ts`, so site and app look alike. Its header shows the mark
  through the app's own `HubLogo`. The Pages workflow runs when `theme.css` or
  `HubLogo.vue` changes. Its favicon is `logo-small.svg`, with a 32 pixel PNG for
  browsers without SVG icons.

---

## ADR-0059 — An update's release notes shown as formatted text

**Status:** accepted · 2026-12-16 · amends UPDATES.md §3, BACKEND.md §1

**Context.** The update card in Settings showed an available version's release notes
as plain text, so its Markdown (`## Safer with your accounts`, list markers, links)
was shown as written. The notes come from the release's update manifest. The
manifest is fetched over HTTPS but is not signed: its text is input from the
network. The help already shows Markdown safely, but it is converted when the app is
built (ADR-0054); release notes arrive while the app runs.

**Decision.**
- **The backend parses the notes**, with `pulldown-cmark`, into a tree of text and
  elements. The update DTO carries that tree instead of the Markdown.
- **Only what the help renderer allows survives:**
  - paragraphs, headings, lists, emphasis, inline code, code blocks, quotes, rules
    and tables;
  - links to `https` addresses. Any other link keeps its text and loses its target;
  - nothing of raw HTML, not even as text, and no images: an image shows its alt
    text.

  The help's renderer makes a Vue element of each node and allows only its own tags
  and attributes, so a tag that got through the parser by mistake still becomes no
  markup. There is no `v-html` on either path.
- **Headings are lowered** so the notes sit under the card's title: `#` and `##`
  become `h3`, deeper ones `h4`.
- **The notes are cut at 64 KiB** before parsing, at a character boundary.
- **A link is not opened from the card.** As in the help, an `https` address is
  shown and can be copied, because the WebView opens nothing outside the app.

**Consequences.**
- The card shows the highlights and the changelog of a release as they read on
  GitHub, without the WebView parsing anything.
- `pulldown-cmark` is a new dependency of hub-core, without its default features (no
  HTML output).

---

## ADR-0060 — Groups in the catalog, and the SAP entries of sap-mcp-servers

**Status:** accepted · 2026-12-16 · amends CATALOG.md §2, §7

**Context.** The catalog showed its entries as one flat list. The index already gives
each entry `categories`, but they were free words that only the search used. A person
looking for "the SAP ones" or "what works on my computer" had to know what to type.
The user asked for groups such as SAP and "PC", and for the SAP Notes, SAP Business
Accelerator Hub and SAP Road Map Explorer servers of `marianfoo/sap-mcp-servers`.

**Decision.**
- **A fixed list of groups**, in this order: `sap`, `local` (this computer),
  `development`, `web`, `data`, `productivity`, `other`. It is `catalog::GROUPS` in
  hub-core, the one place it is defined.
- **An entry's group is the first of its categories that names a group**, compared
  without case. An entry with none is in `other`, as a local template is until it gets
  categories. The other categories stay free words for the search.
- **The backend says the group.** Each listed entry carries its `group`, and the list
  carries the groups it holds, in the order above. The app shows a heading per group and
  buttons to narrow the list to one. It only labels the ids, and shows an id it has no
  label for as it is, so a group added later does not need an app update to appear.
- **CI requires every official entry to name its group** (`mcp-hub-catalog check`), so
  no entry lands in `other` by accident. `sap-abap-adt` is `sap`, `filesystem` is
  `local`.
- **The three SAP entries** run `sap-note-search-mcp`, `sap-api-hub-mcp` and
  `sap-roadmap-mcp` with npx. They are alike:
  - parameters: the alias, the SAP user, the password as a secret, and whether to show
    the browser at sign-in (`HEADFUL`), off by default;
  - the reachability check is a TLS handshake with the service's own host
    (`me.sap.com`, `api.sap.com`, `roadmaps.sap.com`);
  - a failed sign-in is recognised by the line the servers' shared sign-in module
    writes, `… authentication failed: …`, and by the two messages of an interactive
    sign-in that cannot finish. Each blocks the server at once (ADR-0038);
  - no `lockoutAfterAttempts`: how many attempts an SAP account tolerates is not
    documented by these servers, and the entry does not guess;
  - they start lazily, and a call may take four minutes, since a first sign-in with a
    second factor waits up to three.
- **One sign-in for all three is already what the servers do.** They share the browser
  state in `~/.sap-mcp/sso-storage-state.json`. The docs pages say so. Entering the user
  and the password once for all three is a change of the hub, and is its own decision.

**Consequences.**
- An index entry's `categories` now means something to the app. Its first group-naming
  category decides where the entry is shown.
- A failure the servers log as `authentication failed` blocks the server even when its
  cause was not the password, for example a browser that could not be launched. That is
  the side the lockout rule errs on (ADR-0017). The person tries again once it is fixed.
- The SAP servers download Chromium for Playwright and run it with the user's rights, as
  every server runs (SECURITY.md §11).

---

## ADR-0061 — Accounts: one user and password for several servers, and one login block for them

**Status:** accepted · 2026-12-16 · amends ADR-0017, ADR-0034, ADR-0039, ADR-0047

**Context.** The SAP Notes, SAP Business Accelerator Hub and SAP Road Map Explorer servers
(ADR-0060) all sign in with the same SAP account. Each kept its own copy of the user and
the password. A new password had to be typed three times. Worse, a wrong one could be
tried three times, once per server, and SAP locks an account after a few failed logins.
The user asked to set the user and the password up once.

**Decision.**
- **An account** is a user and a password with a name, kept in `config.json` under
  `accounts` (DATA-MODEL.md §2.1). Its id is `acc_` and a ULID. The user is written in
  the file, and the password goes into the secret store under
  `account/<accountId>/password`. An account may name its `kind`, the service it signs
  in to, for example `sap-id` for the SAP ID service at accounts.sap.com. The catalog
  uses the kind to offer accounts that fit an entry.
- **A server uses an account through its values.** An env variable or header is linked
  to the account's user as `{ "kind": "literal", "value": "<user>", "account": "<id>" }`,
  and to its password as `{ "kind": "secret", "ref": "account/<id>/password" }`. A
  linked value is a complete value, so the supervisor starts a server with an account as
  it starts any other.
- **Changing an account changes every linked value in the same save.** The new user is
  written into each linked literal, and a new password raises the `revision` of each
  linked secret (ADR-0039). The supervisor sees changed environments: it restarts those
  servers and lifts their login blocks, as an edit of each would (ADR-0034). No new path
  in the supervisor restarts or unblocks for an account.
- **Servers that share a secret share a login block.** When a server is blocked after a
  failed login (ADR-0017, ADR-0038), every other enabled server that refers to one of
  the same secrets is blocked with it. That is recorded in `state.json` first; a running
  server is stopped and ends `AuthBlocked`. Its reason names the server whose login
  failed. The rule is about shared secret references, not about accounts, so it holds
  for any secret two servers share.
- **"Try again" lifts one server's block, not its siblings'.** Each try is one more
  attempt with the same password, and three servers lifted together could spend three.
  A new user or password for the account lifts every block at once, since it changes
  every linked value. Saving the same ones changes nothing.
- **The edit form shows a linked value as coming from its account**, and offers each
  account for a value. Typing a value of its own unlinks it. A server's secrets are
  deleted with the server; the account's password is not, as it belongs to no server.
- **An account cannot be deleted while a server uses it.** The settings list each
  account's servers.
- **A catalog entry may name an account** (`account` in CATALOG.md §3): its kind, and
  the parameters that are the user and the password. The install form offers the
  accounts of that kind, or to save the user and password it was given as a new
  account. With an account, an env variable or header that is exactly `${<user>}` is
  linked to the account's user, and the password parameter to its password. An update
  of the template (ADR-0049) keeps them linked. The three SAP entries name the kind
  `sap-id`.
- **`schemaVersion` becomes 2.** A version-1 app rejects a secret reference that does
  not start with a server id, so it could not load a file that uses an account. Under
  DATA-MODEL.md §8 that is breaking. The migration from 1 to 2 changes nothing, and an
  older app stops with its clear message instead of failing on a reference.
- **`mcp-hub-secrets set` refuses a value linked to an account** and says to change the
  account in the app. Changing it there restarts every server that uses it, which a
  change of one server's entry would not.

**Consequences.**
- A wrong SAP password costs one attempt, whichever of the three servers tries first.
  The others are stopped before they try.
- A server blocked because a sibling's login failed stays blocked until the account
  gets a new user or password, or the person tries that server again.
- After the update, an older mcp-hub cannot read the configuration any more, even one
  with no account.
- The user of an account is not a secret. It is in `config.json`, in each linked value,
  as a literal would be.
---

## ADR-0062 — Desktop notifications for an update, a blocked login and a sign-in

**Status:** accepted · 2026-12-16 · amends ADR-0019, ADR-0021

**Context.** mcp-hub mostly runs in the tray (ADR-0021). The things that need the
person happen while the window is closed: a server is blocked after a failed login, so
Claude loses its tools until someone acts; a remote server waits for a sign-in; a new
version is out. Today the app shows these only in its window, so nobody sees them until
they open it. The user asked for notifications.

**Decision.**
- **Three events**, each with its own setting in `settings.notifications`, all on by
  default (DATA-MODEL.md §2):
  - `loginBlocked`: a server moved to **Blocked after failed login**. Servers blocked
    together because they share a secret (ADR-0061) give one notification within two
    seconds: "sap-notes and 2 other servers were blocked".
  - `signInNeeded`: a server moved to **Needs sign-in** (ADR-0055).
  - `updateAvailable`: the automatic check found a version newer than this one. A
    check the person started shows its result in the window and notifies nothing.
- **Only a change seen while the app runs is notified.** The state each server has when
  the app starts following the hub, or when the hub restarts, is taken as known. A
  server that comes back to a block it already had (enabled again, or the hub started
  with the block persisted) is not notified again: no new login failed. An update is
  notified once per version; `state.json` remembers the last one (`lastNotifiedUpdate`),
  so the app's start at every login does not repeat it.
- **Not while the window is in front.** When the main window is visible and focused,
  the app already shows the change, and no notification is sent.
- **What a notification says.** A fixed title and text that name the server's alias, or
  the new version. Never the reason of a block, a log line or anything else a
  downstream server wrote: that text is untrusted (AGENTS.md §3), and a notification
  looks like the system speaking. Never a secret or a user name. The text is English,
  as the app is.
- **Sent from Rust only**, with `tauri-plugin-notification` (pinned `=2.8.1`). The
  WebView's capability does not change: it gets no notification permission. Clicking a
  notification does nothing on the desktop; the text says what to open.
- **Changed in Settings → Notifications**, three switches that apply at once.
  `settings.notifications` is a new object in a version-2 file; an mcp-hub without it
  keeps it as an unknown key, so the schema version stays 2.
- Where the operating system blocks notifications for mcp-hub, nothing is shown, and the
  app says nothing about it: the window still shows every one of these states.

**Consequences.**
- A blocked server is noticed while Claude still waits for its tools, not the next time
  someone opens the window.
- One more plugin in the shell, and no new permission for the WebView.
- Notification text is not translated; it follows the app when the app is.
- Not covered: a server that is merely unreachable or failed and is retried by itself
  (it recovers without the person), and the file vault waiting for its password at
  start (the app opens its window then anyway unless it starts in the tray; a later
  ADR may add it).

---

## ADR-0063 — GitHub Copilot in VS Code as a third client

**Status:** accepted · 2026-12-16 · amends ADR-0044, ADR-0006 · amended by ADR-0064 (the GitHub Copilot app and CLI)

**Context.** The `/clients` page installs the hub into Claude Desktop and Claude Code
(ADR-0044). The user asked for the same with GitHub Copilot. Copilot has several homes:
VS Code, Visual Studio, JetBrains IDEs and the Copilot CLI, each with its own file and
shape. VS Code is where most people use Copilot's agent mode, and since VS Code 1.102
it keeps user-level MCP servers in a file of their own, `mcp.json`, instead of
`settings.json`.

**Decision.**
- **A third client, VS Code (GitHub Copilot)**, id `vscode`. It goes through the same
  detect, plan, apply, snippet and import as the other two, with every rule of
  ADR-0044: preview first, the fingerprint check, the backup, the surgical edit of the
  one member, no repair.
- **Its file** is the default profile's `mcp.json` in VS Code's user folder:
  - Windows: `%APPDATA%\Code\User\mcp.json`;
  - macOS: `~/Library/Application Support/Code/User/mcp.json`;
  - Linux: `~/.config/Code/User/mcp.json`.

  VS Code counts as installed when its `User` folder exists. Another VS Code profile's
  `mcp.json`, VS Code Insiders, a workspace's `.vscode/mcp.json` and the other Copilot
  homes are not touched.
- **The entry** is the `mcp-hub` member of the file's top-level `servers` (not
  `mcpServers`): `{"type": "stdio", "command": "<bridge>", "args": []}`. The file's
  other keys, such as `inputs`, stay as they are. A missing file is created as
  `{"servers": {"mcp-hub": …}}`.
- **Comments.** VS Code reads `mcp.json` as JSON with comments. A file with comments or
  trailing commas does not parse as JSON, so it is left alone like any file that does
  not parse, and the page offers the snippet.
- **The snippet** is the JSON for the file; there is no command line to copy.
- **Importing** reads the file's `servers` the same way as `mcpServers`. A pasted block
  may also be `{"servers": {...}}`.
- The trait of ADR-0006 stays a table of kinds in `clients.rs`: each kind names its
  file, the key that holds the servers, and the shape of its entry.

**Consequences.**
- One click puts the hub into Copilot in VS Code, with the same diff as for Claude.
- VS Code notices the changed file and offers to start the server; nothing has to be
  restarted.
- A person with a commented `mcp.json`, or who uses Copilot elsewhere, copies the
  snippet by hand. Other Copilot homes can be added as further kinds when asked for.

---

## ADR-0064 — The GitHub Copilot app and CLI as a fourth client

**Status:** accepted · 2026-12-16 · amends ADR-0044, ADR-0063

**Context.** After ADR-0063 the user asked for the GitHub Copilot desktop app, which
their organization provides through GitHub Enterprise. On Windows it installs under
`%LOCALAPPDATA%\Programs\GitHub Copilot` and keeps its MCP servers in
`~/.copilot/mcp-config.json`, the same file the Copilot CLI reads. Its entries look like
`{"type": "stdio", "command": …, "args": […], "tools": ["*"]}` under `mcpServers`.
The app writes that file itself and, while it does, holds a lock on
`mcp-config.json.copilot-mcp.lock` beside it; the lock is free while the app runs idle.

**Decision.**
- **A fourth client, GitHub Copilot (app and CLI)**, id `copilot`, through the same
  detect, plan, apply, snippet and import as the others, with every rule of ADR-0044.
- **Its file** is `~/.copilot/mcp-config.json`. Copilot counts as installed when
  `~/.copilot` exists. A missing file is created.
- **The entry** is the `mcp-hub` member of `mcpServers`:
  `{"type": "stdio", "command": "<bridge>", "args": [], "tools": ["*"]}`. `tools`
  lets Copilot use every tool the hub offers; which servers those come from is decided
  in the hub.
- **The lock.** Applying a change takes an exclusive lock on
  `mcp-config.json.copilot-mcp.lock` (created if missing) before it reads the file again,
  and holds it until the write is read back. If Copilot holds it, the hub waits up to two
  seconds and then refuses with "Copilot is writing its config"; nothing is written. This
  is cooperation with an undocumented convention, observed rather than specified: the
  fingerprint check and the read-back stay the guard that does not depend on it.
- **No command to copy**: the snippet is the JSON for the file.
- **GitHub Enterprise** may turn off MCP servers for Copilot by policy. The hub cannot
  see that policy; with it off, the entry is in the file and Copilot ignores it. The
  docs say so.

**Consequences.**
- One click puts the hub into the Copilot app and the Copilot CLI at once, since they
  share the file.
- If GitHub changes the file's place, shape or lock, this client breaks or stops
  cooperating; the snippet still works by hand.

---

## ADR-0065 — The first stable release, 0.1.0

**Status:** accepted · 2026-12-16 · resolves OQ-8 · amends ADR-0039, ADR-0048, ADR-0053,
ADR-0056, UPDATES.md §2, §4, BACKEND.md §6, ROADMAP.md

**Context.** Four betas are out, and every feature the user asked for is merged. Before
the first stable version the documentation and the spec were checked against the code.
Four questions came up that the maintainer decided:

- OQ-8: the app's error for a missing secret names `mcp-hub-secrets set …`, but the
  installers do not ship that program.
- The release body lists the changes since the previous tag. For `v0.1.0` that is
  `v0.1.0-beta.4`, so the first stable release would describe almost nothing.
- UPDATES.md §4 calls code signing the first thing to add once other people install the
  app. A stable version is that moment.
- Some things only the maintainer can do: the repository's merge settings and ruleset
  (ADR-0027, ADR-0056), the offline backup of the updater key (UPDATES.md §4), and
  screenshots for the docs (DOCS.md §4).

**Decision.**
- **Version.** The first stable version is `0.1.0` (UPDATES.md §1: `0.x` until the
  config and catalog schemas are stable). It is tagged `v0.1.0`; the stable channel
  offers it, and so does the beta channel, since it is newer than every `0.1.0-beta.N`.
- **`mcp-hub-secrets` stays out of the installers.** Everything a user needs from it
  is in the app: a server's secrets in its form, an account's password in Settings,
  the store's move in Settings. A second program in every installer is more to build,
  sign and explain for what is left (a `.env` import and the orphan list). The error
  for a missing secret names the app instead: the server's form, or Settings, Accounts
  for an account's password. The program stays a developer tool, built from the
  repository (ADR-0039). OQ-8 is resolved.
- **Release notes of a stable version** compare with the previous *stable* tag, or the
  first commit when there is none. Pre-releases still compare with the tag before them.
  So `v0.1.0` lists every change since the start, about 80 entries, under its own
  highlights. What's new in the app is unchanged: it keeps one entry per tag, so an
  install that had the betas sees only what is new since its version.
- **Unsigned.** `0.1.0` ships without Microsoft or Apple code signing, like the betas.
  The install notes keep explaining SmartScreen and Gatekeeper. Code signing stays on
  the ROADMAP under "Later"; the updater signature (ADR-0053) is unaffected.
- **Left to the maintainer, not a blocker:** the merge settings and ruleset, the
  offline backup of the updater key, and the screenshots. They are not checked from the
  repository. Screenshots go to ROADMAP "Later"; until then the docs claim none.
- **Still open, not a blocker:** OQ-7 (JSON Schemas) and the AppImage bridge path of
  ADR-0048, which M6 did not settle. The install guide tells Linux users to take the
  `.deb` to install the hub into a client. Both move to ROADMAP "Later".

**Consequences.**
- The installers stay as they were; no message points at a program that is not there.
- Importing a `.env` file and listing orphaned secrets need a build of the repository.
- The first stable release body is long. Later stable bodies cover the betas since the
  stable before them, which is what a stable-only user has not seen.
- Windows and macOS still warn on the first start.

---

## ADR-0067 — `hub_search_catalog`: the catalog, readable from inside Claude

**Status:** accepted · 2026-12-18 · amends BACKEND.md §2 `server` · number follows
ADR-0066, which lands with the OAuth catalog entries

**Context.** A person asks Claude for something no installed server can do. Claude knows
neither which entries the catalog holds nor which of them is already installed, so it
guesses, or explains how to set up a server by hand, past the catalog and its
confirmation. The hub has the answer: the catalog the Catalog screen shows, held by
`Host::catalog()` and searched by `Catalog::search`.

Exposing more of the hub as MCP was weighed too, including a second MCP server built
with a Nuxt module. That needs a Nitro server, which the app (`ssr: false`) and the
docs (static) do not have, and it would add a second endpoint beside the hub's own.
Rejected: a hub tool, if any, belongs in `hub_tools`, served by the hub.

**Decision.**
- **One more meta tool, `hub_search_catalog`**, read-only like the others. Arguments:
  `query` (string, required; every word must match, case ignored, as in the UI's
  search) and `limit` (integer, 1–20, default 10).
- **It reads what is there.** The catalog in memory, from every enabled source,
  including local templates. A call never fetches an index or an entry: a model cannot
  make the hub go on the network.
- **Each result** carries `id`, `source`, `official`, `name`, `summary`, `categories`,
  `version`, the docs URL when the entry has a `docsSlug` and comes from the official
  source, and `installedAs`: the aliases of servers whose `origin` names this entry and
  source. The answer adds `total` matches, how many entries are skipped (not why), and
  one line saying how to install: in the app, Catalog, the entry's name.
- **Entries from every source are listed.** `official` is true only for the official
  source; an entry from a source someone added, or a local template, says `official:
  false`. Its name and summary are written by whoever runs that source, and the tool's
  description says that names and summaries come from catalog sources and are data.
- **It leaves out the template.** No command, arguments, URL, headers or parameters.
  With them, Claude could talk the person through setting the server up by hand, and
  the confirmation that shows the exact command (CATALOG.md §8) would be skipped.
- **Installing stays a user action** (BACKEND.md §2, SECURITY.md §5). The tool neither
  installs nor opens the install dialog.

**Consequences.**
- `Proxy` needs the catalog as well as the supervisor; the host hands it a way to read
  `Host::catalog()`.
- `docs/content/4.reference/` lists the tool with the others once it is built.
- Tests: a query matching nothing; the limit; an entry from an added source marked
  `official: false`; an installed entry naming its alias; no template field in the
  answer.
- A link that opens the entry in the app (for example `mcp-hub://catalog/<source>/<id>`)
  is wanted in place of the install line. It needs a URL scheme registered with the
  operating system, which is its own decision: OQ-9.

---

## ADR-0068 — Catalog entries that send a bearer token

**Status:** accepted · 2026-12-18 · amends ADR-0047, ADR-0049, ADR-0050, ADR-0055, CATALOG.md §2, §3, §4, §6, DATA-MODEL.md §3.1

**Context.** Many servers take a fixed token as `Authorization: Bearer <token>`. One is
the ADT MCP Server that ABAP Development Tools for Eclipse runs on
`http://localhost:<port>/mcp`, with a token Eclipse generates. A template cannot say
that today: a secret may only be the whole value of a header (ADR-0047), so
`"Bearer ${token}"` is refused, and a template has no `transport.auth`. Every server
rendered from a template gets `auth.kind` `none`.

The workaround is a secret header parameter whose value is `Bearer `, a space and the
token. The `sap-adt-eclipse` entry 1.0.0 ships with it. It is easy to get wrong: a pasted token without the prefix is refused with a 401
on the first request, and for a server that holds credentials that is a failed login
(ADR-0034).

A server set up by hand can already do it right: `auth.kind` `bearer` with a `tokenRef`
sends `Authorization: Bearer <token>`, and the hub sets the header itself (ADR-0039,
DATA-MODEL.md §3.1).

Ways considered:
- **A `bearer` transform**, `${token|bearer}`. Refused: a secret may not carry a
  transform (ADR-0047), and allowing one would open the rule that keeps secrets whole.
- **Strip or add the prefix at install.** Refused: the hub would be guessing at a
  credential's shape.
- **`transport.auth` `bearer` naming a secret parameter.** Taken.

**Decision.**
- **`transport.auth`** in an http template, `{ "kind": "bearer", "token": "<key>" }`,
  or `{ "kind": "none" }`, which is what an entry without it means.
  - `token` is the key of a parameter of the same template, a literal, not a
    placeholder. That parameter must be `type` `string`, `secret` and `required`.
  - The parameter is used by `auth` alone: a template that also places it in `url`,
    `headers`, `env` or `args` is invalid.
  - A template with `auth` `bearer` may not set an `Authorization` header. A server
    with both fails at start today; the template check refuses it earlier.
  - `token` is refused with `none`. Other kinds are refused until an ADR adds them;
    the field is shaped so that OAuth can be added beside `bearer`.
- **Rendering** copies `auth` and resolves `token` to the parameter. The confirmation
  shows `Authorization: Bearer ••••` with the parameter's label, so the person sees
  what is sent.
- **Installing** writes the token to the secret store under `<serverId>/bearer`, and
  sets the server's `auth` to `{ "kind": "bearer", "tokenRef": "<serverId>/bearer" }`.
  The person types the token alone. A value that starts with `Bearer ` (any case) is
  refused under the token's parameter with a message saying to leave the word out; the
  hub does not strip it silently.
- **The edit form** shows a bearer server's token as set or not set, and takes a new
  one, as it does a secret header. Without it a token could not be changed once
  installed, and Eclipse makes a new one each time its server is enabled again.
  ADR-0055's form kept a bearer token without showing it; it now has the field. The
  draft carries the token apart from `auth`: kept, or a new secret, refused with
  `oauth` on and refused with the scheme in front. Adding bearer to a server by hand
  stays out of the form: it is for servers that already send one.
- **A template update** (ADR-0049) that moves a server from a secret `Authorization`
  header to `auth` `bearer` cannot reuse the stored header value, which holds the
  prefix. The review asks for the token again; the old header secret is deleted once the
  update is taken, as the form already deletes a secret it no longer refers to
  (ADR-0055).
- **Saving a server as a template** (ADR-0050) turns `auth` `bearer` into a secret
  parameter `token` and `transport.auth` `{ "kind": "bearer", "token": "token" }`,
  without the value.
- **Schema version 2.** An entry with `transport.auth` must declare entry
  `schemaVersion` 2. An app that does not know the field reads past it, since templates
  allow unknown fields, and would install a server that sends no token. With 2, every
  released app skips the entry with "needs a newer version" (CATALOG.md §2) instead.
  Every other entry stays at 1. The index stays at 1 and is checked against a version
  of its own, so an index claiming 2 is still refused.
- **The login budget** is unchanged: a bearer token makes a server hold credentials
  (ADR-0034), a 401 counts once, and nothing retries it.

**Consequences.**
- `sap-adt-eclipse` 2.0.0 moves its `authorization` header parameter to a `token`
  parameter used by `auth` `bearer`, a major bump (CATALOG.md §7). Servers installed
  from 1.0.0 are offered the update and asked for the token once more. mcp-hub 0.1.0
  skips 2.0.0 and keeps its servers from 1.0.0 as they are.
- CATALOG.md §2 to §6, the catalog schema reference and the add-server guide describe
  the field. The `catalog-tool` check needs no change: it checks an entry as the app
  reads it. Template tests cover a missing, non-secret, optional, reused or placeholder
  `token`, an `Authorization` header next to `bearer`, and schema version 1.
- A template still cannot send a token under another header name or another scheme
  (`X-API-Key`, `Token <t>`). Those keep the whole-value secret header, which already
  fits them.
