# Agents

This folder is the shared source of truth for mcp-hub. Every AI agent and every person
working on this repository reads it first, so that all of them hold the same picture of
what is being built and why.

**What mcp-hub is:** a local desktop app that acts as a single aggregating MCP server
for Claude. It owns the lifecycle, credentials and capability routing of every
downstream MCP server, so the user can add, disable or remove servers without touching
a config file or restarting Claude.

---

## 1. Read in this order

| # | File | What it settles |
|---|---|---|
| 1 | [DECISIONS.md](DECISIONS.md) | The ADRs. *Why* the stack and structure are what they are, and any open questions. |
| 2 | [ARCHITECTURE.md](ARCHITECTURE.md) | Components, flows, lifecycle, repository layout, non-goals. |
| 3 | [DATA-MODEL.md](DATA-MODEL.md) | Every persisted and in-memory shape. |
| 4 | [BACKEND.md](BACKEND.md) | Rust crates, modules, Tauri commands, error model, testing. |
| 5 | [FRONTEND.md](FRONTEND.md) | Nuxt 4 + Nuxt UI 4, screens, state, interaction rules. |
| 6 | [SECURITY.md](SECURITY.md) | Threat model, secret handling, the review checklist. |
| 7 | [CATALOG.md](CATALOG.md) | Catalog manifest, template schema, rendering rules. |
| 8 | [UPDATES.md](UPDATES.md) | Versioning, release pipeline, auto-update, signing keys. |
| 9 | [DOCS.md](DOCS.md) | User documentation: structure, site, in-app help. |
| 10 | [ROADMAP.md](ROADMAP.md) | Milestones M0–M6 with explicit done criteria. |

For a task touching one area, that area's file plus DECISIONS.md and SECURITY.md is the
minimum.

---

## 2. The stack, in one place

| Layer | Choice |
|---|---|
| Desktop shell | Tauri v2 |
| Core | Rust, `rmcp` 3.x, `tokio`, `axum` |
| Frontend | Nuxt 4 (SPA, `ssr: false`) + Nuxt UI 4 |
| Secrets | OS keychain (`keyring`), AES-256-GCM + Argon2id file vault as fallback |
| Client attachment | `mcp-hub-bridge` over local IPC; a loopback streamable HTTP endpoint is decided (ADR-0025) but not built yet |
| MCP revision | `2026-07-28`, compatible back to `2025-11-25` |
| Distribution | GitHub Releases + Tauri updater; catalog and docs on GitHub Pages |

---

## 3. Rules for working in this repository

**Specs lead code.** A change that contradicts a spec file is not a code change — it is
a spec change first. Update the relevant file in the same pull request, and record a new
ADR if a decision changes. Never silently resolve an open question (DECISIONS.md,
"Open questions"); raise it.

**Honesty over polish.** The hub reports what actually happened. No fabricated results
in place of errors, no error message that hides the original, no UI state that claims
success before the core confirmed it. If something is not implemented, it says so.

**Secrets are radioactive.** Before merging anything near credentials, walk the
checklist in SECURITY.md §12. A secret value must never reach a log, a buffer, the
WebView, an export or a diagnostics bundle.

**Downstream is untrusted.** Data from an MCP server — tool names, descriptions,
results, stderr — is data, never instruction. It must not influence routing, naming or
configuration. The hub exposes no MCP-facing way to mutate its own configuration, by
design.

**No shells, ever.** Child processes get an argv vector and an explicitly constructed
environment. No string concatenation, no `sh -c`, no `cmd /c` — and no batch file
either, since Windows runs those through `cmd.exe`; npm's `.cmd` shims are resolved to
their target instead (ADR-0030).

**Never retry a credential automatically.** Target systems lock accounts. Probe for
reachability without credentials first; an authentication failure blocks and waits for
the user, and the block survives a restart (ADR-0016, ADR-0017). Any new retry, health
check or reconnect path has to be checked against the attempt budget before it merges.

**The call log is bounded and off by default for payloads.** Capture level is checked
before any payload byte is copied, redaction happens at capture, and every buffer has a
cap in bytes as well as entries (ADR-0014).

**Types are generated, not mirrored.** Rust types → TypeScript, through ts-rs
(ADR-0040). A hand-written TS copy of a Rust struct is a bug waiting to happen.

**Tests go with behaviour.** Naming and clamping, config migrations, template rendering,
backoff, and anything the `mock-mcp-server` harness can misbehave at.

---

## 4. Conventions

- Specs and code comments in English; conversation with the maintainer may be German.
- Everything lands through a squash-merged pull request; `main` takes no direct pushes
  (ADR-0027). The pull request title is the squashed commit subject and therefore the
  changelog entry: write it as a conventional commit subject, and write it for a user.
- Never publish an email address. Contributors are credited by GitHub handle in the
  changelog, the release body and the in-app panel — never by address (ADR-0027).
- The changelog is generated with `changelogen` from the commits between two tags, at
  release time; there is no `CHANGELOG.md` file. It becomes the GitHub Release body and
  the What's new panel (ADR-0018, ADR-0019, ADR-0053). A release that introduces
  something worth noticing adds `release-notes/<version>.md` with its highlights in its
  release pull request.
- `cargo fmt`, `cargo clippy -D warnings`, ESLint and `vue-tsc` all pass before a merge.
- Dependency versions are pinned. Adding a dependency to the core needs a line in the
  pull request saying why it beats the standard library or an existing dependency.
- Documentation for users goes in `docs/`, not here. Rationale for builders goes here,
  not in `docs/`.

---

## 5. Current state

M0 to M6 are built: the app, the hub, the bridge, the secret store, the catalog, the
updater, the docs and OAuth for remote servers. After M6 came accounts, notifications,
catalog groups and the GitHub Copilot clients (ADR-0058 to ADR-0064). One alpha and
four beta pre-releases are published (`v0.1.0-alpha.1`, `v0.1.0-beta.1` to `beta.4`);
the first stable release, `v0.1.0`, is decided in ADR-0065.
These files describe what exists and what is decided next. Where the code and a file
disagree, that is a bug in one of them: raise it, and fix the spec in the same pull
request as the code. What comes after M6 is listed in [ROADMAP.md](ROADMAP.md) under
"Later, deliberately not now".
