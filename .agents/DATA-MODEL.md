# Data model

Every persisted and in-memory shape the hub uses. The Rust types are authoritative;
the TypeScript types in the frontend are generated from them with ts-rs (ADR-0040).
Nothing here is written by hand twice. There are no JSON Schemas for config or catalog
yet; the reference pages in `docs/` are written from the Rust types (ADR-0056).

---

## 1. Files on disk

Paths use Tauri's resolved app directories. On Windows that is
`%APPDATA%\<identifier>\` for config and `%LOCALAPPDATA%\<identifier>\` for data
and logs. `MCP_HUB_CONFIG_DIR` overrides the config directory and `MCP_HUB_RUNTIME_DIR`
the one holding `runtime.json`; both exist for tests and for running a second, isolated
hub during development.

| File | Contents | Permissions |
|---|---|---|
| `config.json` | Servers, settings, catalog sources. No secret values. | owner-only |
| `config.backups/config-<ts>.json` | The last 10 snapshots, written before each save; older ones are pruned. | owner-only |
| `config.backups/pre-migration-v<N>-<ts>.json` | The file as it was before a migration from version N. Never pruned automatically. | owner-only |
| `secrets.vault` | File-vault backend only: encrypted secrets. | owner-only |
| `secrets.index.json` | Keychain backend only: the secret references stored in the OS keychain, never values (ADR-0039). | owner-only |
| `catalog-cache/<source-id>.json` | One source as last fetched: its URL, ETag, when it was fetched, the index and its signature, and each entry file (ADR-0049). | owner-only |
| `templates/<id>.json` | Local, user-authored templates: saved from a server or imported, never holding a secret value (ADR-0050). | owner-only |
| `runtime.json` | `schemaVersion`, `pid`, hub `version`, `ipc` endpoint, per-run bridge `token`; the HTTP port joins it when the HTTP endpoint lands. Written atomically after a successful bind, rewritten each run, deleted on clean exit — and only by the hub run that wrote it. The client token is **not** here; it lives in the secret store. | owner-only |
| `logs/mcp-hub.<date>.log` | Rolling daily logs, redacted. Never MCP payloads. Kept for `logRetentionDays` and under 64 MiB in all (ADR-0045). | owner-only |
| `call-log/<serverId>.<date>.jsonl` | Only when call-log persistence is switched on for that server: one finished call per line, as kept. May contain payloads. Kept for its `retentionDays` and under its `maxFileBytes` in all (ADR-0046). | owner-only |
| `state.json` | The small amount of state that must survive a restart: auth blocks (ADR-0017), `lastSeenVersion` (ADR-0019), `autostartOffered` and `trayNoticeShown` (ADR-0021), `lastNotifiedUpdate` (ADR-0062). | owner-only |

`secrets.vault` and `secrets.index.json` sit in the config directory, next to
`config.json` (ADR-0039).

### 1.1 `secrets.vault`

```jsonc
{
  "schemaVersion": 1,
  "kdf": {
    "algorithm": "argon2id",
    "version": 19,
    "memoryKib": 65536,
    "iterations": 3,
    "parallelism": 4,
    "salt": "<base64, 16 bytes>"
  },
  // "mcp-hub vault check", sealed with associated data "check": opens only with
  // the right key, so a wrong password is told apart from a damaged file.
  "check": { "nonce": "<base64, 12 bytes>", "ciphertext": "<base64>" },
  // One entry per reference. Associated data: "entry:" + the reference.
  "entries": {
    "<serverId>/SAP_PASSWORD": { "nonce": "<base64>", "ciphertext": "<base64>" }
  }
}
```

- The key is 32 bytes from Argon2id over the master password with the header's
  parameters; the cipher is AES-256-GCM, and `ciphertext` carries its tag.
- Every entry has its own random nonce, drawn again on every write.
- A file whose `schemaVersion` the hub does not know, or whose `kdf` asks for more than
  1 GiB, 16 passes or 16 lanes, is refused rather than opened.

---

## 2. `config.json`

```jsonc
{
  "schemaVersion": 2,                   // 2 since accounts (ADR-0061)
  "settings": {
    "secretBackend": "keychain",        // "keychain" | "fileVault"
    "startMinimisedToTray": true,
    "autostartOnLogin": false,         // follows the OS login item (ADR-0045)
    "updateChannel": "stable",          // "stable" | "beta"
    "autoCheckUpdates": true,
    "catalogRefreshIntervalHours": 24,
    "endpoint": {
      "httpPort": 7801,                 // ADR-0025; read, not used: no HTTP endpoint yet (ADR-0056)
      "portFallbackAttempts": 5
    },
    "logLevel": "info",
    "logRetentionDays": 14,
    "defaultCallTimeoutMs": 120000,

    "callLog": {
      "defaultCaptureLevel": "summary",   // "off" | "summary" | "full" | "trace"
      "maxEntriesPerServer": 500,
      "maxBytesPerServer": 8388608,
      "maxBytesTotal": 67108864,
      "maxPayloadBytes": 65536,
      "maxPinnedPerServer": 50
    },
    "reachability": {
      "probeTimeoutMs": 3000,
      "reprobeIntervalSeconds": 60
    },
    "notifications": {                  // desktop notifications (ADR-0062)
      "updateAvailable": true,
      "loginBlocked": true,
      "signInNeeded": true
    }
  },
  "catalogSources": [
    {
      "id": "official",
      "url": "https://<org>.github.io/mcp-hub/catalog/index.json",
      "trusted": true,
      "enabled": true
    }
  ],
  "servers": [ /* ServerConfig, see §3 */ ],
  "accounts": [ /* Account, see §2.1; omitted when there are none */ ]
}
```

Rules:

- **Unknown keys are preserved at every level** — the top level, `settings`, each server,
  its `transport`, every nested block — and written back unchanged on save. A newer app
  may add an optional field anywhere without bumping `schemaVersion` (§8); an older app
  that saves the file must not silently delete it.
- A `schemaVersion` higher than the app understands is a hard stop with a clear message —
  the app must not write a file it cannot read.
- Fields omitted from the file take the defaults shown here and are written out on the
  next save. `null` where shown means "inherit": a server's `limits.callTimeoutMs` and
  `callLog.captureLevel` fall back to `settings`, `reachability` is inferred from the
  transport, `cwd` is the per-server directory.
- A file that fails to load — not JSON, an unknown enum value, a validation error — is
  reported with the path of the offending value (`servers[2].transport.command`). The hub
  then runs with no servers and **refuses to save** until the file loads again, so a
  broken file is never overwritten by an empty one.

### 2.1 `accounts`

A user and a password several servers use (ADR-0061).

```jsonc
{
  "id": "acc_01HQ...",                  // ULID, stable, never reused
  "name": "SAP account",                // unique, case ignored
  "kind": "sap-id",                     // optional: the service it signs in to;
                                        // lower-case letters, digits, '.', '-', at most 40
  "user": "S0012345678",                // not a secret: written in the file
  "revision": 2,                        // optional: raised with each new password
  "createdAt": "2026-12-16T10:00:00Z",
  "updatedAt": "2026-12-16T10:00:00Z"
}
```

The password is in the secret store under `account/<accountId>/password` (§3.2). A
server uses an account through its values: a literal with `"account": "<accountId>"`
holds the account's user, and a secret whose `ref` is the account's password holds its
password and its `revision`. Saving the account writes both into every linked value, so
the servers' entries change with it. An account cannot be deleted while a value names
it.

---

## 3. `ServerConfig`

```jsonc
{
  "id": "srv_01HQ...",                  // ULID, stable, never reused
  "alias": "sap-dev",                   // ^[a-z0-9][a-z0-9-]{0,30}$, unique
  "displayName": "SAP Dev System",
  "description": "ABAP dev system, read-only user",
  "enabled": true,
  "startPolicy": "eager",               // "eager" | "lazy" | "manual"
  "tags": ["sap", "dev"],

  "transport": { /* §3.1 */ },

  "health": {
    "pingIntervalSeconds": 30,
    "failureThreshold": 3
  },
  "restart": {
    "initialBackoffMs": 1000,
    "maxBackoffMs": 60000,
    "maxConsecutiveFailures": 5,        // transport/crash failures only — never auth
    "maxAuthFailures": 1                // ADR-0017; failures the hub cannot tell from a failed
                                        // login before it blocks; a recognised one blocks at once
  },

  "reachability": {                     // ADR-0016; null = infer from transport
    "probe": {
      "kind": "tcp",                    // "tcp" | "tls" | "http" | "none"
      "host": "sap-dev.example.com",
      "port": 44300,
      "url": null,                      // http only: the URL to send HEAD to
      "timeoutMs": 3000
    },
    "hint": "Reachable only over the company VPN."
  },

  "auth": {                             // ADR-0034; omitted = no patterns known
    "failurePatterns": ["(?i)logon not possible"],   // regex, against error and stderr,
                                        // at start and while running (ADR-0038)
    "lockoutAfterAttempts": 3           // what the target system tolerates; shown only
  },

  "callLog": {
    "captureLevel": null,               // null = use the global default
    "persistToDisk": false,             // ADR-0046
    "retentionDays": 7,
    "maxFileBytes": 52428800            // all of the server's files together
  },
  "limits": {
    "callTimeoutMs": 120000,
    "startTimeoutMs": 30000,
    "maxResponseBytes": 8388608,      // read, not enforced yet (ADR-0056)
    "drainGraceMs": 5000              // ADR-0022; user-initiated stops only
  },

  "capabilityFilter": {                 // optional; read, not applied yet (ADR-0056)
    "tools": { "allow": ["*"], "deny": ["dangerous_*"] }
  },

  "origin": {                           // present when created from a template
    "templateId": "sap-abap-adt",
    "templateVersion": "1.4.0",
    "sourceId": "official",
    "parameters": { "host": "...", "client": "100" },  // secret params excluded
    "ignoredVersion": "1.5.0"           // optional: a newer version the user skipped (ADR-0049)
  },

  "createdAt": "2026-12-08T10:00:00Z",
  "updatedAt": "2026-12-08T10:00:00Z"
}
```

### 3.1 `transport` — a tagged union

**stdio**

```jsonc
{
  "type": "stdio",
  "command": "npx",
  "args": ["-y", "@example/mcp-server"],
  "cwd": null,                          // null = per-server dir under app data
  "env": {
    "EXAMPLE_HOST": { "kind": "literal", "value": "dev.example.com" },
    "EXAMPLE_TOKEN": { "kind": "secret", "ref": "srv_01HQ.../EXAMPLE_TOKEN" }
  }
}
```

**http** (streamable HTTP; `sse` is accepted for legacy servers and marked deprecated,
but has no client in this build and fails with a reason, ADR-0035)

`url` must be `https`, except on this machine (`localhost`, `127.0.0.0/8`, `::1`; not a
name under `.localhost`, ADR-0057).
Header names the MCP transport sets itself (`Accept`, `Content-Type`, `Mcp-Session-Id`,
`MCP-Protocol-Version`, …) are refused. A header may hold a literal credential, though the
form offers to move it to the secret store. `auth.kind` `bearer` sends the secret under
`tokenRef` as a bearer token; the edit form and a catalog install keep it at
`<serverId>/bearer` (ADR-0068). `oauth` signs in (ADR-0055): `tokenRef` names the secret
holding the sign-in, which the form sets to `<serverId>/oauth`; `scopes` and `clientId`
(a client registered with the provider beforehand, no client secret) are optional; and
`authorizationServer` names the issuer to use instead of discovering it.
Without a `reachability.probe` block the probe target is this `url` (ADR-0035).

```jsonc
{
  "type": "http",
  "url": "https://mcp.example.com/mcp",
  "headers": {
    "X-Tenant": { "kind": "literal", "value": "acme" }
  },
  "auth": {
    "kind": "oauth",                    // "none" | "bearer" | "oauth"
    "tokenRef": "srv_01HQ.../oauth",
    "authorizationServer": null,        // null = discover
    "scopes": ["mcp:tools"],
    "clientId": null                    // null = register dynamically
  }
}
```

### 3.2 `SecretRef`

Format `"<serverId>/<name>"`, `"account/<accountId>/<name>"` for an account's password
(ADR-0061), or `"catalog/<sourceId>/<name>"` for non-server secrets. An account
reference must name an account the file holds.
`<name>` is 1–128 characters of `A–Z a–z 0–9 _ . -`; the loader rejects anything else.
It is an opaque key into the `SecretStore` — the store decides how to map it onto a
keychain entry or a vault record. A `SecretRef` is safe to log; a secret value is not.

A secret value in `env` or `headers` may carry `"revision": <n>`. `mcp-hub-secrets`
raises it each time it gives the reference a new value, so the entry changes with the
value: the hub restarts the server and lifts a login block, as editing a literal would
(ADR-0034, ADR-0039). It is absent until the first change and means nothing else.

```jsonc
"SAP_PASSWORD": { "kind": "secret", "ref": "srv_01HQ.../SAP_PASSWORD", "revision": 2 }
```

A literal may carry `"account": "<accountId>"`: it is that account's user, and saving
the account rewrites it (ADR-0061).

```jsonc
"SAP_USERNAME": { "kind": "literal", "value": "S0012345678", "account": "acc_01HQ..." },
"SAP_PASSWORD": { "kind": "secret", "ref": "account/acc_01HQ.../password", "revision": 2 }
```

---

## 4. Runtime state (in memory only)

```rust
struct ServerState {
    status: Status,            // Disabled | Stopped | Probing | Unreachable | Starting
                               // | Ready | Degraded | Failed | NeedsAuth | AuthBlocked
                               // | NeedsUnlock | Stopping
    since: Instant,
    pid: Option<u32>,
    protocolVersion: Option<String>,
    serverInfo: Option<Implementation>,     // name/version reported by the server
    counts: Counts,                         // tools, resources, resource templates, prompts
    consecutiveFailures: u32,
    nextRetryAt: Option<Instant>,
    lastError: Option<ErrorRecord>,         // verbatim message + code + timestamp
    stats: Stats,                           // calls, errors, p50/p95 latency, last call

    lastProbe: Option<ProbeResult>,         // target, outcome, rtt, timestamp
    nextProbeAt: Option<Instant>,
    authFailures: u32,                      // mirrored from state.json
    authBlockedSince: Option<DateTime>,     // Some(_) means AuthBlocked
    captureLevel: CaptureLevel,             // effective level after override resolution
}
```

Not persisted (ADR-0008), with one deliberate exception: `authFailures` and
`authBlockedSince` are mirrored into `state.json`, because an auth block that a restart
clears would defeat its own purpose (ADR-0017).

The clients connected right now are in memory only too, one entry per session on the
hub's endpoint (ADR-0044):

```rust
struct ConnectedClient {
    id: u64,                       // this hub run's number for the session
    name: Option<String>,          // clientInfo as the client gave it: untrusted text
    version: Option<String>,
    connectedAt: DateTime,
    calls: u64,                    // tools/call, resources/read, prompts/get it sent
}
```

### 4.1 `state.json`

```jsonc
{
  "schemaVersion": 1,
  "auth": {
    "srv_01HQ...": {
      "failures": 1,                    // possible login failures since the last good start
      "blockedSince": "2026-12-09T10:00:00Z",   // null = not blocked
      "reason": "[sap-dev] logon not possible: wrong password"
    }
  },
  "trayNoticeShown": true,              // the one-off close-to-tray notice was shown (ADR-0021)
  "autostartOffered": true,             // autostart was offered once, whatever the answer (ADR-0045)
  "lastSeenVersion": "0.1.0",           // the last version whose What's new was seen (ADR-0019)
  "lastNotifiedUpdate": "0.2.0"         // the last version a notification announced (ADR-0062)
}
```

`trayNoticeShown` and `autostartOffered` are written only when true, `lastSeenVersion`
and `lastNotifiedUpdate` only when set.

Written atomically, unknown keys kept. An entry goes when its server leaves the
configuration, or when a change to the server's transport clears it (ADR-0034). A file
that exists but cannot be read is never overwritten; servers with credentials then start
`AuthBlocked`.

The UI derives everything it shows from this plus `ServerConfig`.

---

## 5. The exposed capability map

```rust
struct ExposedName {
    exposed: String,        // "sap-dev_GetTable"
    server_id: ServerId,
    original: String,       // "GetTable"
    kind: CapabilityKind,   // Tool | Prompt | Resource
}
```

Built at discovery, rebuilt on downstream `list_changed`. Routing looks up `exposed`;
it never re-derives the original name by splitting the string, because original names
may themselves contain `_`. Resources are the exception: `mcphub://{alias}/{uri}` is
routed by stripping the prefix, because a template expands to URIs no listing contains
(ADR-0033).

---

## 6. Templates and catalog entries

The full schema lives in [CATALOG.md](CATALOG.md). The data-model contract here:

- A catalog entry and a local template share one `Template` type; the only difference
  is provenance.
- Instantiating a `Template` with a `ParameterSet` yields a `ServerConfig` plus a set of
  `(SecretRef, SecretString)` pairs that go directly to the store.
- `ServerConfig.origin` keeps the template id, version, source and the non-secret
  parameter values, so the UI can offer a re-render when the template changes and can
  show what a server was built from.
- A catalog source's `id` is lower-case letters, digits and dashes, at most 40, since it
  names its cache file. Its `url` is HTTPS, or plain HTTP to this machine. `trusted`
  counts only for the source `official`; every other source is untrusted whatever it
  says (ADR-0049).

---

## 7. Identity and naming rules

| Field | Rule |
|---|---|
| `ServerConfig.id` | ULID, generated once, never changes, never reused after delete. |
| `ServerConfig.alias` | `^[a-z0-9][a-z0-9-]{0,30}$`, unique, user-editable, and **not** `hub` — that alias would produce names colliding with the hub's own meta tools. Changing it changes exposed tool names — warn. |
| Exposed name | `{alias}_{original}`, at most 128 bytes. On overflow the start of the original is kept, the rest dropped, and `_` plus a 4-hex hash of the full original appended. |
| `hub_*` | Reserved for the hub's own tools. No downstream name can land there, because the alias `hub` is refused. |
| `SecretRef` | `<serverId>/<name>`, `account/<accountId>/<name>` for an account's password (ADR-0061), or `catalog/<sourceId>/<name>` for non-server secrets (§3.2); survives alias renames because it uses the id. |

---

## 8. Migrations

- `schemaVersion` is bumped only for a breaking change. Additive, optional fields do not
  bump it — they survive an older app's save because unknown keys are preserved (§2).
  A new **value** of an existing enum (a transport `type`, a `startPolicy`, a probe
  `kind`) *is* breaking: an older app cannot load it, so it bumps the version and the
  older app stops with a clear message instead of guessing.
- Each migration is a named function N → N+1 with a committed fixture of a real file at
  version N, and a test asserting the result.
- 1 → 2 (ADR-0061) changes nothing: accounts bring secret references a version-1 app
  rejects, and a version-1 file has none.
- A backup is written before any migration runs, and its path is reported in the UI.
- Migrations never touch the secret store; if a migration needs to move secrets, that is
  a separate, explicit, resumable step.

---

## 9. `CallRecord`

One record per request/response pair (ADR-0014). This is what the call log shows and
what answers "what went to the server, and what came back".

```rust
struct CallRecord {
    id: CallId,                     // ULID without prefix, monotonic, usable as a cursor
    server_id: ServerId,
    alias: String,                  // denormalised so a deleted server's history still reads
    origin: Origin,                 // Client { client_name } | Manual | Hub (health, discovery;
                                    // recorded only at `trace`, ADR-0036)
    kind: CallKind,                 // ToolCall | ResourceRead | PromptGet | ListTools
                                    // | Ping | Initialize | Other(String)
    method: String,                 // the JSON-RPC method
    target: Option<String>,         // tool/resource/prompt name, exposed form
    original_target: Option<String>,// the downstream name it was routed to

    started_at: DateTime,
    duration_ms: Option<u64>,       // None while in flight
    outcome: Outcome,               // InFlight | Ok | ToolError | ProtocolError
                                    // | Timeout | Cancelled | TransportError

    request: Option<Payload>,       // None below capture level `full`
    response: Option<Payload>,
    frames: Option<Vec<Frame>>,     // only at capture level `trace`, at most 64 (ADR-0042)
    dropped_frames: u32,            // frames past that cap, not kept

    request_bytes: u64,             // always recorded, even at `summary`
    response_bytes: u64,
    error: Option<ErrorRecord>,
    pinned: bool,
}

struct Payload {
    json: serde_json::Value,        // when cut: the start of the JSON text, as a string
    truncated_bytes: u64,           // 0 when complete
    redactions: u32,                // how many values were masked
}

struct Frame {                      // one raw JSON-RPC message (ADR-0042)
    outgoing: bool,                 // sent by the hub
    at: DateTime,
    method: Option<String>,         // None for an answer
    bytes: u64,                     // size on the wire
    message: Payload,               // masked and cut like a payload
}
```

Rules:

- `request_bytes`/`response_bytes` and timing are recorded at **every** level except
  `off`, so the log is useful for spotting a slow or oversized call without keeping any
  content.
- `truncated_bytes > 0` must be visible in the UI. A truncated payload is never shown as
  if it were complete.
- `redactions` is shown too, so a masked value is never mistaken for the real one.
- `ToolError` means the server answered with `isError: true` — a successful round trip
  reporting a failure. It is not the same as `ProtocolError`, and the two must not be
  collapsed in the UI.
- Records are evicted by the bounds in BACKEND.md §8.2. Eviction is silent but the UI
  shows how many records the buffer currently holds against its cap.

---

## 10. `SavedCall`

```jsonc
{
  "id": "call_01HQ...",
  "serverId": "srv_01HQ...",
  "name": "Read T000 in client 100",
  "kind": "toolCall",                // or resourceRead, promptGet
  "target": "GetTableContents",      // downstream name or URI; survives an alias rename
  "arguments": { "table": "T000", "rows": 10 },
  "createdAt": "2026-12-08T10:00:00Z",
  "lastRunAt": null,
  "lastOutcome": null                // a RunOutcome: ok, toolError, protocolError, timeout,
                                     // cancelled, transportError, invalid, notServing
}
```

Stored under `saved-calls/<serverId>.json`, next to `config.json`, one array per server;
the file goes when its last call does, and with its server. Arguments are plain config
data and must not contain credentials: the hub refuses to save a call whose arguments hold
a value the server's run must not show, or a non-empty value under a credential's name,
and says which argument (ADR-0043).
Saved calls are what makes a template update or a credential change cheap to verify:
run the set, compare outcomes.

---

## 11. `whats-new.json`

A build artifact, not user data: generated by `scripts/whats-new.mjs` from the `v*` tags
during the release build (ADR-0019) and compiled into the app (ADR-0053). The committed
`src-tauri/whats-new.json` is an empty placeholder.

```jsonc
{
  "schemaVersion": 1,
  "releases": [
    {
      "version": "0.5.0",
      "date": "2026-12-20",
      "highlights": [
        {
          "title": "See every call Claude makes",
          "body": "The call log records what was sent to each server and what came back.",
          "link": "app://calls"
        },
        {
          "title": "Run a tool by hand",
          "body": "Test a tool with your own arguments without going through Claude.",
          "link": "help://guides/testing-tools"
        }
      ],
      "features": ["Reachability probe before starting a server"],
      "fixes": ["Alias rename no longer drops the capability map"]
    }
  ]
}
```

- `highlights` comes from the hand-written `release-notes/<version>.md`: a `## Title`
  heading, the text under it, and an optional `Link: app://<route>` line (ADR-0053).
  `features` is the fallback, derived from `feat:` entries. At most 20 releases.
- A release with neither is included with both empty, and the app shows nothing for it
  rather than inventing significance.
- `link` accepts `app://<route>` and `help://<slug>` (optionally `#<anchor>`) only. An
  unknown scheme, or a slug that names no page under `docs/content`, fails the build — a
  dead link in a release note is noticed by users, not by us (ADR-0054).
- Ordered newest first. The app renders every entry newer than `lastSeenVersion`.
