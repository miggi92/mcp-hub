# Documentation

One source of truth: Markdown under `docs/content/`. It builds into a public site on
GitHub Pages and is bundled into the app as offline help (ADR-0013). Nothing is written
twice.

Note the split: `.agents/` is for people and agents *building* mcp-hub; `docs/` is for
people *using* it. Do not put user help in `.agents/`, and do not put architecture
rationale in `docs/`.

---

## 1. One source, two renderers

```
docs/content/**.md                 ← the single source
        │
        ├──► docs/  (Nuxt app)  ──► Nuxt Content ──► static site ──► GitHub Pages
        │
        └──► scripts/build-help  ──► help/*.html + help/index.json ──► Tauri resources
```

Nuxt Content is a **build-time** tool here (ADR-0013). The desktop app does not embed the
Content runtime, because Content v3 answers queries from a WASM SQLite database loaded in
the browser — that would mean `wasm-unsafe-eval` in the app's CSP and a markedly larger
bundle, neither of which is worth it for help text.

## 2. Site

- Nuxt Content + Nuxt UI, built as a static site, deployed to GitHub Pages on merge to
  `main`, alongside the catalog (CATALOG.md §1).
- Full-text search over the content.
- Versionless for now: the site documents the current release. When a breaking change
  lands, that is called out in the page itself rather than by forking the site.
- Every page carries an "Edit this page" link into the repo.

## 3. The help build step

`scripts/build-help` runs before the Tauri bundle and produces, from the same Markdown:

- `help/<slug>.html` — the rendered body of each page. Markdown only, no layout: the app
  wraps it in its own Nuxt UI chrome so it matches the rest of the window.
- `help/index.json` — slug, title, section, summary, heading anchors, and a tokenised
  search index. A few dozen pages make this small enough to load eagerly.
- `help/meta.json` — the commit and build date the help was generated from, shown in the
  help view so a user can tell how current it is.

Rules for the step:

- Deterministic: the same Markdown produces byte-identical output, so a diff in the
  bundle means a real content change.
- It fails the build on a broken internal link, an unknown `docsSlug` referenced from a
  catalog entry, or a `HubError` variant with no anchor (§6).
- HTML is sanitised at build time. The app renders it with a strict allowlist and never
  with a permissive raw-HTML sink — the content is ours, but the rendering path should
  not become the one place where that assumption is load-bearing.
- No remote assets. Images referenced by a help page are copied into the bundle;
  a page that needs the network is a site-only page and is marked as such.

---

## 4. Structure

```
docs/content/
├─ index.md                      What mcp-hub is, in four sentences, with a screenshot
├─ getting-started/
│  ├─ install.md                 Windows / macOS / Linux, including the SmartScreen note
│  ├─ connect-claude.md          Claude Desktop and Claude Code, both attach paths
│  └─ first-server.md            Install one from the catalog, see it work in Claude
├─ guides/
│  ├─ add-server-manually.md     stdio and remote, field by field
│  ├─ credentials.md             Keychain vs. file vault, what is stored where
│  ├─ templates.md               Create, instantiate N times, save your own
│  ├─ enable-disable.md          Lifecycle, start policies, what Claude sees when
│  ├─ testing-tools.md           Run a tool by hand, save calls, read the result
│  ├─ call-log.md                Capture levels, what each one stores, reading a call
│  ├─ unreachable.md             VPN and reachability: why a server shows Unreachable
│  ├─ account-lockout.md         Why the hub stops after one failed login, and how to resume
│  ├─ troubleshooting.md         The error-message index (§6)
│  └─ updating.md                Channels, what a restart means for Claude
├─ catalog/
│  ├─ index.md                   What the catalog is, trust model
│  ├─ contributing.md            How to submit an entry
│  └─ <entry-id>.md              One page per catalog entry
├─ reference/
│  ├─ configuration.md           config.json, every field
│  ├─ catalog-schema.md          Generated from the JSON Schema
│  ├─ hub-tools.md               hub_status, hub_reconnect, …
│  └─ cli.md                     mcp-hub-bridge flags and exit codes
└─ about/
   ├─ security.md                The user-facing version of SECURITY.md §11
   ├─ privacy.md                 What leaves the machine: update check, catalog fetch. Nothing else.
   └─ faq.md
```

---

## 5. In-app help

- The build step's output (`help/*.html`, `help/index.json`) is bundled as a Tauri
  resource and rendered at `/help`, searchable offline against the index.
- Deep links: UI surfaces link by `docsSlug`, so a failing server's card can link
  straight to the relevant troubleshooting section and a catalog entry to its own page.
- A banner on bundled help notes it reflects the installed version and links to the
  online site.
- Bundled docs are regenerated at build time from `docs/content/`; they are never edited
  in the app directory, and `help/` is git-ignored build output.
- The help view shows the build date from `help/meta.json`, so a user can tell whether
  the online site is likely to be newer.

---

## 6. The error-message index

Every user-facing error code in the Rust `HubError` enum has an anchor in
`troubleshooting.md` with: what it means, the most common cause, and the fix. Error
dialogs link directly to the anchor.

CI fails if a `HubError` variant has no corresponding anchor. That check is what keeps
the troubleshooting page honest as the code grows.

---

## 7. Writing rules

- Second person, present tense, plain language. "Open Settings and choose…", not "The
  user may optionally navigate to…".
- Every procedure starts with its prerequisites and ends with how to tell it worked.
- Screenshots: light and dark, regenerated when the UI changes, stored under
  `docs/public/img/`. A stale screenshot is worse than none.
- Be honest about limits. The security page states that downstream servers are not
  sandboxed and run with the user's privileges (SECURITY.md §11). No page implies a
  guarantee the app does not make.
- No copy-paste command a reader cannot understand. If a snippet contains a token, show
  where it comes from.
- English is the source language; the site is set up for locale subpaths so German can
  follow.

---

## 8. README

The repository README is a landing page, not a manual: what mcp-hub is, a screenshot,
install links, a three-step quick start, a link to the docs site, and the honest
project status. Everything longer lives in `docs/`.
