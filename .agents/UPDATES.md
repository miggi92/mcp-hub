# Releases and auto-updates

The project is public on GitHub. GitHub carries three independent delivery channels:
app releases (this document), the catalog (CATALOG.md) and the docs site (DOCS.md).
Only the first requires a release; the other two ship on a merge to `main`.

---

## 1. Versioning

- Semantic versioning. `0.x` until the config schema and the catalog schema are stable.
- One version number for the app, set in `src-tauri/tauri.conf.json` and mirrored into
  the workspace `Cargo.toml` and `package.json` by a release script — not by hand.
- The config `schemaVersion` and the catalog `schemaVersion` version independently of
  the app and are documented in DATA-MODEL.md and CATALOG.md.
- Tags: `v1.2.3` for stable, `v1.2.3-beta.1` for beta. The tag is what triggers a
  release build.
- `v1.2.3-alpha.1` for an alpha: unsigned, without the updater, a GitHub pre-release
  that no channel offers. Until M6 these are the only releases (ADR-0048).

---

## 2. Release pipeline

`.github/workflows/release.yml`, triggered on a `v*` tag. Until M6 it builds alphas
only (ADR-0048): the steps below without the signing, `latest.json`, `whats-new.json`
and the help build, Windows without MSI, and the bridge bundled as an external binary.
The full pipeline:

1. Check that the tag matches the version in `package.json`, the workspace `Cargo.toml`
   and `tauri.conf.json`; fail loudly on any mismatch, before building or signing.
2. Generate the changelog section and `whats-new.json`; fail if the section is empty.
3. Build the Nuxt SPA and run `scripts/build-help`.
4. Build and bundle the Tauri app for every target: Windows (NSIS + MSI),
   macOS (universal `.dmg`/`.app`), Linux (AppImage + `.deb`).
5. Sign the update artifacts with the Tauri updater key from
   `secrets.TAURI_SIGNING_PRIVATE_KEY`.
6. Publish a GitHub Release with the artifacts, the generated `latest.json` update
   manifest and the changelog section for this version as the release body. Pre-release
   tags are marked as pre-release.

`.github/workflows/ci.yml` runs on every pull request: `cargo fmt --check`,
`cargo clippy -D warnings`, `cargo test`, frontend lint, typecheck, unit tests, and the
catalog and docs validators.

A release is never published from a developer machine. The signing key exists only in
GitHub Actions and in an offline backup.

---

## 3. The updater

`tauri-plugin-updater` against the GitHub Releases manifest.

- The public key is compiled into the app; the private key never leaves CI.
- Check on start (after a short delay, so startup is not blocked) and then every 24 h.
- A check that fails — offline, rate-limited, DNS broken — is a silent no-op. It never
  produces a dialog and never blocks the hub.
- An available update shows as a badge in the status bar and a card in settings with the
  release notes. The user confirms; the download shows progress; the install applies on
  restart.
- Channels: `stable` only, or `stable` plus pre-releases if the user opts into `beta` in
  settings. Switching back to `stable` does not downgrade an installed beta; it just
  stops offering new ones.

### After the update: What's new

On the first start on a newer version, the app offers a **What's new** panel covering
every version crossed since `lastSeenVersion`, built from `whats-new.json` (ADR-0019).

It is informational and dismissible, and it is **never modal over startup**: the IPC and
HTTP endpoints come up and serve Claude whether or not anyone has looked at it. An update
notice must never be the reason a tool call fails. It stays reachable from Settings
afterwards.

A fresh install sets `lastSeenVersion` to the installed version, so a first run does not
present release notes for software the user has never run.

### Updating while Claude is connected

Restarting the hub drops the client's connection. So:

- The update prompt says plainly that applying it restarts the hub and that Claude will
  need to reconnect.
- "Install on next start" is the default action; "restart now" is secondary.
- The hub refuses to restart for an update while a tool call is in flight, waits for a
  short drain window, then proceeds.

---

## 4. Signing keys

| Key | Where it lives | If lost |
|---|---|---|
| Tauri updater key | GitHub Actions secret + offline backup | No existing install can ever be updated again. Users must reinstall manually. |
| Catalog signing key (minisign, SLH-DSA, ADR-0052) | `github-pages` environment secret + offline backup | Recoverable: generate a new pair and ship the new public key with the next app release. Until then, installed apps reject the official catalog and keep their cached copy. |
| Windows code-signing cert (optional, later) | GitHub Actions secret | SmartScreen warnings return. |
| Apple Developer ID (optional, later) | GitHub Actions secret | macOS Gatekeeper blocks the app; users must bypass manually. |

Generate the updater key before the first public release and back it up outside the
repository. This is the single most unrecoverable mistake available in this project.

Code signing and notarisation are not required for v1 but are the first thing to add
once other people start installing the app; without them Windows and macOS show
scary warnings that cost more trust than the certificates cost money.

---

## 5. Changelog and release notes

`CHANGELOG.md` is **generated** by `changelogen` from conventional commits (ADR-0018),
not hand-maintained. The commit subject is therefore user-visible output — write it as
such.

Pipeline:

```
conventional commits
      │ changelogen
      ▼
CHANGELOG.md ──┬──► GitHub Release body (the tagged version's section)
               ├──► whats-new.json  ──► in-app What's new panel (ADR-0019)
               └──► docs site release page
```

Rules:

- **Changes land through squash-merged pull requests** (ADR-0027). The pull request title
  becomes the squashed commit subject, which is what changelogen reads — so the title is
  the changelog entry. CI checks it against the conventional-commit format, and `main` is
  protected against direct pushes.
- **No email address ever appears in generated output.** Contributors are credited by
  GitHub handle, linked to their profile. Configure changelogen to credit by handle rather
  than by author identity, and prove it on a dry run rather than trusting a default — git
  author fields and `Co-Authored-By:` trailers carry real addresses, this repository is
  public, and anything published there is mirrored and indexed. CI fails the release if
  the generated changelog or release body matches an email pattern.
- `chore(deps)` is filtered out. Renovate (ADR-0020) produces a lot of it, and it is not
  what a release is about.
- The gitmoji that follows the type is stripped from entries by
  `scripts/strip-gitmoji.mjs`, which runs in the `changelog` script. changelogen prints
  its own emoji per section heading, so without this each entry carried two. Headings keep
  theirs; an entry that is nothing but an emoji is left alone rather than emptied.
- `--hideAuthorEmail` is passed, and `scripts/check-no-emails.mjs` still scans the result.
  The flag covers the author line; the scan also catches an address that reaches the output
  through a commit body or a `Co-Authored-By:` trailer.
- A **`## Highlights`** block may be added by hand to a release's section in the release
  pull request. This is the curated, user-facing text; it is what the app shows. Without
  it the app falls back to the `feat:` entries, and shows nothing if there are none.
- Highlights entries may carry a deep link (`app://calls`, `help://guides/call-log`) so
  the panel can take the user straight to the thing it is describing.
- The release workflow fails if the tag's section is empty — a release with no
  describable change is almost always a mistake in the tag.

### Version synchronisation

The version exists in `package.json`, the workspace `Cargo.toml` and
`tauri.conf.json`. `changelogen` bumps `package.json`; `scripts/sync-version`
propagates it. CI fails the release when the three disagree, before anything is built or
signed — a mismatch discovered after signing is far more annoying to undo.

---

## 6. What ships without a release

| Change | Ships by | Users get it |
|---|---|---|
| New or updated catalog entry | merge to `main` → Pages deploy | at the next catalog refresh (≤24 h, or manual) |
| Documentation change | merge to `main` → Pages deploy | immediately online; bundled help updates with the next app release |
| App code, UI, core | tagged release | via the updater |

This split is the point of ADR-0011 and ADR-0013: the things that change often — server
definitions and help text — never wait for a binary.

---

## 7. Dependency updates

Renovate (ADR-0020), configured in `renovate.json` at the repo root, covers Cargo, the
frontend `package.json`, GitHub Actions and the Rust toolchain.

The policy that matters, beyond ordinary housekeeping:

- `minimumReleaseAge` holds a new version back before Renovate proposes it. For an app
  that holds credentials, pulling a package minutes after publication is a real
  supply-chain exposure; a short wait removes most of it.
- `rmcp` is never grouped with anything and never auto-merged. Each bump is read against
  the MCP revision it implements (ADR-0002).
- Tauri and its plugins update as one group; a partial bump fails in ways that are
  tedious to diagnose.
- Auto-merge is limited to lockfile maintenance and GitHub Actions digest pins, where a
  green CI run is genuine evidence. Everything else gets read.
- Security advisories ignore the schedule.

Renovate's `chore(deps)` commits are filtered out of the changelog (ADR-0018), so routine
dependency traffic does not crowd out what a release actually changed.

`renovate.json` exists before the manifests do; Renovate simply finds nothing to update
until M0 creates them.

It validates clean against `renovate-config-validator --strict`. Field names have shifted
across Renovate versions — `fileMatch` became `managerFilePatterns`, and
`excludePackageNames` became negated entries in `matchPackageNames` — so re-validate
after a Renovate major, and run it without a filename argument: passing the path makes
the validator treat the file as *global* config and check it against the wrong schema.

```
npx --yes --package renovate renovate-config-validator --strict
```

Add that to `ci.yml` once the repo has a Node setup step, so the config cannot rot
silently.

Every regex in the config is RE2-compatible — anchors, character classes and one named
capture group, no lookaround or backreferences — because Renovate evaluates patterns with
RE2 in production. A pattern that only works under JavaScript's engine will pass local
validation and then fail where it matters.
