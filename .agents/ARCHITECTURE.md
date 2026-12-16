# Architecture

mcp-hub is a local desktop application that sits between an MCP client (Claude Desktop,
Claude Code, GitHub Copilot in VS Code, the GitHub Copilot app and CLI) and any number
of downstream MCP servers. The client sees exactly one
MCP server — the hub — and the hub owns the lifecycle, credentials and capability
routing of everything behind it.

Read [DECISIONS.md](DECISIONS.md) first; this document describes the *what*, the ADRs
record the *why*.

---

## 1. System context

```
┌──────────────────┐        ┌──────────────────┐        ┌──────────────────────┐
│  Claude Desktop  │ stdio  │ mcp-hub-bridge   │  IPC   │                      │
│  Claude Code     ├───────►│  (tiny binary)   ├───────►│                      │
│  GitHub Copilot  │        │                  │        │      mcp-hub         │
└──────────────────┘        └──────────────────┘        │   (Tauri v2 app)     │
                                                        │                      │
┌──────────────────┐   streamable HTTP (loopback)       │                      │
│  any MCP client  ├ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ─ ►│                      │
└──────────────────┘   planned, not built (ADR-0025)    │                      │
                                                        └──────────┬───────────┘
┌──────────────────┐                                               │
│  Nuxt UI (WebView)│◄────────── Tauri IPC commands ────────────────┤
└──────────────────┘                                               │
                         ┌─────────────────────────────────────────┼──────────────┐
                         │                     │                   │              │
                    stdio child           HTTP/SSE            HTTP/SSE       OS keychain
                   ┌───────────┐        ┌───────────┐       ┌───────────┐  ┌───────────┐
                   │ server A  │        │ server B  │       │ server C  │  │  secrets  │
                   │ (npx ...) │        │ (remote)  │       │ (remote)  │  │           │
                   └───────────┘        └───────────┘       └───────────┘  └───────────┘
```

External services the app talks to, all over HTTPS and all optional at runtime:

| Service | Purpose | Failure mode |
|---|---|---|
| GitHub Releases | auto-update manifest + signed artifacts (ADR-0010) | silent no-op, app keeps running |
| GitHub Pages | catalog manifest, docs site (ADR-0011, ADR-0013) | cached copy is used |
| Downstream remote MCP servers | the actual tools | that server goes `Failed`, others unaffected |
| OAuth authorization servers | tokens for remote servers | that server stays unauthenticated |

---

## 2. Components

### 2.1 Hub Core (Rust)

The whole domain lives here and has no knowledge of Tauri, the WebView or any
particular client. It is a library crate so it can be unit-tested and driven from a
headless harness.

The modules of `crates/hub-core/src/`, grouped by what they do. BACKEND.md §2 uses a
few logical names (`aggregator`, `server`, `transport`) and says which of these files
holds each.

| Module | Responsibility |
|---|---|
| `config` | Load, validate, migrate and atomically persist `config.json`; follow edits to it while the hub runs (ADR-0032). |
| `registry` | The in-memory set of configured servers plus their live state. Single source of truth at runtime. |
| `supervisor` | Spawn, health-check, restart and stop downstream servers. One supervisor task per server. Blocks servers that share a secret together (ADR-0061). |
| `launch` | Resolve a configured command to the program that runs: `PATH`/`PATHEXT` lookup, npm `.cmd` shims read instead of run, every other batch or script file refused (ADR-0030). |
| `downstream`, `remote` | MCP client side (`rmcp`) towards one downstream server: a process on stdio, or a remote server over streamable HTTP. Handshake, capability discovery, request forwarding. |
| `proxy` | MCP server side (`rmcp`): what the client talks to. Merges downstream capabilities into one namespaced view, routes incoming calls to the right server and emits `list_changed`. |
| `naming` | The naming rules of ADR-0007. |
| `hub_tools` | The `hub_*` meta tools. |
| `hub` | The IPC listener for the bridge (ADR-0029). The loopback HTTP endpoint (ADR-0025) is planned, not built. |
| `sessions` | The clients connected right now, in memory only. |
| `secrets`, `vault`, `redact` | `SecretStore` trait, keychain and file-vault implementations, secret-reference resolution; redaction at capture. |
| `secrets_admin` | What `mcp-hub-secrets` does to `config.json` and the store. |
| `accounts` | A user and a password with a name, used by several servers through linked values (ADR-0061). |
| `server_admin` | Adding, changing and removing a server from the app's form. |
| `auth` | Telling a failed login from any other failure (ADR-0017, ADR-0034). |
| `oauth` | OAuth 2.1 for remote servers: discovery, dynamic client registration, PKCE, loopback redirect, refresh (ADR-0055). |
| `probe` | Credential-free reachability checks and the re-probe schedule for `Unreachable` servers. |
| `state` | `state.json`: auth blocks and the few flags that survive a restart. |
| `catalog` | Fetch, cache, validate catalog sources; render templates into server configs; local templates. |
| `clients`, `json_edit` | Detect installed MCP clients, read their config, write the hub entry as a surgical edit, produce copy-paste snippets. |
| `calls`, `call_files` | The bounded call log: one record per request/response pair, at a capture level the user controls, and its files on disk. |
| `manual`, `saved_calls`, `schema_check` | Calls made by hand from the app, saved calls, and the schema check before a call. |
| `logs`, `diagnostics` | The file log's files, and the diagnostics bundle. |
| `notices` | Which state changes are worth a desktop notification, and what it says (ADR-0062). |
| `updates`, `whats_new`, `markdown` | Which release the updater offers, What's new, and release notes as data the WebView can show (ADR-0053, ADR-0059). |
| `host` | The whole hub started as one thing, in the order of §3.1, and stopped again; the app and the development hub both use it (ADR-0040). |
| `ids` | Identifiers that are stored and never change. |

### 2.2 Tauri shell

Thin. Owns the window, the tray, autostart, the updater plugin, the desktop
notifications (`notify.rs`, ADR-0062), and exposes the core to the WebView as IPC
commands. It contains no business logic — a command validates
its input, calls into the core and maps the result.

### 2.3 Nuxt frontend

Static SPA in the WebView. Talks only to Tauri IPC commands and subscribes to core
events. See [FRONTEND.md](FRONTEND.md).

### 2.4 `mcp-hub-bridge`

A separate, deliberately tiny Rust binary shipped alongside the app. Reads the hub's
runtime descriptor, connects to the IPC endpoint, and pipes JSON-RPC frames in both
directions. It holds no configuration and no secrets of its own: it reads the per-run
token from the descriptor at every start, so rotation costs nothing. If the hub is not
running, it can start it — it resolves the hub binary relative to its own location, since
the two ship together — and waits with a bounded timeout, then fails with a message that
tells the user what to do. When the client closes stdin, the bridge gives the hub up to
2 seconds to finish, then hangs up, so the session ends on every platform (ADR-0037).

---

## 3. Key flows

### 3.1 Hub startup

1. Load `config.json`; on a schema mismatch, run migrations and back up the old file.
2. Open the secret store. If the file vault is in use and locked, the hub starts in
   **locked** state: it serves the MCP endpoints but reports every server needing a
   secret as `NeedsUnlock` instead of failing them.
3. Bind the IPC endpoint. This bind is the single-instance lock (ADR-0026): if it
   fails, check whether the pid in `runtime.json` is alive, then either focus the running
   instance and exit, or clear the stale descriptor and continue. Then write the runtime
   descriptor — after a successful bind, never before, so it cannot advertise an endpoint
   that does not exist. Binding the HTTP listener on the configured port (default
   `7801`, ADR-0025) joins this step once that endpoint is built; it is planned, not
   built.
4. Restore auth blocks from `state.json`. A blocked server is *not* started, and its
   block is not reset by the restart (ADR-0017).
5. Probe, then start every server whose `startPolicy` is `eager` and which is enabled.
   `lazy` servers probe and start when the first client connects (ADR-0031); `manual`
   only on explicit action.
6. Mark ready, show the tray icon, check for updates and refresh the catalog in the
   background.

### 3.2 A tool call

1. Client sends `tools/call` with name `sapdev_GetTable`.
2. `aggregator` splits on the first `_`, resolves alias `sapdev` to a server, and
   recovers the original tool name from the mapping it built at discovery time (it does
   not re-split blindly — original names may contain underscores).
3. If the server is not serving (still starting, stopped, `Failed`, `Unreachable` or
   `AuthBlocked`), the call fails at once with a tool error that says which and why. It
   is not queued behind a start or a retry. A `Degraded` server still takes calls
   (ADR-0031).
4. Forward the call with the original name; stream progress notifications back,
   rewriting any ids that need namespacing.
5. On timeout or transport error, return a tool result with `isError: true` that names
   the server and the cause (ADR-0028), and mark the server `Degraded`. The hub never
   fabricates a result.
6. The whole exchange is written to the call log as one `CallRecord` at the server's
   capture level, whether it came from a client or from the tool runner.

### 3.3 Enable, disable, add, remove

Every one of these mutates the registry, persists config, and makes the aggregator
recompute its view. The app writes `config.json` and applies the change at once; an edit
of the file by hand is followed while the hub runs (ADR-0032). Adding a server by hand
saves it and shows its start, with no test start of an unsaved draft (ADR-0041). If the exposed capability set changed, the hub emits
`notifications/tools/list_changed` (and the resource/prompt equivalents) to every
connected client. Disabling stops the child process. In-flight calls drain for
`drainGraceMs` when the user initiated the stop and are cancelled immediately when the
server crashed or failed a health check; either way a cancelled call gets a JSON-RPC
error naming the server and the reason, never silence (ADR-0022).

### 3.4 Adding a server from the catalog

1. User picks a catalog entry and fills in its parameters.
2. UI shows a confirmation with the fully rendered command, args and env, with secret
   values masked, and the source the entry came from.
3. On confirm, secret-flagged parameters are written to the secret store; the server
   config, holding only references, is written to `config.json`.
4. The server is started and its handshake result shown inline, so a misconfiguration
   is visible immediately rather than at the next model turn.

### 3.5 OAuth for a remote server

Discovery of the authorization server, dynamic client registration if supported, PKCE
authorization code flow with a loopback redirect on an ephemeral port, tokens stored in
the secret store, refresh ahead of expiry. A server whose token expired and cannot be
refreshed goes `NeedsAuth` and the UI surfaces a re-authorize action; the hub does not
block tool calls from other servers.

rmcp's OAuth client does the protocol. The hub supplies three things (ADR-0055):
- its HTTP client: https only, the system trust store;
- its credential store: the secret under `auth.tokenRef`, holding the tokens and the
  authorization server's metadata;
- the redirect listener on `127.0.0.1`.

A server with no sign-in waits in `NeedsAuth` before anything is sent. A completed
sign-in restarts it. Refused tokens never count towards a login block.

---

## 4. Server lifecycle

```
Disabled ──enable──► Stopped
                        │ start
                        ▼
                     Probing ──probe fails──► Unreachable
                        │                        │
                        │ probe ok or skipped    │ re-probe ok (no credential used)
                        ▼                        │
                     Starting ◄──────────────────┘
                        │
        ┌───────────────┼────────────────────────┐
        │ handshake ok  │ auth failure           │ transport or crash failure
        ▼               ▼                        ▼
      Ready         AuthBlocked                Failed
        │           (no automatic retry,          │ backoff
        │            ever — ADR-0017)             └──► back to Probing
        │ transport error
        ▼
     Degraded ──reconnect ok──► Ready
```

**Probe first, authenticate second** (ADR-0016). Every start and every retry goes
through `Probing`, never straight to `Starting`. The probe is credential-free, so it can
repeat safely. A VPN that is down therefore lands the server in `Unreachable` — visible
as exactly that on the dashboard — and restoring the VPN recovers it without the user
doing anything.

**Authentication failures never retry** (ADR-0017). Retry with backoff applies to
transport and crash failures only. An authentication failure goes straight to
`AuthBlocked`, and only a user action leaves that state. The block survives a hub
restart, because a restart loop would otherwise spend login attempts and lock the
account. Where the hub cannot positively classify a startup failure and the server has
credentials configured, it treats the failure as possibly-auth and retries at most once.

**Blocked is not failed.** `Unreachable`, `AuthBlocked`, `NeedsAuth` and `NeedsUnlock`
are actionable conditions, not errors, and are rendered distinctly from `Failed`.

Every transition is logged with its reason and surfaced in the UI; the last error is
kept verbatim, never summarised away.

---

## 5. Namespacing and conflicts

Per ADR-0007. The aggregator keeps a bidirectional map `exposedName -> (serverId,
originalName)` built at discovery and rebuilt on `list_changed` from a downstream
server. Two different servers can never produce the same exposed name because aliases
are unique; within one server, name collisions after clamping are resolved by the hash
suffix. Resources are rewritten to `mcphub://{alias}/{original-uri}` on the way out and
back on the way in: in listings and read results, and in resource links and embedded
resources inside tool results and prompt messages (ADR-0033).

---

## 6. Failure isolation

A downstream server must never take the hub down. Each supervisor task is isolated: a
panic is caught at the task boundary and turned into a `Failed` state. Child processes
are spawned in a job object (Windows) or process group so they are reliably killed with
the hub and cannot outlive it. stdout carries JSON-RPC only; stderr is captured into
the per-server log ring buffer and never parsed.

---

## 7. Repository layout

```
mcp-hub/
├─ .agents/               ← these specs, the shared source of truth
├─ app/                   ← Nuxt 4 frontend (SPA); Nuxt 4's srcDir is itself
│  ├─ app/                  `app/`, hence app/app/{pages,components,assets}
│  ├─ test/
│  └─ nuxt.config.ts
├─ src-tauri/
│  ├─ src/                ← Tauri shell: commands, tray, menu, updater wiring,
│  │                        notifications
│  ├─ tauri.conf.json
│  └─ tauri.release.conf.json ← the bridge as external binary; release builds only
├─ crates/
│  ├─ hub-ipc/            ← hub↔bridge wire contract; no MCP code
│  ├─ hub-core/           ← all domain logic, no Tauri dependency
│  ├─ hub-bridge/         ← the stdio bridge binary
│  ├─ hub-secrets/        ← mcp-hub-secrets, secrets from a terminal; a developer tool, not shipped
│  └─ catalog-tool/       ← mcp-hub-catalog: checks and signs catalog/ in CI
├─ scripts/               ← sync-version, strip-gitmoji, check-no-emails,
│                           whats-new, updater-manifest, catalog-hashes
├─ catalog/               ← catalog sources published to GitHub Pages
├─ docs/
│  ├─ content/            ← the Markdown: single source for site and in-app help
│  ├─ scripts/            ← build-help.mjs renders docs/content into help/ for the
│  │                        app's bundle (pages.mjs lists the pages)
│  └─ (Nuxt Content site) ← builds the public site; not shipped in the app
├─ build-assets/          ← the logo's sources and the icon source (ADR-0058)
├─ release-notes/         ← hand-written highlights, <version>.md (ADR-0053)
└─ .github/workflows/     ← ci, release (build, sign, publish), pages
```

---

## 8. Non-goals

Explicitly out of scope, so nobody builds them by accident:

- No cloud component, no mcp-hub user account or sign-up, no telemetry leaving the
  machine. (Accounts in the sense of ADR-0061 are the user's own logins, kept locally.)
- No multi-user or team sync in v1.
- No editing or proxying of the *model* side — the hub never talks to an LLM API.
- No sandboxing of downstream servers in v1; they run with the user's privileges, and
  the docs say so plainly.
