# Roadmap

Milestones are ordered by risk, not by how satisfying they look. The riskiest
assumption in this project is that the Rust MCP SDK can proxy a real server cleanly;
M1 exists to prove or disprove that before any UI work.

Each milestone states what "done" means. A milestone is not done because the code
exists — it is done when the stated check passes.

---

## M0 — Skeleton

Repository scaffolding, nothing functional.

- Cargo workspace: `crates/hub-core`, `crates/hub-bridge`, `src-tauri`.
- Nuxt 4 + Nuxt UI 4 app in `app/`, SPA mode, rendering an empty shell in the Tauri window.
- CI: fmt, clippy with `-D warnings`, test, frontend lint and typecheck,
  `renovate-config-validator --strict`, and a pull-request-title check against the
  conventional-commit format (ADR-0027).
- `.gitattributes`, and branch protection on `main`: squash merge only, no direct pushes.
- `rust-toolchain.toml`, pinned dependency versions.
- `changelogen` wired up, with `--hideAuthorEmail`, `scripts/strip-gitmoji.mjs` and
  `scripts/check-no-emails.mjs` in one pipeline, and CI running it on every pull request
  (ADR-0018, ADR-0027).
- `scripts/sync-version` keeping `package.json`, `Cargo.toml` and `tauri.conf.json` in
  step, with the CI check that fails on a mismatch.

**Done when** `cargo test` and the frontend checks pass in CI, and `tauri dev` opens a
window served by Nuxt.

---

## M1 — Proxy spike (the risk milestone)

One hard-coded downstream stdio server, no UI, no config, no secrets.

The hub runs headless from `cargo run -p hub-core --example spike`, which takes the
downstream command as argv (replaced in M2 by `--example hub`, which reads `config.json`);
the Tauri app keeps its M0 state until M4. The real server
for the done-criterion is `@modelcontextprotocol/server-everything`, started with
`node.exe` directly (OQ-5, since resolved by ADR-0030). Automated tests use a `mock-mcp-server` binary instead, so CI
needs neither Node nor the network.

- `hub-core` spawns it, completes the MCP handshake, lists its tools.
- The hub serves its own MCP endpoint over the IPC transport.
- `mcp-hub-bridge` connects, and Claude Desktop sees the downstream tools namespaced.
- A tool call round-trips end to end, including an error case and a timeout.

**Done when** a tool of a real third-party MCP server can be called from Claude through
the hub, and killing the downstream process produces a clean error rather than a hang.

If `rmcp` cannot do this cleanly, stop and reconsider ADR-0002 before building further.

---

## M2 — Configuration and lifecycle

Delivered in eight pull requests, in this order, so each one is reviewable on its own:
1. `config.json`.
2. Program resolution and npm shims (ADR-0030).
3. Registry, supervisor, several stdio servers at once, and the development hub.
4. Runtime changes: `config.json` is watched, so a hand edit enables, disables, adds or
   removes servers live, with `list_changed` going to clients. Also the `hub_*` tools.
5. Resources and prompts through the aggregator, with their `mcphub://` URIs.
6. Reachability probe, failure classification, the auth budget and `state.json`.
7. Remote HTTP servers.
8. The call log.

The done-check below runs after (6) and again at the end.

Until the UI exists, the hub runs from `cargo run -p hub-core --example hub`. That
development hub serves every server in `config.json` and is not shipped. The hub moves
into the Tauri app together with the UI in M4. Changes made while it runs come from
editing `config.json` by hand, which step 4 picks up.

- `config.json`: load, validate, atomic save, backups, migration harness.
- Registry plus supervisor: start policies, health pings, backoff, the full state machine.
- Multiple servers at once, stdio and remote HTTP.
- Program resolution through `PATH`/`PATHEXT`, and on Windows npm-shim resolution with
  the refusal of every other batch file, tested against shim fixtures from real installs
  (ADR-0030).
- Enable/disable at runtime with `list_changed` propagation, driven by edits to
  `config.json` until the UI exists.
- Resources and prompts aggregated like tools, with `mcphub://{alias}/…` URIs.
- `hub_status`, `hub_list_servers`, `hub_reconnect`, `hub_describe_server`.
- Reachability probe, the `Unreachable` state and the re-probe schedule (ADR-0016).
- Failure classification and the auth-attempt budget with its persisted block (ADR-0017).
- The call log: `CallRecord`, capture levels, the ring buffer and its bounds (ADR-0014).
- The `mock-mcp-server` misbehaviour harness and the supervisor tests that use it,
  including a mode that always rejects credentials (since step 6). Crashes, hangs, failed starts and
  `list_changed` floods are in since step 4.

**Done when** three servers run concurrently, one can be disabled and re-enabled while
Claude is connected and Claude's tool list follows without a restart, a crashing server
restarts with backoff without affecting the others, a server whose host is unreachable
shows as `Unreachable` and recovers by itself once it is reachable again, and a server
with wrong credentials has made **exactly one** login attempt — across a hub restart.

---

## M3 — Secrets

- `SecretStore` trait, `KeychainStore`, `FileVaultStore`.
- Secret references in config, resolution at spawn and request time, zeroizing wrappers.
- Lock/unlock flow and the `NeedsUnlock` state.
- Redaction at capture for logs, the ring buffer and the stderr buffer. A server that
  echoes its token on stderr must not hand it to `hub_describe_server`, and so to Claude.
- Migration between backends.
- `mcp-hub-secrets`, to set, import, list and remove secrets before the UI exists
  (ADR-0039).

**Done when** no secret value appears anywhere in `config.json`, the logs, a diagnostics
bundle or an export — verified by a test that greps every produced artifact for a known
canary value. That test is `crates/hub-core/tests/canary.rs`; the diagnostics bundle
joined it in M4.7 (ADR-0045).

---

## M4 — The application

The first version a person other than the author could use.

- Dashboard, server detail with logs and capabilities, add-server flows, settings.
- Tray, window state, close-to-tray with its one-off notice, explicit Quit with its
  warning, and the one-time autostart offer after a client connects (ADR-0021; the
  offer in M4.7, release builds only, ADR-0045).
- Client detection and installation for Claude Desktop and Claude Code, with a config
  diff, and importing their servers or a pasted JSON block into the hub (M4.6,
  ADR-0044).
- Which clients are connected right now: each session on the hub's endpoint with the
  name and version its client gave, since when, and how many calls it made; listed on
  `/clients` and counted in the status bar (M4.6).
- The file log, and the diagnostics bundle (BACKEND.md §8.1, §8.4), with the canary test
  grepping it (M4.7, ADR-0045).
- Generated DTO types shared between Rust and TypeScript.
- Call log UI: global and per-server, live-follow, filters, request/response detail,
  capture-level switch, pinning and export. Raw frames at `trace` (the inspector) and
  per-server persistence with its warning arrive here too (ADR-0036); persistence as a
  step of its own (M4.8, ADR-0046).
- Tool runner: schema-generated form, raw-JSON mode, result panel, saved calls; also
  resources, prompts, a ping and a cancel, checked against the schema first (ADR-0043).
- `Unreachable` and `AuthBlocked` rendered as actionable states with their one clear fix.

**Done when** someone can install the app, connect Claude, add a server manually with a
credential and use it — without reading the source — and can answer "what did Claude
send to this server, and what came back?" from the UI alone.

---

## M5 — Catalog and templates

Four steps (ADR-0047):

- Template schema, strict renderer, parameter forms, install confirmation;
  multi-instantiation with alias suggestions; the seed catalog in the bundle, from
  `catalog/`; the SAP template (`mcp-abap-adt`) as the proving case (M5.1).
- Catalog fetch, cache, ETag, offline fallback, signature, trust badges, "template
  updated" (M5.2).
- Save-as-template, import, export (M5.3, ADR-0050).
- CI validation for catalog entries; the official catalog signed and published to Pages
  (M5.4, ADR-0051).

**Done when** the SAP template can be instantiated three times for three systems, each
with its own credentials, in under a minute each, and a catalog entry added by pull
request appears in an already-installed app without an app update.

---

## M6 — Public release

Four steps (ADR-0053):

- Tauri updater, signed release pipeline, channels (UPDATES.md); generated changelog as
  the GitHub Release body, and the What's new panel fed from it (M6.1). Pulled forward
  before: unsigned alpha pre-releases for all three systems with the bridge in the app
  (ADR-0048).
- Docs site on GitHub Pages (Nuxt Content), the `build-help` step producing the bundled
  offline help, and the error-code index with its CI check (M6.2).
- Remote-server OAuth: discovery, dynamic registration, PKCE, refresh, `NeedsAuth`
  (M6.3, ADR-0055).
- README, LICENSE, CONTRIBUTING, issue templates; a security pass against the
  SECURITY.md §12 checklist (M6.4, ADR-0056).

**Done when** a stranger can install from a GitHub Release, follow the getting-started
guide to a working server, and receive the next version through the updater.

---

## 0.1.0 — First stable release

After M6 came the logo (ADR-0058), formatted release notes (ADR-0059), catalog groups
and the SAP entries (ADR-0060), accounts (ADR-0061), desktop notifications (ADR-0062)
and the GitHub Copilot clients (ADR-0063, ADR-0064), each tried in a beta. ADR-0065
decides what the first stable version needs:

- The user docs and this spec checked against the code and corrected.
- The app's messages name the app, not `mcp-hub-secrets`, which stays out of the
  installers (OQ-8).
- A stable tag's release notes cover everything since the previous stable tag.
- Shipped without code signing, on purpose.

**Done when** `v0.1.0` is published as the latest release, with the MSI, and a beta
install is offered it through the updater.

---

## Later, deliberately not now

Recorded so they do not creep into earlier milestones:

- Named profiles, with each client attachment selecting one, if the single global set
  of ADR-0024 proves insufficient.
- Sandboxing or permission-scoping downstream servers.
- Usage metrics and call history (needs SQLite, revisits ADR-0008).
- Cursor and further GitHub Copilot homes (Visual Studio, JetBrains) as
  client integrations; VS Code came with ADR-0063, the Copilot app and CLI with ADR-0064.
- Team or multi-machine configuration sync.
- A headless/daemon mode without the GUI.
- The loopback streamable HTTP endpoint with its client token (ADR-0004, ADR-0025;
  SECURITY.md §3). Decided, not built: clients attach through the bridge only, and
  `settings.endpoint` is read but not used (ADR-0056).
- Settings not built yet (FRONTEND.md §2, §6): the tray setting
  (`startMinimisedToTray`), the log level and log retention, and an explicit
  light/dark override.
- A command palette (`Ctrl/Cmd+K`) for jumping to a server and toggling it
  (FRONTEND.md §6).
- Applying a server's `capabilityFilter` (BACKEND.md §2): read and validated, not
  applied yet.
- Code signing for Windows and macOS (UPDATES.md §4, ADR-0065).
- Screenshots in the docs and the README (DOCS.md §4).
- A stable path to the bridge for the AppImage, so it can be installed into a client
  (ADR-0048, ADR-0065).
- JSON Schemas for config and catalog (OQ-7).
