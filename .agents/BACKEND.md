# Backend

The backend is Rust: a `hub-core` library crate holding all domain logic, a Tauri
binary that wraps it in a desktop app, and a `hub-bridge` binary that Claude Desktop
spawns. See [ARCHITECTURE.md](ARCHITECTURE.md) for how the pieces fit, and
[DECISIONS.md](DECISIONS.md) for why.

---

## 1. Crates and dependencies

Workspace at the repository root, members `crates/hub-core`, `crates/hub-bridge`,
`src-tauri`.

| Concern | Crate | Notes |
|---|---|---|
| MCP protocol | `rmcp` 3.x | Official Rust SDK. Features: `server`, `client`, `macros`, `auth`, `transport-io`. Pin exactly; review on upgrade. |
| Async runtime | `tokio` | Multi-thread runtime, `process`, `net`, `sync`, `time`, `signal`. |
| HTTP server | `axum` | The loopback `/mcp` endpoint. |
| HTTP client | `reqwest` | `rustls-tls`, no OpenSSL. Catalog, updater checks, OAuth. |
| Serialisation | `serde`, `serde_json` | `deny_unknown_fields` only where strictness helps; the config loader must tolerate forward-compatible extras. |
| Schema | `schemars` | Generate JSON Schema for config and catalog from the Rust types; the schemas are build artifacts, not hand-written. |
| Secrets | `keyring`, `aes-gcm`, `argon2`, `zeroize` | See §6. |
| Errors | `thiserror` (core), `anyhow` (binaries) | Core returns typed errors; binaries may use `anyhow` at the edge. |
| Logging | `tracing`, `tracing-subscriber`, `tracing-appender` | Structured, rolling file output plus the in-memory ring buffer. |
| Time | `time` or `chrono` | Match whatever `rmcp` already pulls in; do not add a second one. |

Rust edition and MSRV are pinned in `rust-toolchain.toml`. No nightly.

---

## 2. Module responsibilities

### `config`

Owns `config.json`: load, validate, migrate, save. Saving is write-to-temp,
`fsync`, rename — never truncate-in-place. Each save first writes a timestamped backup
into `config.backups/`, keeping the last N. A load failure never destroys the file: the
hub starts with an empty registry and reports a load error prominently so the user can
fix or restore.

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
  the secret store at request time and never cached in the config.

Health is an MCP `ping` on an interval, with the failure threshold and interval
configurable per server. Restart backoff: exponential from 1s, factor 2, cap 60s,
full jitter, `maxConsecutiveFailures` before giving up and staying `Failed`.

### `aggregator`

Builds and holds the exposed capability view. Responsibilities:

- Discover tools, resources, prompts from every `Ready` server.
- Apply the naming rules of ADR-0007 and maintain the bidirectional name map.
- Route `tools/call`, `resources/read`, `prompts/get` to the owning server.
- Subscribe to downstream `list_changed` notifications and recompute incrementally.
- Debounce: coalesce bursts of changes into one upstream `list_changed` (target 250ms)
  so a restart storm does not spam the client.

### `server` — the hub's own MCP surface

Serves the aggregated view, plus meta tools that let the model and the user diagnose
the hub from inside Claude. The `hub_` prefix is reserved.

| Tool | Purpose |
|---|---|
| `hub_status` | All servers with state, exposed tool count, last error, uptime. |
| `hub_list_servers` | Compact list with aliases and enabled flags. |
| `hub_reconnect` | Restart one server by alias, or all failed ones. |
| `hub_describe_server` | Capabilities, transport, runtime, recent log lines for one server. |

Mutating hub configuration from inside the model's context is deliberately **not**
offered: enabling, adding or removing a server is a user action in the UI. Revisit only
with an explicit decision recorded as an ADR.

### `transport`

Two listeners, one core:

- **IPC**: named pipe `\\.\pipe\mcp-hub.<user-sid-hash>` on Windows; Unix domain socket
  at `$XDG_RUNTIME_DIR/mcp-hub.sock` (mode `0600`) elsewhere. First frame from the
  bridge is a hello carrying the runtime token; a mismatch closes the connection.
- **HTTP**: `axum` bound to `127.0.0.1` on an ephemeral port, `POST /mcp` implementing
  streamable HTTP per revision `2026-07-28`, `Authorization: Bearer <token>` required,
  `Origin` checked, plus `GET /healthz` returning version and readiness. Never bind
  `0.0.0.0`.

### `clients`

Trait `McpClientIntegration` with `detect()`, `read_entry()`, `write_entry()`,
`snippet()`. Implementations for Claude Code and Claude Desktop in v1. Writing a client
config is always explicit, always backed up first, and always shown as a diff before it
is applied.

---

## 3. Tauri commands

The shell exposes the core to the WebView. Commands are thin, take and return
`serde`-able DTOs, and map core errors to a stable `{ code, message, detail }` shape so
the UI can react to `code` rather than parse prose.

```
servers_list            servers_get(id)         servers_add(draft)
servers_update(id, patch)                       servers_remove(id)
servers_set_enabled(id, bool)                   servers_restart(id)
servers_test(draft)     servers_logs(id, opts)  servers_capabilities(id)

secrets_status          secrets_unlock(password)        secrets_set(ref, value)
secrets_remove(ref)     secrets_migrate(target_backend)

catalog_sources_list    catalog_sources_add(url)        catalog_sources_remove(id)
catalog_refresh(force)  catalog_entries(query)          catalog_instantiate(entry, params)
catalog_save_as_template(server_id)

clients_detect          clients_install(client_id)      clients_snippet(client_id)

hub_runtime_info        hub_logs(opts)          settings_get   settings_set(patch)
updates_check           updates_install
```

Events pushed to the UI: `server:state`, `server:log`, `registry:changed`,
`catalog:refreshed`, `secrets:locked`, `update:available`, `update:progress`.

---

## 4. Error model

```rust
pub enum HubError {
    Config { .. }, Secret { .. }, Spawn { .. }, Handshake { .. },
    Transport { .. }, Auth { .. }, Catalog { .. }, Timeout { .. },
    NotFound { .. }, Validation { .. },
}
```

Rules:

- Every variant carries the `ServerId`/alias when one applies, and the underlying error
  as `source`.
- `Spawn` distinguishes "runtime not found on PATH" from "command failed", because the
  user-facing fix differs. ADR-0009 depends on this.
- Errors shown to the user keep the original message verbatim in a details pane; the
  summary line is a human-readable interpretation, never a replacement.
- Errors returned over MCP name the server and the cause. The hub never returns a
  plausible-looking empty result in place of an error.

---

## 5. Process spawning rules

- The child environment is constructed explicitly: a minimal inherited base (`PATH`,
  `HOME`/`USERPROFILE`, `TEMP`, locale) plus the server's declared env. The hub's own
  environment is not passed through wholesale.
- Secret-backed env values are resolved at spawn time and dropped from memory
  (`zeroize`) after the process is created.
- `cwd` defaults to a per-server working directory under the app data dir, not the
  hub's own cwd.
- Arguments are passed as an argv vector, never a concatenated shell string, and no
  shell is involved. On Windows, suppress the console window for child processes.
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

- `KeychainStore`: `keyring` crate, service name `de.<ns>.mcp-hub`, account the secret
  reference. Default backend.
- `FileVaultStore`: `secrets.vault` in the app data dir. Argon2id (parameters stored in
  the file header) derives a 32-byte key from the master password; AES-256-GCM with a
  fresh nonce per entry; the whole vault is rewritten atomically on change. Locked by
  default at start.
- Secret values are `SecretString`-like wrappers: no `Debug`/`Display` that reveals the
  value, zeroized on drop.
- Secrets are never written to `config.json`, never logged, never sent to the WebView.
  `secrets_set` goes one way only; the UI shows "set"/"not set", never the value.
- Migration between backends is explicit and re-encrypts entry by entry, verifying each
  before removing the source.

---

## 7. Catalog and templates

`catalog` fetches each source's index with `If-None-Match`, validates against the
catalog schema, and caches body plus ETag under the app data dir. Entries whose
`schemaVersion` is newer than the app understands are skipped with a visible notice,
not a hard failure.

Template rendering substitutes `${param}` placeholders in `command`, `args`, `env`,
`url` and `headers`. It is strict: an unknown placeholder, or a parameter missing
without a default, is an error. There is no expression evaluation, no conditionals, no
shell interpolation — see [CATALOG.md](CATALOG.md) for the schema and
[SECURITY.md](SECURITY.md) for why this stays deliberately dumb.

---

## 8. Logging and the inspector

- File logs: rolling daily under the app data dir, `RUST_LOG`-style filtering, retained
  for a configurable number of days.
- Per-server ring buffer in memory holding the last N JSON-RPC frames and stderr lines,
  surfaced in the UI Inspector. Capped by bytes, not just entries.
- Frames are redacted before they enter the buffer: known secret values and
  `Authorization` headers are masked.
- A "copy diagnostics" action produces a redacted bundle for bug reports; it must state
  exactly what it includes.

---

## 9. Testing

- Unit tests for naming/clamping/collisions, config migrations, template rendering,
  backoff timing, secret-reference resolution.
- A `mock-mcp-server` test binary that can be told to misbehave: slow handshake, crash
  on call, flood `list_changed`, emit invalid JSON, write garbage to stderr, hang on
  shutdown. Supervisor and aggregator tests drive it.
- Integration tests run the core headless, attach a real `rmcp` client, and assert the
  aggregated view and routing.
- No test may touch the real OS keychain: `SecretStore` is injected, and tests use an
  in-memory implementation.
