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
        └──► docs/scripts/build-help.mjs ──► help/index.json + help/pages/*.json
                                              ──► app/public/help (the app's bundle)
```

Nuxt Content is a **build-time** tool here (ADR-0013). The desktop app does not embed the
Content runtime, because Content v3 answers queries from a WASM SQLite database loaded in
the browser — that would mean `wasm-unsafe-eval` in the app's CSP and a markedly larger
bundle, neither of which is worth it for help text.

## 2. Site

- Nuxt Content + Nuxt UI, built as a static site, deployed to GitHub Pages on merge to
  `main`, alongside the catalog (CATALOG.md §1), by `.github/workflows/pages.yml`
  (ADR-0054). The site is at `https://miggi92.github.io/mcp-hub/`.
- Full-text search over the content.
- Versionless for now: the site documents the current release. When a breaking change
  lands, that is called out in the page itself rather than by forking the site.
- Every page carries an "Edit this page" link into the repo.

## 3. The help build step

`docs/scripts/build-help.mjs` runs before the app's static build (its `generate`) and
produces, from the same Markdown (ADR-0054):

- `help/pages/<slug>.json` — the body of each page as a tree of allowed elements:
  text is a string, an element `[tag, attributes, ...children]`. Markdown only, no
  layout: the app wraps it in its own Nuxt UI chrome so it matches the rest of the
  window.
- `help/index.json` — slug, title, section, summary, heading anchors, and a tokenised
  search index. A few dozen pages make this small enough to load eagerly.
- `help/meta.json` — the commit and build date the help was generated from, shown in the
  help view so a user can tell how current it is.

Rules for the step:

- Deterministic: the same Markdown produces byte-identical output, so a diff in the
  bundle means a real content change.
- It fails the build on a broken internal link or heading, a link that is not `https`,
  an unknown `docsSlug` referenced from a catalog entry, or an element outside the
  allowlist. A missing troubleshooting anchor (§6) fails a test in `src-tauri`.
- Only allowed tags and attributes are written. The app renders the tree with the same
  allowlist and never through a raw-HTML sink — the content is ours, but the rendering
  path should not become the one place where that assumption is load-bearing.
- No remote assets. Images referenced by a help page are copied into the bundle;
  a page that needs the network is a site-only page and is marked as such.

---

## 4. Structure

```
docs/content/
├─ index.md                      What mcp-hub is, in four sentences (a screenshot later, ROADMAP)
├─ getting-started/
│  ├─ install.md                 Windows / macOS / Linux, including the SmartScreen note
│  ├─ connect-claude.md          "Connect a client": Claude Desktop, Claude Code, GitHub
│  │                             Copilot in VS Code, the Copilot app and CLI; through the
│  │                             bridge, the one attach path built so far (the HTTP
│  │                             endpoint of ADR-0025 is planned, not built)
│  └─ first-server.md            Install one from the catalog, see it work in Claude
├─ guides/
│  ├─ add-server-manually.md     stdio and remote, field by field
│  ├─ credentials.md             Keychain vs. file vault, what is stored where
│  ├─ sign-in.md                 Remote servers that sign in with OAuth (ADR-0055)
│  ├─ templates.md               Create, instantiate N times, save your own
│  ├─ enable-disable.md          Lifecycle, start policies, what Claude sees when
│  ├─ testing-tools.md           Run a tool by hand, save calls, read the result
│  ├─ call-log.md                Capture levels, what each one stores, reading a call
│  ├─ unreachable.md             VPN and reachability: why a server shows Unreachable
│  ├─ account-lockout.md         Why the hub stops after one failed login, and how to resume
│  ├─ updating.md                Channels, what a restart means for Claude
│  ├─ notifications.md           What is notified while the window is closed, and the
│  │                             switches (ADR-0062)
│  └─ troubleshooting.md         The error-message index (§6); always last
├─ catalog/
│  ├─ index.md                   What the catalog is, trust model
│  ├─ contributing.md            How to submit an entry
│  └─ <entry-id>.md              One page per catalog entry
├─ reference/
│  ├─ configuration.md           config.json, every field
│  ├─ catalog-schema.md          The entry format; by hand until a JSON Schema exists (ADR-0056)
│  ├─ hub-tools.md               hub_status, hub_reconnect, …
│  └─ cli.md                     mcp-hub-bridge flags and exit codes
└─ about/
   ├─ security.md                The user-facing version of SECURITY.md §11
   ├─ privacy.md                 What leaves the machine: update check, catalog fetch. Nothing else.
   └─ faq.md
```

---

## 5. In-app help

- The build step's output is written to `app/public/help/` and ships in the app's
  static bundle; it is rendered at `/help`, searchable offline against the index
  (ADR-0054).
- A link to another docs page opens it in the help. A link to the web is shown with its
  address to copy: the WebView opens nothing outside the app.
- Deep links: UI surfaces link by `docsSlug`, so a failing server's card can link
  straight to the relevant troubleshooting section and a catalog entry to its own page.
- A banner on bundled help notes it reflects the installed version and links to the
  online site.
- Bundled docs are regenerated at build time from `docs/content/`; they are never edited
  in the app directory, and `app/public/help/` is git-ignored build output.
- The help view shows the build date from `help/meta.json`, so a user can tell whether
  the online site is likely to be newer.

---

## 6. The error-message index

Every error code the app shows (`ErrorCode`) has an entry in `troubleshooting.md`, under
`### Error: <code in words>` (anchor `#error-<code-in-kebab-case>`), and so does every
server state that needs the person (`### State: …`, `#state-…`). Each says what it
means, the most common cause, and the fix. Error messages and the server card link
directly to the anchor (ADR-0054).

A test in `src-tauri` fails if a code or such a state has no entry. That check is what
keeps the troubleshooting page honest as the code grows.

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

The repository README is a landing page, not a manual: what mcp-hub is, a screenshot
(once there is one, ROADMAP "Later"),
install links, a three-step quick start, a link to the docs site, and the honest
project status. Everything longer lives in `docs/`.
