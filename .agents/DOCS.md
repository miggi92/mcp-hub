# Documentation

One source of truth: Markdown under `docs/content/`. It builds into a public site on
GitHub Pages and is bundled into the app as offline help (ADR-0013). Nothing is written
twice.

Note the split: `.agents/` is for people and agents *building* mcp-hub; `docs/` is for
people *using* it. Do not put user help in `.agents/`, and do not put architecture
rationale in `docs/`.

---

## 1. Site

- Nuxt Content + Nuxt UI, built as a static site, deployed to GitHub Pages on merge to
  `main`, alongside the catalog (CATALOG.md §1).
- Full-text search over the content.
- Versionless for now: the site documents the current release. When a breaking change
  lands, that is called out in the page itself rather than by forking the site.
- Every page carries an "Edit this page" link into the repo.

---

## 2. Structure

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
│  ├─ troubleshooting.md         The error-message index (§4)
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

## 3. In-app help

- The same Markdown is bundled as an app resource and rendered at `/help`, searchable
  offline.
- Deep links: UI surfaces link by `docsSlug`, so a failing server's card can link
  straight to the relevant troubleshooting section and a catalog entry to its own page.
- A banner on bundled help notes it reflects the installed version and links to the
  online site.
- Bundled docs are refreshed at build time from `docs/content/`; they are never edited
  in the app directory.

---

## 4. The error-message index

Every user-facing error code in the Rust `HubError` enum has an anchor in
`troubleshooting.md` with: what it means, the most common cause, and the fix. Error
dialogs link directly to the anchor.

CI fails if a `HubError` variant has no corresponding anchor. That check is what keeps
the troubleshooting page honest as the code grows.

---

## 5. Writing rules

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

## 6. README

The repository README is a landing page, not a manual: what mcp-hub is, a screenshot,
install links, a three-step quick start, a link to the docs site, and the honest
project status. Everything longer lives in `docs/`.
