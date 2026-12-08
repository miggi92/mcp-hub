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

---

## 2. Release pipeline

`.github/workflows/release.yml`, triggered on a `v*` tag:

1. Check that the tag matches the version in `tauri.conf.json`; fail loudly otherwise.
2. Build the Nuxt SPA.
3. Build and bundle the Tauri app for every target: Windows (NSIS + MSI),
   macOS (universal `.dmg`/`.app`), Linux (AppImage + `.deb`).
4. Sign the update artifacts with the Tauri updater key from
   `secrets.TAURI_SIGNING_PRIVATE_KEY`.
5. Publish a GitHub Release with the artifacts, the generated `latest.json` update
   manifest and the changelog section for this version. Pre-release tags are marked
   as pre-release.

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
| Windows code-signing cert (optional, later) | GitHub Actions secret | SmartScreen warnings return. |
| Apple Developer ID (optional, later) | GitHub Actions secret | macOS Gatekeeper blocks the app; users must bypass manually. |

Generate the updater key before the first public release and back it up outside the
repository. This is the single most unrecoverable mistake available in this project.

Code signing and notarisation are not required for v1 but are the first thing to add
once other people start installing the app; without them Windows and macOS show
scary warnings that cost more trust than the certificates cost money.

---

## 5. Changelog

- `CHANGELOG.md` at the repo root, Keep-a-Changelog style, maintained in the pull
  request that makes the change rather than written at release time.
- The release workflow extracts the section for the tagged version into the GitHub
  Release body, which is what the in-app update card shows.
- Entries are written for users, not for committers: what changed for them, and what
  they need to do.

---

## 6. What ships without a release

| Change | Ships by | Users get it |
|---|---|---|
| New or updated catalog entry | merge to `main` → Pages deploy | at the next catalog refresh (≤24 h, or manual) |
| Documentation change | merge to `main` → Pages deploy | immediately online; bundled help updates with the next app release |
| App code, UI, core | tagged release | via the updater |

This split is the point of ADR-0011 and ADR-0013: the things that change often — server
definitions and help text — never wait for a binary.
