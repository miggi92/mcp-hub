# Backend

The backend is Rust: a `hub-core` library crate holding all domain logic, a Tauri
binary that wraps it in a desktop app, and a `hub-bridge` binary that an MCP client
(Claude Desktop, Claude Code, GitHub Copilot) spawns. See [ARCHITECTURE.md](ARCHITECTURE.md) for how the pieces fit, and
[DECISIONS.md](DECISIONS.md) for why.

---

## 1. Crates and dependencies

Workspace at the repository root, members `crates/hub-ipc`, `crates/hub-core`,
`crates/hub-bridge`, `crates/hub-secrets`, `crates/catalog-tool`, `src-tauri`.
`catalog-tool` builds `mcp-hub-catalog`, which checks and signs `catalog/` in CI and is
never shipped (ADR-0051). `hub-secrets` builds
`mcp-hub-secrets` (§6): prompts and printing only, over `hub_core::secrets_admin`. `hub-ipc` is the wire contract between hub and bridge —
endpoint naming, the hello, the token, the runtime descriptor — and holds no MCP code, so
the bridge can depend on it and stay small. `hub-core` also builds `mock-mcp-server`
(§9), a test harness that is never shipped.

| Concern | Crate | Notes |
|---|---|---|
| MCP protocol | `rmcp` 3.x | Official Rust SDK. Features: `server`, `client`, `macros`, `auth`, `transport-io`, `transport-child-process`, `transport-streamable-http-client-reqwest`. Pin exactly; review on upgrade. |
| Async runtime | `tokio` | Multi-thread runtime, `process`, `net`, `sync`, `time`, `signal`. |
| HTTP server | `axum` | The loopback `/mcp` endpoint, once it is built (§2 `transport`). Pinned, but nothing links it yet. |
| HTTP client | `reqwest` | rustls on `ring` with the OS trust store (`rustls-platform-verifier`), no OpenSSL. Remote servers through rmcp's streamable HTTP client (ADR-0035), later the catalog, updater checks and OAuth. |
| TLS for probes | `tokio-rustls` | `ring` provider, no OpenSSL. The `tls` and `https` probes only; certificates are not checked there (ADR-0034). |
| Release notes | `pulldown-cmark` | An update's notes into allowed elements for the WebView, never HTML (ADR-0059). No default features. |
| Patterns | `regex` | `auth.failurePatterns` (ADR-0034). Linear time, so a pattern from a template cannot stall the hub. |
| Serialisation | `serde`, `serde_json` | `deny_unknown_fields` only where strictness helps; the config loader must tolerate forward-compatible extras. |
| Types | `ts-rs` | Generate the WebView's TypeScript types from the Rust types (ADR-0040). There is no JSON Schema for config or catalog yet (ADR-0056). |
| Secrets | `keyring`, `aes-gcm`, `argon2`, `zeroize` | See §6. |
| Errors | `thiserror` (core), `anyhow` (binaries) | Core returns typed errors; binaries may use `anyhow` at the edge. |
| Updates | `tauri-plugin-updater` 2.x, `semver` | Signed updates from GitHub Releases (UPDATES.md §3, ADR-0053). rustls, no OpenSSL. `semver` orders versions with pre-releases as the updater does. |
| Logging | `tracing`, `tracing-subscriber`, `tracing-appender` | Structured, rolling file output plus the in-memory ring buffer. |
| Time | `time` or `chrono` | Match whatever `rmcp` already pulls in; do not add a second one. |

Rust edition and MSRV are pinned in `rust-toolchain.toml`. No nightly.

---

## 2. Module responsibilities

Most headings below are a module of `hub-core` with the same name. Four are logical
names whose code lives in files named otherwise:

| Heading | Files in `crates/hub-core/src/` |
|---|---|
| `aggregator` | `proxy.rs` (the merged view and routing), `naming.rs` (ADR-0007) |
| `server` | `proxy.rs` (the MCP surface), `hub_tools.rs` (the `hub_*` tools) |
| `transport` | `hub.rs` (the IPC listener); the HTTP endpoint is not built |
| `supervisor` | `supervisor.rs`, with `downstream.rs` (stdio) and `remote.rs` (HTTP) for the client side, `probe.rs` for reachability and `auth.rs` for classifying failures |

The other modules are listed in ARCHITECTURE.md §2.1.

### `config`

Owns `config.json`: load, validate, migrate, save. Saving is validate, then
write-to-temp, `fsync`, rename — never truncate-in-place. Each save first copies the
current file into `config.backups/`, keeping the last 10. A load failure never destroys
the file: the hub starts with an empty registry, reports the error with the path of the
offending value, and refuses every save until the file loads again (DATA-MODEL.md §2).
A UTF-8 byte-order mark, which Windows editors like to add, is accepted on load.

Migrations are explicit, ordered functions from `schemaVersion` N to N+1, each with a
test fixture of a real old file.

### `registry`

In-memory map `ServerId -> (ServerConfig, ServerState)` behind an `RwLock`, plus a
broadcast channel of `RegistryEvent`. It is the only place that knows the current
truth; the UI and the aggregator both derive from it, never from the file.

### `supervisor`

One `tokio` task per enabled server owning that server's transport and child process.

- **stdio servers**: `tokio::process::Command` with explicitly constructed env (see §5),
  `kill_on_drop`, stdout piped into the `rmcp` transport, stderr drained into the log
  buffer line by line. On Windows the child joins a job object with
  `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; elsewhere it gets its own process group. Shutdown
  is terminate, wait with a grace period, then kill.
- **remote servers**: an HTTP transport with the configured headers, auth injected from
  the secret store at request time and never cached in the config. Until the secret
  store exists, headers are literal values from `config.json`. Plain `http` is allowed
  only on this machine. Redirects stay within the configured origin. Header values are
  never logged or shown (ADR-0035).

Health is an MCP `ping` on an interval, with the failure threshold and interval
configurable per server. Restart backoff: exponential from 1s, factor 2, cap 60s,
full jitter, `maxConsecutiveFailures` before giving up and staying `Failed`.

- **What counts as an answer.** Protocol revision `2026-07-28` drops `ping`, and a
  server on it answers with method-not-found. That still proves the server is alive. So
  a health check passes on any JSON-RPC response and fails only on silence or a closed
  transport. `server/discover` is no substitute: the SDK caches its result.
- **Timing.** A check may take up to 10 s, or one interval if that is shorter. A missed
  check makes a `Ready` server `Degraded`, and the next answered one makes it `Ready`
  again. Calls are still routed to a `Degraded` server. `failureThreshold` misses in a
  row fail it, and the restart backoff applies.
- **Other signals.** A call that times out or loses its transport also marks the server
  `Degraded`. An error the server returns does not, because it answered. A process that
  exits is noticed within a fraction of a second, without waiting for the next check.
- **Configurations that cannot run.** Some entries cannot run in this build: a secret
  reference that is not set, and the legacy `sse` transport, which rmcp has no client
  for (ADR-0035). These fail once, with the reason as the last error, and are not
  retried. A server that signs in with OAuth and has no usable sign-in is not one of
  these: it waits in `NeedsAuth` until the person signs in (ADR-0055).
- **Hub shutdown.** In-flight calls drain while the client sessions stay open, so their
  answers still arrive (ADR-0022). Only then are the sessions closed.

#### Reachability probe (ADR-0016)

Every transition into `Starting` is preceded by a probe, including each retry. The probe
is credential-free and short:

| `kind` | Check | Success means |
|---|---|---|
| `tcp` | connect to host:port | something is listening |
| `tls` | connect plus TLS handshake, certificate not checked | the endpoint terminates TLS |
| `http` | one `HEAD /` to `probe.url`'s host, no credentials, cookies, path or redirects (ADR-0057) | **any** HTTP status, `401`/`403` included |
| `none` | skipped | no probe configured or inferable |

The target is inferred from an `http` transport's URL, or taken from the server's
`reachability.probe` block, which a catalog template can supply for a stdio server whose
endpoint the hub cannot see.

A `401` is a *success*: it proves the host is reachable. Treating it as a failure would
be the bug this whole mechanism exists to avoid.

On failure the server goes to `Unreachable` and is re-probed on
`reachability.reprobeIntervalSeconds`. Re-probing forever is acceptable because no
credential is involved; it is the one loop in the hub that has no attempt budget. When
`kind` is `none` the probe is skipped and the UI says no check was possible — it must
not imply that one passed.

#### Classifying failures (ADR-0017)

Before any retry, a failure is classified:

```
Reachability  → Unreachable, re-probe, no attempt consumed
Transport     → Failed, backoff, consumes a transport attempt
Auth          → AuthBlocked immediately, no retry, persisted to state.json
Unknown       → treated as possibly-auth when the server has secret-backed
                credentials: at most one retry, then AuthBlocked
```

Classification inputs, in order of confidence: an HTTP `401`/`403` on a remote server; an
MCP error code the server returns; the server's `auth.failurePatterns`, which a template
supplies, matched against stderr or the error message; otherwise unknown. Where in the
start a failure happened, which servers count as having credentials, and how many
possible login failures the budget allows are in ADR-0034. How a remote server's
failures map onto that — no connection, `401`/`403`, other HTTP errors — is in ADR-0035.
A login while the server runs is caught by the same patterns. They are matched against
its stderr during the run and against the error text of each call, and a match blocks
the server at once (ADR-0038). So does a `401`/`403` in answer to a call or a health
check of a running remote server; an OAuth server asks for a new sign-in instead
(ADR-0057). Only a change to what the login is made of lifts a block: arguments and
environment, or URL, headers and auth (ADR-0057).

The unknown-is-possibly-auth default is deliberate and conservative. For an arbitrary
stdio server the hub genuinely cannot tell a wrong password from a missing dependency,
and the cost of guessing wrong in one direction is an extra click while the cost in the
other direction is a locked account. The docs state this honestly rather than claiming
reliable detection.

Leaving `AuthBlocked` requires a user action — editing the credential, or an explicit
"try again" — which resets `authFailures` to zero. Enabling, restarting the hub, or a
`lazy` server being called does not. Until the UI exists, a change to the server's
transport in `config.json` is that action (ADR-0034).

### `aggregator`

Builds and holds the exposed capability view. Responsibilities:

- Discover tools, resources, resource templates and prompts from every `Ready` server.
  Each kind is listed only if the server declares it; "method not found" for one of
  resources, templates or prompts means the server has none (ADR-0033).
- Apply the naming rules of ADR-0007 and maintain the bidirectional name map.
- Route `tools/call`, `resources/read`, `prompts/get` to the owning server. Resource
  URIs are rewritten wherever a server hands one out, and a read is routed by the alias
  in its `mcphub://` URI (ADR-0033). A failed read or prompt is a JSON-RPC error whose
  message starts with the alias; only tools have an error result (ADR-0028).
- Subscribe to downstream `list_changed` notifications and recompute incrementally.
  A server that announces a change has that kind listed again (a resource change
  re-lists its templates too), at most once per 250 ms however
  often it announces, so a flood of notifications costs one re-list per period. The
  old view stays if the re-list fails. Under protocol `2026-07-28` the hub asks for the
  notification with `subscriptions/listen` when the server advertises it; earlier
  revisions send it unasked.
- Debounce: coalesce bursts of changes into one upstream `list_changed` (250 ms) so a
  restart storm does not spam the client. After the first change the hub waits 250 ms,
  takes everything that happened meanwhile, and tells clients only if the exposed tools,
  resources (with templates) or prompts actually differ from what they were last told,
  each kind on its own notification. Clients on `2026-07-28` get it on their
  `subscriptions/listen` request; earlier ones get it unasked.
- **Not built yet:** `capabilityFilter` is read and validated, but not applied
  (ADR-0056, DATA-MODEL.md §3). Every capability a server lists is exposed. When it is
  applied, it works as follows. `allow` is matched first, then
  `deny` wins over it. Filtering happens **before** namespacing, so a pattern is written
  against the downstream name the user sees in the Capabilities tab, not against the
  prefixed one. A filtered capability still appears in that tab, marked as hidden — a tool
  that silently vanishes from both Claude and the UI is impossible to debug.

### `host`

The hub as one running thing (ADR-0040): `config.json`, the secret store, the IPC
endpoint and its runtime descriptor, the supervisor and the MCP surface, started in the
order of ARCHITECTURE.md §3.1 and shut down in reverse. The app and the development hub
both use it. Its summary is the status bar's view: Locked while the vault waits for its
password, Degraded while a server failed, is blocked, unreachable or waiting, or while
`config.json` or the keychain is unusable, otherwise Ready.

### `server` — the hub's own MCP surface

Serves the aggregated view, plus meta tools that let the model and the user diagnose
the hub from inside Claude. The `hub_` prefix is reserved.

| Tool | Purpose |
|---|---|
| `hub_status` | All servers with state, exposed tool count, last error, uptime. Also why `config.json` is not the running configuration, if it is not (ADR-0032). |
| `hub_list_servers` | Compact list with aliases and enabled flags. |
| `hub_reconnect` | Restart one server by alias, or all failed ones. Resets the failure count, waits until each is running or has failed again (bounded by its start timeout), and reports which. A disabled server is refused, not enabled; so is an `AuthBlocked` one, with what to do instead (ADR-0034). An `Unreachable` one is probed again at once. |
| `hub_describe_server` | Capabilities (tools, resources, templates and prompts, each with its exposed and original name, at most 100 of each), transport, runtime, recent log lines for one server. |
| `hub_search_catalog` | Search the catalog in memory by words (ADR-0067): name, summary, source, whether it is official, and which servers were installed from each entry. Never the template, never a fetch. Reads the host's catalog through `ProxyOptions.catalog`. |

They answer with JSON in a text block. What `hub_describe_server` shows of the transport
is what the UI shows before a first start (SECURITY.md §4): command, arguments,
environment variable *names*, URL and header *names*. Environment values never appear;
neither does the user info, query or fragment of a URL. Its log lines are the last 20 of
the server's stderr buffer (§8), labelled as the server's own output.

Mutating hub configuration from inside the model's context is deliberately **not**
offered: enabling, adding or removing a server is a user action in the UI. Revisit only
with an explicit decision recorded as an ADR.

### `transport`

One listener today, a second one planned:

- **IPC**: named pipe `\\.\pipe\mcp-hub.<profile-hash>` on Windows; Unix domain socket
  at `$XDG_RUNTIME_DIR/mcp-hub.sock` (mode `0600`) elsewhere. The first line from the
  bridge is a hello carrying the runtime token; anything but a valid hello closes the
  connection without a reply. Name, hello format and limits: ADR-0029.
- **HTTP — planned, not built yet.** Decided by ADR-0004 and ADR-0025; nothing links
  `axum` yet, and `settings.endpoint` is read but not used (ADR-0056). ROADMAP.md lists
  it under "Later". As decided: `axum` bound to `127.0.0.1` on the configured port (default `7801`; on a
  collision try the next few and report the one actually bound). `POST /mcp` implements
  streamable HTTP per revision `2026-07-28`. It requires the long-lived **client token**
  (ADR-0025), not the per-run bridge token, because the client stores it in its own
  config and cannot re-read ours. `Authorization: Bearer <token>` required,
  `Origin` checked, plus `GET /healthz` returning version and readiness. Never bind
  `0.0.0.0`.

### `clients`

Claude Desktop, Claude Code (user scope), GitHub Copilot in VS Code (ADR-0063) and the
GitHub Copilot app and CLI (ADR-0064), each a known config file
(ADR-0044): detect it, read the hub's `mcp-hub` entry, plan and apply a change to that
one entry, produce the snippet, and read the servers it lists for an import. Writing a
client config is always explicit, always backed up first, and always shown as a diff
before it is applied. Only the text of the `mcp-hub` member changes, and a file that
does not parse is never written.

`sessions` keeps the clients connected right now: one entry per accepted bridge
connection, with the name and version the client gave and its call count, in memory
only.

### `accounts`

A user and a password with a name, which several servers use (ADR-0061,
DATA-MODEL.md §2.1). Like `server_admin`, it changes a `ConfigFile` that the caller
saves:

- `create`, `update` and `delete` an account. The password goes to the secret store
  under `account/<accountId>/password`. The store is written only once the change is
  known to be valid.
- Saving an account writes its user into every linked literal and raises the
  `revision` of every linked secret, in the same save. The supervisor sees changed
  environments, so it restarts those servers and lifts their login blocks. There is no
  separate restart path for accounts.
- An account that a server still uses cannot be deleted.

The shared login block is in `supervisor` (`block_siblings`). When a server is blocked
after a failed login, every other enabled server that refers to one of the same secrets
is blocked with it. This is recorded in `state.json` first. The rule is about shared
secret references, not about accounts.

### `notices` — desktop notifications

`hub_core::notices` decides which state changes are worth a desktop notification and
what it says (ADR-0062). There are three: a server blocked after a failed login, a
server that needs a sign-in, and a new version found by the automatic check. Each has
a switch in `settings.notifications`. A notification names a server by its alias, or a
version, and nothing else. It never shows a block's reason or anything a downstream
server wrote.

The shell sends them (`src-tauri/src/notify.rs`) with `tauri-plugin-notification`.
Changes within two seconds of each other are sent together. Nothing is sent while the
main window is visible and focused. An update is announced once per version:
`state.json` keeps `lastNotifiedUpdate`. The WebView has no notification permission.

---

## 3. Tauri commands

The shell exposes the core to the WebView. Commands are thin, take and return
`serde`-able DTOs, and map core errors to a stable `{ code, message, detail }` shape so
the UI can react to `code` rather than parse prose.

The list is the `generate_handler!` call in `src-tauri/src/lib.rs`; keep the two in
step.

```
servers_list            servers_get(id)         servers_add(draft)
servers_form(id)        servers_check(id?, draft)
servers_update(id, draft)                       servers_remove(id, withSecrets)
servers_set_enabled(id, bool)                   servers_restart(id)
servers_clear_auth_block(id)
servers_sign_in(id)     servers_sign_in_cancel(id)
servers_logs(id, opts)  servers_capabilities(id)
servers_import_scan(source)                     servers_import(source, picks)

servers_call_tool(id, name, args, runId)        servers_read_resource(id, uri, runId)
servers_get_prompt(id, name, args, runId)       servers_ping(id, runId)
servers_cancel_run(runId)
saved_calls_list(id)    saved_calls_save(id, name, kind, target, args)
saved_calls_run(id, savedCallId, runId)         saved_calls_remove(id, savedCallId)

calls_list(query)       calls_get(callId)       calls_stream(serverId)
calls_pin(callId, bool) calls_clear(serverId?)  calls_status(serverId?)
calls_export(query, includePayloads)            calls_set_capture_level(serverId?, level)
calls_set_persistence(serverId, enabled, deleteFiles)

secrets_status          secrets_unlock(password)
secrets_migrate(target, password?)

accounts_list           accounts_create(account)
accounts_update(id, patch)                      accounts_delete(id)

catalog_sources_list    catalog_sources_add(url)        catalog_sources_remove(id)
catalog_refresh         catalog_entries(query)          catalog_entry(sourceId, entryId)
catalog_preview(sourceId, entryId, values)              catalog_instantiate(sourceId, entryId, values)
catalog_updates         catalog_update_start(serverId)  catalog_update_preview(serverId, values)
catalog_update_apply(serverId, values)                  catalog_update_ignore(serverId, version)

templates_list          templates_import(text)          templates_import_file
templates_export(id)    templates_delete(id)
templates_proposal(serverId)                    templates_save_as(serverId, request)

clients_detect          clients_plan(clientId, action)  clients_snippet(clientId)
clients_apply(clientId, action, expected)       clients_connected

hub_runtime_info        hub_restart
settings_get            settings_set(patch)
diagnostics_manifest(includePayloads)           diagnostics_save(includePayloads)
autostart_status        autostart_answer(enable)        autostart_set(enabled)

update_status           update_check            update_download
update_install_now      update_settings_set(patch)
whats_new_pending       whats_new_all           whats_new_seen
```

There is no command that sets or removes one secret on its own. A secret value goes to
the store with the server's draft (`servers_add`, `servers_update`) or with an account
(`accounts_create`, `accounts_update`). `templates_import_file` and `templates_export`
open the system's file dialog.

`hub_runtime_info` returns the status bar's `HubInfo`: version, Ready / Locked /
Degraded / Stopped, the endpoint, how many servers serve and how many need the user, and
verbatim why the hub or `config.json` is not running when it is not (ADR-0040).
From M4.6 it also counts the clients connected now.

What the client commands do beyond their names (ADR-0044):

- `clients_detect` returns each known client: whether it is installed, the path of its
  config file, the state of the hub's entry there (absent, installed, different, or the
  file does not parse, with why), the names of other entries that run a bridge, and
  whether the bridge exists to install.
- `clients_plan` takes `install` or `remove` and returns the diff of the `mcp-hub`
  member, the names of the file's other servers, and a fingerprint of the file as read.
  `clients_apply` writes the change only if the file still has that fingerprint, after
  backing it up, and reads it back.
- `clients_snippet` returns the entry as JSON for the client's file and, for Claude
  Code, the `claude mcp add` command.
- `servers_import_scan` takes a client id or pasted JSON and returns its entries:
  names, command, arguments with credential-looking ones hidden, URL, the names of
  `env` values and headers with which of them go to the secret store, and why an entry
  cannot be imported. `servers_import` reads the source again and adds each picked
  entry under its alias through the same check and add as `servers_add`, and returns
  per entry the new id or the problems.

`clients_connected` lists the sessions on the hub's endpoint, one per connected client:
the name and version its client gave in `initialize` (untrusted text, shown as text),
when it connected, and how many calls it made. A session leaves the list when its
connection closes. The event `clients:changed` carries the whole list whenever a
client connects, finishes its handshake or leaves (M4.6).

Events pushed to the UI: `hub:status`, `server:state`, `server:removed`, `server:log`,
`catalog:changed`, `clients:changed`, `update:changed`, `call:started`,
`call:finished`, `call:resync`. `update:changed` carries the updater's whole status,
download progress included.

- `server:state` carries a server's whole `ServerSummary` whenever it changes, and when
  it is added: the store upserts it, so a separate "added" event is not needed.
  `server:removed` carries the id of one that left `config.json`.
- `server:log` carries one stderr line of one server, masked at capture (§8.5).
  `servers_logs` returns what is kept so far.
- A vault locking or unlocking changes `hub:status`, which is how the UI learns of it.

What the commands of M4.2 do beyond their names:

- `servers_set_enabled` writes `config.json` like any edit (ADR-0032) and applies it at
  once, without waiting for the file watcher.
- `servers_clear_auth_block` is the user's "try again": the login budget starts afresh
  and the server starts once, spending one attempt (ADR-0034). It refuses a server
  that is not blocked.
- `secrets_unlock` creates the file vault with the given password when there is none
  yet. The password is dropped after use and never logged.
What the commands of M4.3 do beyond their names (ADR-0041):

- A server is added or edited as a whole `draft`: the fields the form covers. What it
  does not cover — health, restart, limits, call log, filters, origin, unknown keys —
  stays as it was. A draft value is a literal, a new secret, `keep` (left as it is) or
  `toSecret` (the literal in `config.json` moves to the store). Arguments or a URL sent
  as `null` stay as they are: how the form leaves what it was shown masked.
- A new secret is written to the store after the whole file validated and before the
  file is saved, so `config.json` never refers to a value that is not there. A changed
  value raises the reference's `revision` (ADR-0039). Values the edit made unneeded are
  deleted after the save.
- `servers_check` runs the same rules without saving, for the form as the person types.
  Each issue carries its field path (`alias`, `transport.command`, …). It also names
  literals whose names say they are credentials, so the form can offer the store.
- There is no test start of an unsaved draft: the server is saved and starts under its
  login budget, and its detail page shows the handshake (ADR-0041).
- `servers_form` returns what the edit form starts from: a secret as set or not set, a
  literal that looks like a credential hidden, arguments masked like on the detail page
  (with a flag saying so), a URL with user info, query or fragment withheld.
- `servers_remove` deletes the server's values from the store only with `withSecrets`.
- `settings_set` changes what the settings page covers so far: the default call timeout,
  the reachability check's timeout and interval, the default capture level, and the
  three notification switches (ADR-0062). The capture level and the notifications apply
  at once; the rest when the hub starts next, which the answer says
  (`waitsForRestart`). The update channel and the automatic check are changed with
  `update_settings_set`.
- `hub_restart` stops the hub and starts it again from `config.json`, inside the app.
- `secrets_migrate` moves every secret like `mcp-hub-secrets migrate` (§6), then restarts
  the hub on the new backend. Moving to the file vault takes its master password, or one
  to create it with; the new hub's vault is unlocked with it, and it is dropped.
- Secrets are set and replaced through the server's form, or an account's. There are
  no separate commands to set or remove one secret; they wait for a screen that needs
  them.
- A server's env variables and headers cross to the WebView as name and kind, never as
  values. A URL crosses without user info, query or fragment. An argument crosses with
  any credential literal masked.

`call:started` and `call:finished` carry only what a list row needs — never payloads.
The detail view fetches a full record with `calls_get`, so a live-following UI does not
stream megabytes into the WebView. `call:resync` asks the window to list again: after it
fell behind, and when the hub started anew.

What the commands of M4.4 do beyond their names (ADR-0042):

- `calls_list` returns rows, oldest first, for one server or all; `after` is a cursor
  and `limit` keeps the newest.
- `calls_get` returns one record with its payloads and frames as kept, and for a remote
  server a curl command whose headers are placeholders, never values.
- `calls_stream` returns a server's frames that belong to no call, at `trace`.
- `calls_status` says how full the log is against its caps and which level records:
  the default, the server's own, and the one in effect.
- `calls_set_capture_level` without a server changes the default; with one, the
  server's own level, `null` for the default. Both are written to `config.json` and
  apply with the next call, without a restart.
- `calls_clear` removes the unpinned records of one server or of all, and the frames
  outside any call.
- `calls_export` opens the native save dialog from Rust and writes JSON: rows, or with
  `includePayloads` the payloads and frames too. It returns the path, or `null` when the
  person cancelled.

---

## 4. Error model

```rust
pub enum HubError {
    Config { .. }, Secret { .. }, Spawn { .. }, Handshake { .. },
    Transport { .. }, Auth { .. }, Catalog { .. }, Timeout { .. },
    NotFound { .. }, Validation { .. },
    Unreachable { probe: ProbeTarget, .. },     // ADR-0016
    AuthBlocked { attempts: u32, since: .. },   // ADR-0017
}
```

Rules:

- Not built as one enum yet: the core has an error type per module, and the WebView
  sees the IPC `ErrorCode`. The troubleshooting index follows `ErrorCode` and the
  server states (DOCS.md §6, ADR-0054).
- Every variant carries the `ServerId`/alias when one applies, and the underlying error
  as `source`.
- `Spawn` distinguishes "runtime not found on PATH" from "command failed", because the
  user-facing fix differs. ADR-0009 depends on this.
- Errors shown to the user keep the original message verbatim in a details pane; the
  summary line is a human-readable interpretation, never a replacement.
- Errors returned over MCP name the server and the cause. The hub never returns a
  plausible-looking empty result in place of an error.
- Once a `tools/call` is routed to a server, a failure — timeout, transport closed,
  downstream error — is returned as a result with `isError: true`, not as a JSON-RPC
  error, because clients render protocol errors opaquely (ADR-0028). Only a call the hub
  cannot route at all is a JSON-RPC error.

---

## 5. Process spawning rules

- The child environment is constructed explicitly: a minimal inherited base plus the
  server's declared env. The hub's own environment is not passed through wholesale. The
  base is `PATH`, `HOME`/`USERPROFILE`, `TEMP`/`TMP`, `LANG`/`LC_ALL`, and on Windows
  additionally `SystemRoot`, `windir`, `PATHEXT`, `APPDATA`, `LOCALAPPDATA` and
  `ProgramData` — without `SystemRoot` even `node.exe` fails to initialise its crypto,
  and without the app-data pair `npx`/`uvx` cannot find their caches.
- Secret-backed env values are resolved at spawn time and dropped from memory
  (`zeroize`) after the process is created.
- `cwd` defaults to a per-server working directory under the app data dir, not the
  hub's own cwd.
- Arguments are passed as an argv vector, never a concatenated shell string, and no
  shell is involved. On Windows, suppress the console window for child processes.
- The program is resolved by the hub, not by the OS: a bare name is looked up in the
  child's `PATH` (with `PATHEXT` on Windows), never in the current directory, and the
  absolute path is what runs and what is logged. On Windows a `.cmd`/`.bat` is never
  executed: an npm-generated shim is read and its target run directly
  (`node.exe <script> <args…>`); any other batch or script file is refused with an error
  that says what to enter instead (ADR-0030). The `PATH` searched is the child's, after
  the server's own `env` is applied. Relative command paths are refused and relative
  `PATH` entries skipped. Resolution lives in `hub-core::launch` and happens before any
  process is created.
- Command, args and env are logged with secret values redacted by reference name.

---

## 6. Secret store

```rust
pub trait SecretStore: Send + Sync {
    fn status(&self) -> StoreStatus;                 // Unlocked | Locked | Unavailable
    fn get(&self, r: &SecretRef) -> Result<SecretString>;
    fn set(&self, r: &SecretRef, v: SecretString) -> Result<()>;
    fn remove(&self, r: &SecretRef) -> Result<()>;
    fn list(&self) -> Result<Vec<SecretRef>>;        // references only, never values
}
```

- `KeychainStore`: `keyring-core` with the native store of the platform (Windows
  Credential Manager, stored for this computer only, macOS Keychain, Secret Service).
  Service name `de.<ns>.mcp-hub`, account the secret reference. Default backend. The
  references it holds are listed in `secrets.index.json`, because the native stores
  have no common way to enumerate (ADR-0039).
- `FileVaultStore`: `secrets.vault` next to `config.json`. Argon2id (parameters stored
  in the file header) derives a 32-byte key from the master password; AES-256-GCM with a
  fresh nonce per entry and the reference as associated data; the whole vault is
  rewritten atomically on change and read again for every operation. Locked by default
  at start. References are in the clear and can be listed while locked (ADR-0039,
  DATA-MODEL.md §1.1).
- `unlock(password)`, `lock()` and `watch_status()` are part of the trait. A store
  without a lock is always unlocked, and its status never changes.
- Secret values are `SecretString`-like wrappers: no `Debug`/`Display` that reveals the
  value, zeroized on drop.
- Secrets are never written to `config.json`, never logged, never sent to the WebView.
  A value goes one way only, in a server's draft or an account (§3); the UI shows
  "set"/"not set", never the value.
- Migration between backends is explicit and re-encrypts entry by entry, verifying each
  before removing the source (`secrets::migrate`). It stops at the first failure and
  reports what moved (ADR-0039).
- References are resolved when a server starts, on a blocking thread. A missing secret
  or an unreachable store fails the server before launch, and a locked vault makes it
  `NeedsUnlock` (ADR-0039). It waits there, counting nothing, until `watch_status`
  reports the store unlocked, then probes and starts.
- `mcp-hub-secrets` sets, imports, lists, removes and migrates secrets from a terminal.
  It came before the UI and is a developer tool, not in the installers (ADR-0065). Values come from a hidden prompt or a `.env` file, never
  from the command line (ADR-0039). What it does to `config.json` and the store is
  `hub_core::secrets_admin`; the binary adds the prompts. A missing secret's error
  names where to enter it in the app: the server's form, or Settings, Accounts (ADR-0065).

---

## 7. Catalog and templates

`catalog` fetches each source's index with `If-None-Match`, validates against the
catalog schema, and caches body plus ETag under the app data dir. Entries whose
`schemaVersion` is newer than the app understands are skipped with a visible notice,
not a hard failure.

- The host refreshes in the background: hourly it fetches any source older than
  `catalogRefreshIntervalHours`.
- The official index must carry the signature of the key built into the app, and must not
  be older than the one in use.
- A server built from an older version of an entry is offered the newer one. Taking it
  goes through the same checks as an edit (ADR-0049).
- Local templates in `templates/` are source `local` in the same catalog. `catalog::local`
  reads, imports and deletes them. `catalog::save_as` proposes a template from a server
  and builds it. Both go through one check that also refuses a credential-looking
  literal (ADR-0050).

Template rendering substitutes `${param}` placeholders in `command`, `args`, `env`,
`url` and `headers`. It is strict: an unknown placeholder, or a parameter missing
without a default, is an error. There is no expression evaluation, no conditionals, no
shell interpolation — see [CATALOG.md](CATALOG.md) for the schema and
[SECURITY.md](SECURITY.md) for why this stays deliberately dumb.

The bundled seed is `catalog/` at the repository root, embedded by `hub-core`'s build
script and checked against each entry's `entryHash`. A secret parameter is only ever the
whole value of an env variable or header and becomes a secret reference; instantiating
goes through the same checks and secret path as the add form (ADR-0047).

---

## 8. Logging, the call log and the inspector

Three distinct things, deliberately not merged:

| | Purpose | Lives | Contains payloads |
|---|---|---|---|
| **File log** | What the hub itself did: lifecycle, errors, config changes | rolling file on disk | no (unless call-log persistence is on) |
| **Call log** | What was sent to a server and what came back (ADR-0014) | in-memory ring buffer, optional file | depends on capture level |
| **stderr buffer** | Raw stderr of a stdio child, opaque text | in-memory ring buffer, the last 100 lines per server, kept across restarts with a marker at each start | n/a |

All three receive a server's text only after it is masked (§8.5).

### 8.1 File log

Rolling daily under the app data dir (`tracing-appender`), at `settings.logLevel` read
at start, `RUST_LOG` overriding it; retained for `logRetentionDays` and under a total
of 64 MiB, both enforced at start (ADR-0045). Lifecycle, state transitions with their
reasons, config saves, catalog refreshes, update checks, errors. Never MCP payload
content.

### 8.2 Call log

One `CallRecord` per request/response pair, not per frame (DATA-MODEL.md §9). Recorded
for every call regardless of origin — a call from Claude and a manual call from the tool
runner are the same kind of record, distinguished by `origin`. The hub's own requests
(handshake, lists, health checks) are recorded only at `trace`, so health checks do not
crowd out the calls a client made (ADR-0036).

**Capture level** per ADR-0014: `off` | `summary` | `full` | `trace`. Resolution order
is per-server override, else global default. Changing it takes effect immediately; it
never requires a restart and never reconnects a server. `trace` is `full` plus the hub's
own requests and the raw JSON-RPC frames of the connection: each with the call it
belongs to, matched by its JSON-RPC id, the rest in a short stream per server
(ADR-0042).

**Bounding** — the buffer is capped on three axes, and whichever binds first wins:

- `maxEntriesPerServer` — oldest evicted first.
- `maxBytesPerServer` and a global `maxBytesTotal` — oldest evicted until under the cap.
- `maxPayloadBytes` per individual request and response — the payload is truncated at
  capture with a marker recording how many bytes were dropped. A single huge tool result
  must never be able to evict the whole history.

Pinned entries are exempt from eviction and counted separately, with their own small cap
so pinning cannot defeat the bound. Clearing the log leaves pinned entries.

**Capture is cheap when off.** At `off` and `summary` the hub must not clone or keep
payload bytes at all; the level is checked before any copy happens. At `summary` the
size is measured by serialising into a counter that keeps nothing (ADR-0036). The call
log may never become a reason for the proxy path to be slow.

**Redaction happens at capture**, before anything enters the buffer (§8.5). Redacting at
display time would be too late — the value would already be sitting in memory where an
export could reach it.

**Optional persistence** is per-server, off by default, with retention days plus a size
cap on all of the server's files together. Turning it on is a deliberate action with a
warning, because payloads can contain anything the user's systems hold (SECURITY.md §9).
Each finished call is appended, as kept, to `call-log/<serverId>.<date>.jsonl` by a
writer thread off the proxy path. At hub start the newest saved calls go back into the
log, marked as from an earlier run. Clearing the log deletes the files too
(ADR-0046).

### 8.3 Manual execution

`servers_call_tool`, `servers_read_resource`, `servers_get_prompt` and `servers_ping`
drive the same aggregator path as a client request, using the exposed name. They do not
bypass routing, name mapping, timeouts or limits — a manual call that succeeds is real
evidence that a client call will too. They take the server's own name for a tool or
prompt, or its own URI for a resource, and the hub maps it to the exposed one. Each is
recorded in the call log with `origin: manual` (ADR-0043).

Arguments are validated against the tool's `inputSchema` before dispatch, and a schema
violation is reported as a validation error without a round trip: outcome `invalid`, with
each problem and its path. The check is the hub's own and knows the common keywords; what
it does not know passes (ADR-0043). A tool with no usable schema falls back to a raw JSON
editor. A server that takes no calls gives outcome `notServing`, nothing sent.

Each run carries a `runId` from the WebView; `servers_cancel_run` cancels it as a
client's cancel would, and the server is told. The answer comes back masked with the
run's redactor and cut at 1 MiB.

Saved calls (DATA-MODEL.md §10) are stored per server as name plus arguments, and can be
re-run individually or as a set after a config or template change. A set runs one call at
a time and stops when the server stops taking calls. Saving is refused when an argument
holds a credential (ADR-0043).

### 8.4 Diagnostics bundle

A "save diagnostics" action produces a redacted JSON file for bug reports (ADR-0045):
hub version, platform, redacted config, server states with their masked stderr tail,
connected clients, recent file log, and call-log entries at `summary` detail only.
Including payloads requires a separate, explicitly ticked option that states what it
will contain. The bundle lists its own contents in a manifest so the user can see
exactly what they are about to share; Settings shows that manifest before saving.
`diagnostics_manifest(includePayloads)` returns it, `diagnostics_save(includePayloads)`
opens the save dialog from Rust and returns the path, or `null` when cancelled.

### 8.5 Redaction at capture

Each start of a server builds a `Redactor` for that run (ADR-0039): the secrets resolved
for it, and each literal `env` or header value in its entry that looks like a credential.
A literal `Authorization` value is masked whole and without its scheme, since a server
may echo only the token. Values shorter than four characters are left alone. Each value
is also masked in the escaped form it takes inside a JSON string.

The redactor masks, with `[redacted]`:

- each stderr line, before it is logged or kept. A line is masked first and cut at its
  length cap after, so a value the cut would split is still caught;
- call-log payloads at `full` and `trace`, and raw frames at `trace`, in the JSON text
  before it is cut at `maxPayloadBytes`; `redactions` counts what was masked. `requestBytes` and
  `responseBytes` stay the wire sizes. A failed call's error text is masked too;
- the error a failed start or run records, the reason a server is blocked for a failed
  login (also kept in `state.json`), and the hub's log lines that quote either.

The redactor holds its values, zeroized on drop, for as long as the run can produce
text. It leaves the call log when the server's task ends, unless a newer run has put its
own there already. Masking covers what the hub keeps, not what it forwards: a client
still receives a server's answer as the server sent it.

The loader warns about each literal credential each time it reads `config.json`, naming
the server and where the value is (`env SAP_PASSWORD`), never the value.

---

## 9. Testing

- Unit tests for naming/clamping/collisions, config migrations, template rendering,
  backoff timing, secret-reference resolution.
- A `mock-mcp-server` test binary that can be told to misbehave: slow handshake, crash
  on call, flood `list_changed`, emit invalid JSON, write garbage to stderr, hang on
  shutdown. Supervisor and aggregator tests drive it.
- Integration tests run the core headless, attach a real `rmcp` client, and assert the
  aggregated view and routing.
- No test may touch the real OS keychain, with one exception: `SecretStore` is
  injected, and tests use an in-memory implementation. The exception is
  `tests/keychain.rs`, which checks `KeychainStore` against the OS store under its own
  service name, cleans up after itself, and runs only when asked to or on CI outside
  Linux (ADR-0039).

Two areas get explicit, adversarial coverage because getting them wrong causes harm
outside the hub:

- **Auth attempt budget.** A test asserts that a server configured with bad credentials
  produces **exactly one** downstream connection attempt — not two, not
  `maxConsecutiveFailures`. Variants: hub restarted mid-block, server toggled off and on,
  `lazy` server called repeatedly, health check firing while blocked. Every one of them
  must still total one attempt until the user clears the block.
- **Call-log bounds.** A test floods a server with oversized results and asserts that
  memory stays under `maxBytesTotal`, that a single large payload cannot evict unrelated
  history, that pinned entries survive while respecting `maxPinnedPerServer`, and that at
  `off` and `summary` no payload bytes are cloned at all.
