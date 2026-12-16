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
- `v1.2.3-alpha.1` for an alpha. A tag with a pre-release part is published as a GitHub
  pre-release. A running pre-release is offered the newer pre-releases of its own
  version, whatever the channel (ADR-0048, ADR-0053).

---

## 2. Release pipeline

`.github/workflows/release.yml`, triggered on a `v*` tag (ADR-0053). The bridge ships
next to the app as an external binary (ADR-0048); `mcp-hub-secrets` does not
(ADR-0065).

1. Check that the tag matches the version in `package.json`, the workspace `Cargo.toml`
   and `tauri.conf.json`, and that it is on main; fail loudly on any mismatch, before
   building or signing.
2. Generate the changelog section and `whats-new.json` (`scripts/whats-new.mjs`); fail
   if the section is empty. Highlights from `release-notes/<version>.md` open the body.
3. Build the Nuxt SPA. Its `generate` runs `docs/scripts/build-help.mjs` first (M6.2),
   through `beforeBuildCommand` in `src-tauri/tauri.release.conf.json`.
4. Build and bundle the Tauri app for every target, with `whats-new.json` compiled in:
   Windows (NSIS, plus MSI for stable versions), macOS (universal `.dmg`, and the `.app`
   tarred for the updater), Linux (AppImage + `.deb`). No job that builds sees the
   updater key.
5. Sign the update artifacts in their own job, in the `release` environment, with
   `tauri signer sign --app-version`. Check every signature against the key in
   `tauri.conf.json` before publishing (`mcp-hub-catalog verify-update`).
6. Publish a GitHub Release with the artifacts, their `.sig` files, the generated
   `latest.json` update manifest (`scripts/updater-manifest.mjs`), `SHA256SUMS.txt` and
   the release notes as the body: the highlights, then the changes since the previous
   tag (for a stable tag, the previous stable tag, ADR-0065), then the install notes (`.github/release-install.md`). Pre-release tags are
   marked as pre-release and get the notice of `.github/release-prerelease.md` first; a
   stable tag is marked as the latest release.

`.github/workflows/ci.yml` runs on every pull request: `cargo fmt --check`,
`cargo clippy -D warnings`, `cargo test`, the generated TypeScript types, frontend
lint, typecheck, unit tests and the static build, the version check, the Renovate
config, the release-notes files, the email check on the changelog, and the pull
request title. The catalog and docs validators run in `.github/workflows/pages.yml`,
on every pull request that touches them.

A release is never published from a developer machine. The signing key exists only in
GitHub Actions and in an offline backup.

---

## 3. The updater

`tauri-plugin-updater` against the GitHub Releases manifest. The shell reads the release
list from the GitHub API, picks a release for the channel, and points the updater at that
release's `latest.json` (ADR-0053).

- The public key is compiled into the app; the private key never leaves CI. The app
  requires the signature to name the version it announces (`requireSignedVersion`).
- Check on start (after a short delay, so startup is not blocked) and then every 24 h.
- A check that fails — offline, rate-limited, DNS broken — is a silent no-op. It never
  produces a dialog and never blocks the hub.
- An available update shows as a badge in the status bar and a card in settings with the
  release notes, formatted from their Markdown and never as HTML (ADR-0059). The user
  confirms; the download shows progress; the install applies on
  restart.
- Channels: `stable` only, or `stable` plus pre-releases if the user opts into `beta` in
  settings. A running pre-release is also offered the newer pre-releases of its own
  version. Switching back to `stable` does not downgrade an installed beta; it just
  stops offering new ones.
- Windows, macOS and the AppImage update themselves. A `.deb` install is told about a new
  version and sent to its release page: the package manager would need the root password
  typed into a dialog the app opens. A development build never checks by itself.

### After the update: What's new

On the first start on a newer version, the app offers a **What's new** panel covering
every version crossed since `lastSeenVersion`, built from `whats-new.json` (ADR-0019).

It is informational and dismissible, and it is **never modal over startup**: the IPC
endpoint (and the HTTP endpoint, once it is built) comes up and serves Claude whether or
not anyone has looked at it. An update
notice must never be the reason a tool call fails. It stays reachable from Settings
afterwards.

A fresh install sets `lastSeenVersion` to the installed version, so a first run does not
present release notes for software the user has never run.

### Updating while Claude is connected

Restarting the hub drops the client's connection. So:

- The update prompt says plainly that applying it restarts the hub and that Claude will
  need to reconnect.
- "Install when mcp-hub quits" is the default action; "restart now" is secondary.
- "Restart now" waits up to 30 s for running tool calls to finish. If one is still
  running then, it refuses and says so; it never cuts off a call (ADR-0053).

---

## 4. Signing keys

| Key | Where it lives | If lost |
|---|---|---|
| Tauri updater key | `release` environment secret (deploys from `v*` tags only) + offline backup | No existing install can ever be updated again. Users must reinstall manually. |
| Catalog signing key (minisign, SLH-DSA, ADR-0052) | `github-pages` environment secret + offline backup | Recoverable: generate a new pair and ship the new public key with the next app release. Until then, installed apps reject the official catalog and keep their cached copy. |
| Windows code-signing cert (optional, later; `0.1.0` ships without, ADR-0065) | GitHub Actions secret | SmartScreen warnings return. |
| Apple Developer ID (optional, later) | GitHub Actions secret | macOS Gatekeeper blocks the app; users must bypass manually. |

Generate the updater key before the first public release and back it up outside the
repository. This is the single most unrecoverable mistake available in this project.

Code signing and notarisation are not required for v1 but are the first thing to add
once other people start installing the app; without them Windows and macOS show
scary warnings that cost more trust than the certificates cost money.

---

## 5. Changelog and release notes

The changelog is **generated** by `changelogen` from conventional commits (ADR-0018),
not hand-maintained. It is generated at release time, between two tags, and kept in no
file: there is no `CHANGELOG.md` and no release page on the docs site. The commit
subject is therefore user-visible output — write it as such.

Pipeline:

```
v* tags + conventional commits
      │ changelogen --no-output, gitmoji stripped
      ├──► the changes since the previous tag ──┐
      │                                         ├──► GitHub Release body
release-notes/<version>.md (highlights) ────────┤    (and the notes in latest.json)
      │                                         │
      └──► scripts/whats-new.mjs ──► whats-new.json ──► in-app What's new panel
           (every tag up to this one, at most 20)        (ADR-0019, ADR-0053)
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
- **Highlights** may be written by hand in `release-notes/<version>.md`, in the release
  pull request (ADR-0053). This is the curated, user-facing text; it is what the app
  shows, and it opens the release body. Without it the app falls back to the `feat:`
  entries, and shows nothing if there are none. CI checks every such file.
- Highlights entries may carry a deep link (`app://calls`, `help://guides/updating`) so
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
- Every GitHub Action is pinned to a commit, and Renovate keeps the pins current
  (`helpers:pinGitHubActionDigests`, ADR-0057).
- Auto-merge is limited to lockfile maintenance and GitHub Actions digest pins, where a
  green CI run is genuine evidence. Everything else gets read.
- Security advisories ignore the schedule.

Renovate's `chore(deps)` commits are filtered out of the changelog (ADR-0018), so routine
dependency traffic does not crowd out what a release actually changed.

`renovate.json` validates clean against `renovate-config-validator --strict`. Field names have shifted
across Renovate versions — `fileMatch` became `managerFilePatterns`, and
`excludePackageNames` became negated entries in `matchPackageNames` — so re-validate
after a Renovate major, and run it without a filename argument: passing the path makes
the validator treat the file as *global* config and check it against the wrong schema.

```
npx --yes --package renovate renovate-config-validator --strict
```

`ci.yml` runs it on every pull request (`pnpm check:renovate`), so the config cannot rot
silently.

Every regex in the config is RE2-compatible — anchors, character classes and one named
capture group, no lookaround or backreferences — because Renovate evaluates patterns with
RE2 in production. A pattern that only works under JavaScript's engine will pass local
validation and then fail where it matters.
