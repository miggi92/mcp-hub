# Frontend

Nuxt 4 + Nuxt UI 4, built as a static SPA and served by Tauri from the app bundle
(ADR-0003). The frontend holds no domain logic: it renders state from the Rust core and
sends intents back through Tauri IPC commands.

---

## 1. Setup

- Nuxt 4, `ssr: false`, `nitro.preset` producing a static client build into `app/dist`.
- Nuxt UI 4 (requires Nuxt 4; do not mix with Nuxt 3). Tailwind `@source` must match the
  Nuxt 4 directory layout.
- TypeScript strict. `@nuxt/eslint`. Vitest + `@nuxt/test-utils` for component tests.
- `@tauri-apps/api` for `invoke` and event listeners.
- Dev: Nuxt dev server on a fixed port, `tauri dev` points its `devUrl` at it.
- Icons are bundled at build time (`@iconify-json/lucide`) and never fetched
  (ADR-0040).
- No runtime network calls from the WebView. Catalog fetching, update checks and OAuth
  all happen in Rust. The CSP forbids remote connections; a component that needs remote
  data is a design error, not a CSP problem to loosen.
- The app does **not** use the Nuxt Content runtime. Help content arrives as a JSON tree
  per page plus a JSON index, produced at build time into the app's bundle (ADR-0013,
  ADR-0054), so the CSP needs no `wasm-unsafe-eval` and no SQLite WASM ships in the
  bundle. Nuxt Content is used only by the separate `docs/` site.
- The help tree is rendered by `HelpBody` through a strict allowlist of tags and
  attributes. There is no raw-HTML sink: no `v-html` anywhere in the app.

---

## 2. Information architecture

| Route | Purpose |
|---|---|
| `/` **Dashboard** | Every server as a card: state, alias, transport, exposed tool count, last error. Bulk actions. The one screen that answers "is everything working?". |
| `/servers/:id` **Detail** | Tabs: Overview, Configuration, Capabilities, **Run**, **Calls**, Logs, Login. |
| `/calls` **Call log** | Every call across all servers: live, filterable, bounded. The screen that answers "what did Claude send, and what came back?". |
| `/servers/:id/edit` | Edit a server with the same form as adding one by hand (ADR-0041). Secrets are set or not set, never shown; a value linked to an account says so (ADR-0061). |
| `/servers/new` **Add server** | Three paths: from catalog (M5), manual (M4.3), or import from an existing client config / pasted JSON block (with client detection, M4.6). |
| `/catalog` | Browse and search catalog entries, each with its source and a Trusted/Untrusted badge; the same list is the "From the catalog" tab of `/servers/new`. `/catalog/:source/:id` shows an entry, its parameter form and the install confirmation (ADR-0047). With `?server=<id>` it takes a newer version of that server's template instead, showing what changes first (ADR-0049). Local templates show here with a "Local" badge. |
| `/templates` | Local templates: import from a file or pasted JSON, export, delete. Installing goes through `/catalog/local/:id` (ADR-0050). |
| `/servers/:id/template` | Save a server as a template: its values as a checklist, each with a key and a label. Secrets and credential-looking values are always parameters (ADR-0050). |
| `/clients` | Detected MCP clients, whether the hub is installed in each, install/remove actions with a config diff, and copy-paste snippets. Above them, the clients connected right now: name and version as each introduced itself, since when, and its calls, linked to the call log. |
| `/settings` | Secret backend and vault, accounts (ADR-0061), the servers' defaults (call timeout, reachability check timeout and interval), the default capture level, notifications (ADR-0062), catalog sources, updates (channel, daily check, What's new), autostart, the diagnostics bundle, and restarting the hub. **Not built yet** (ROADMAP.md, "Later"): the tray setting (`startMinimisedToTray`), the log level and log retention, and the colour-mode override (§6); `config.json` holds the first three. |
| `/help`, `/help/<slug>` | Bundled docs: one page per docs page, searchable offline, with the online site's address (DOCS.md §3, §5). Error toasts and server cards link to their troubleshooting entry. |
| `/whats-new` | What changed since the version last run, for every version crossed (ADR-0019). Reachable from Settings at any time. |

Global: a status bar showing hub state (Ready / Locked / Degraded), the endpoint the
clients connect to, how many clients are connected (linking to `/clients`), and an update
badge when one is available.

---

## 3. State and data flow

- One Pinia store per domain that lives across pages: `servers`, `catalog`, `clients`,
  `calls`, `updates`. Settings, secrets and accounts are read by the settings page and
  its cards when shown, and kept in no store.
- Stores are populated once by a `*_list` command and then kept current by Tauri events
  (`server:state`, `server:removed`, `catalog:changed`, `clients:changed`,
  `call:started`, `update:changed`, …; BACKEND.md §3). No polling, no re-fetching a
  whole list after every mutation.
- `hubInvoke()` (`utils/hub.ts`) wraps `invoke` and maps the `{ code, message, detail }`
  error shape to a `HubError`. The composable `useHubAction()` runs an action the user
  asked for and shows a failure as a toast with the core's message and the verbatim
  detail. `useHubStatus()` follows the hub as a whole, `useUnlockDialog()` the vault's
  password prompt, `useHelp()` the bundled help.
- Command DTO types are generated from the Rust types with `ts-rs` (ADR-0040): `cargo
  test` writes them to `app/app/types/generated`, they are committed, and CI fails when
  they are stale. Hand-written mirrors of Rust structs are forbidden — they drift.
- The status bar reads `hub_runtime_info` once and then follows `hub:status`.
- Optimistic updates only for toggles that the core confirms within a few hundred ms
  (enable/disable); everything else waits for the real result.

---

## 4. Interaction rules

These exist because the app manages things that execute code and hold credentials.

- **Show the command before it runs.** Adding a server from the catalog or a template
  always ends in a confirmation that shows the rendered command, args, env keys and
  target URL, with secret values masked and the source named.
- **Secrets are write-only in the UI.** A secret field shows "set" or "not set", an
  action to replace it, and an action to clear it. There is no reveal. Values are never
  returned to the WebView.
- **Destructive actions are explicit.** Removing a server asks whether its secrets
  should be deleted too, and says that deletion is permanent. Renaming an alias warns
  that exposed tool names change.
- **Errors are never swallowed.** A failed server shows the verbatim error and the most
  recent stderr lines inline on its card, with a one-line interpretation above it.
- **Blocked is not failed.** `NeedsAuth` and `NeedsUnlock` render as actionable prompts
  with a primary action, visually distinct from `Failed`. For `NeedsAuth` the action is
  **Sign in**. While a sign-in is under way, the card shows the authorization address
  to copy and a way to cancel it (ADR-0055).
- **Offline is normal.** No screen may hard-fail because the catalog or the update check
  could not reach the network; show the cached state and a quiet staleness note.
- **A manual run really runs.** The tool runner is not a simulation. Before executing a
  tool that is not marked `readOnlyHint`, confirm, and say that the annotation comes from
  the server itself and is not a guarantee. Never pre-fill arguments with values that
  would be destructive if the user just presses the button: a default the server names
  is a hint, not a value (ADR-0043).
- **`Unreachable` reads as a circumstance, not a defect.** Show the probe target and, if
  the server config carries a `hint`, show it — "Reachable only over the company VPN"
  tells the user what to do; "connection refused" does not. Re-probing is automatic, and
  the card says when the next attempt is.
- **`AuthBlocked` explains itself.** It states that the hub stopped after N attempts to
  keep the account from being locked, how many attempts the target system allows if the
  template declared it, and offers exactly one primary action: fix the credential. "Try
  again" is secondary and spells out that it spends an attempt.
- **Capture level is always visible.** The call log shows the effective level and how
  many records are held against the cap. At `summary` it says plainly that payloads are
  not being recorded and offers the switch — a user must never conclude that an empty
  payload means an empty request.
- **Truncation and redaction are never silent.** A shortened payload shows how many bytes
  were dropped; a masked value shows as a redaction marker, never as an empty string.
- **What's new never blocks.** It appears as a dismissible panel, not a modal gate, and
  it never delays the hub becoming ready. A release with nothing user-visible shows
  nothing at all rather than a list of internal churn.

---

## 5. Components

Prefer Nuxt UI primitives; add only what is genuinely domain-specific.

- `ServerCard` — state dot, alias, transport badge, tool count, inline error, quick actions.
- `ServerStateBadge` — the one place that maps a state to colour and label, so the mapping cannot diverge.
- `HubLogo` — the logo's mark, inline so it follows the colour mode; decorative, next to the dashboard's heading and in the docs site's header (ADR-0058).
- `ServerForm` — add or edit a server by hand: stdio or remote, with live validation through `servers_check`. A value can be a literal, a secret, or linked to an account (ADR-0061).
- `ServerProblem` — what a server's card and page show for a state that needs the person: it picks `AuthBlockNotice`, `SignInNotice`, `ReachabilityNotice` or the unlock prompt, or shows the verbatim error.
- `ParameterForm` — renders a template's parameter schema, including secret fields. The hub checks the values (`catalog_preview`); the form shows its problems by parameter key.
- `LogViewer` — filterable, follow-tail, for the technical file log and stderr. Not virtualised: it shows the lines the hub keeps.
- `JsonView`, `JsonNode` — a payload, foldable when whole, its start as text when cut; cutting and masking are said.
- `CallLog` — the list of calls: rows newest first, drawn 200 at a time with older ones on request: time, server, method, target, duration, outcome, sizes. Live-follow toggle that holds new rows back while off. Filter by server, outcome, kind, origin and free text. The level, how full the log is, export and clear sit above it, and for one server the switch that writes its calls to disk (`CallLogDisk`, ADR-0046). Calls from an earlier run are marked. `CallOutcomeBadge` labels a row's outcome.
- `CallDetail` — request and response side by side, JSON with folding, copy-as-JSON, and copy-as-curl for a remote server with its headers as placeholders (ADR-0042). Shows truncation and redaction counts explicitly, and the raw frames at `trace` (`FrameList`).
- `CaptureLevelSelect` — `off` / `summary` / `full` / `trace`, global default plus per-server override, with a one-line explanation of what each level stores.
- `ToolRunner` — tool, resource or prompt picker, form generated from `inputSchema` (`SchemaForm`), raw-JSON toggle, run and cancel, ping, result panel (`RunResultView`, `RunOutcomeBadge`), save-as-saved-call (ADR-0043).
- `SavedCallList` — per-server saved calls with last outcome, run-one, run-all with one confirmation and a stop, edit in the runner, remove.
- `ReachabilityNotice` — for an `Unreachable` server: the probe target, its last error, the hint, when the next attempt is, and "Check now".
- `AuthBlockNotice` — why the hub stopped, how many attempts were used, the single action that clears it.
- `SignInNotice` — a server that waits for an OAuth sign-in: the action, the address to copy while it runs, and cancel (ADR-0055).
- `WhatsNewOffer` — after an update, a small card that offers What's new; dismissible, never blocking. The page `/whats-new` shows the highlights per version with their deep links.
- `UpdateCard` — the settings card for updates: the version running, the channel, the daily check, and a newer version with its formatted release notes (ADR-0059).
- `HubStatusBar` — the global status bar (§2).
- `AccountList` — the settings card for accounts: each with its servers; add, change, and delete one no server uses (ADR-0061).
- `AutostartOffer` — the one-time offer to start at login (§6).
- `HelpBody`, `HelpBanner`, `HelpLink` — the help tree through the allowlist, the note that the site may be newer, and a "What does this mean?" link into the help.
- `CatalogList` — the searchable entries as cards: name, summary, version, trust badge (and the source of an untrusted entry), how often installed, and how many entries could not be offered. A Refresh button, and the list again on `catalog:changed`.
- `CatalogSources` — the settings card: each source with its trust, where its entries come from now (bundled, fetched copy, nothing yet), how many, when last fetched and its last problem. Add by URL, remove with a confirmation; the official one cannot be removed (ADR-0049).
- `TemplateUpdateNotice` — on a server's card and page when its template has a newer version; leads to the review. The `catalog` store holds these by server id, read again on `catalog:changed`.
- `TemplateChanges` — the review's field-by-field table, as it is against as it would be; a secret named, never shown.
- `InstallConfirmation` — what installing writes and runs: alias, command and every argument (or URL), each env variable or header with secrets masked, the probe, login-failure patterns and lockout, start policy, and the source with its trust.
- `ClientCard` — one client on `/clients`: whether the hub is in its config, install and remove behind a `ConfigDiff`, the snippet to copy, and its servers to import.
- `ConfigDiff` — before/after view used whenever the app writes a client config file. It shows the hub's one entry; the file's other servers are named, never shown (ADR-0044).
- `ImportServers` — the entries of a client's file or a pasted block, each with its alias, what goes to the secret store and why one cannot be imported; adds the picked ones.
- `UnlockDialog` — master password prompt for the file vault.

---

## 6. Look and feel

- Tauri-native feel: respects the OS light/dark preference. Nuxt UI's colour mode drives
  it. An explicit override in settings is **not built yet** (ROADMAP.md, "Later").
- Density is compact; this is a utility window someone keeps open, not a marketing page.
- Status colour is used consistently across every surface, defined once with
  non-colour-only cues (icon plus label) so state is readable without colour vision.
- Colours come from the logo (ADR-0058): `primary` is the hub's blue, `success` the
  servers' mint and used only for a server that is up, `info` sky, `neutral` a cool
  grey whose darkest step is the app icon's background. Components name these roles,
  never a raw Tailwind colour.
- Full keyboard reachability for the dashboard's primary actions. A command palette
  (`Ctrl/Cmd+K`) for jumping to a server and toggling it is **not built yet**
  (ROADMAP.md, "Later").
- Window remembers size and position. Closing hides to the tray and the hub keeps
  serving (ADR-0021); the first time, a one-off notice explains where the app went.
  Quit is explicit, lives in the tray and window menus, and warns how many servers Claude
  is about to lose. Where no tray is available, closing minimises instead of quitting.
- Autostart is offered once, after a client has been connected successfully, and never
  asked about again. It is never enabled without that answer. A development build never
  offers it (ADR-0045).

---

## 7. Accessibility and i18n

- Every icon-only control has an accessible label. State changes announce via a live
  region. No information conveyed by colour alone.
- All user-facing strings go through `@nuxtjs/i18n` from day one, even while English is
  the only locale, so adding German later is a translation file and not a refactor.
- The in-app help is English initially; the docs site is set up for locale subpaths.
