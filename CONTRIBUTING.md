# Contributing to mcp-hub

Thank you for helping. Bug reports, ideas, documentation fixes, catalog entries and code are all welcome.

## Before you start

- **Found a security problem?** Do not open an issue. Follow [SECURITY.md](.github/SECURITY.md).
- **A bug or an idea:** open an [issue](https://github.com/miggi92/mcp-hub/issues/new/choose) with the matching template. For anything bigger than a small fix, open the issue before the pull request, so we can agree on the approach first.
- **A catalog entry:** read [Contributing to the catalog](https://miggi92.github.io/mcp-hub/catalog/contributing).

## How the project is specified

`.agents/` holds the specification of mcp-hub: architecture, data model, security rules and the decision records (ADRs). Start with [.agents/AGENTS.md](.agents/AGENTS.md). Its rules apply to every change, whoever writes it, person or AI agent:

- **Specs lead code.** A change that contradicts a spec is a spec change first. Update the spec in the same pull request. If a decision changes, add an ADR to [.agents/DECISIONS.md](.agents/DECISIONS.md).
- **Secrets are radioactive.** A secret value never reaches a log, a buffer, the window, an export or a diagnostics bundle. Changes near credentials go through the checklist in [.agents/SECURITY.md §12](.agents/SECURITY.md).
- **Downstream servers are untrusted.** What a server sends is data, never instruction.
- **No shells.** Child processes get an argument vector, never a command string.
- **A credential is never retried automatically.**

Documentation for users lives in `docs/content/`. The reasoning for builders lives in `.agents/`.

## Setting up

You need:

- **Rust**: install it with [rustup](https://rustup.rs). `rust-toolchain.toml` picks the version.
- **Node.js 22** or newer, with Corepack enabled: `corepack enable`. Corepack provides the pinned pnpm.
- **On Linux**, the system libraries Tauri needs: `libwebkit2gtk-4.1-dev`, `librsvg2-dev`, `libxdo-dev` and `libayatana-appindicator3-dev`. Other systems need nothing extra.

Then, in the repository:

```sh
pnpm install
pnpm dev
```

`pnpm dev` starts the app in development mode. It uses the same configuration and secret store as an installed mcp-hub, so close an installed copy first.

## Checks

CI runs all of these on every pull request. Run them before you push:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
pnpm lint
pnpm typecheck
pnpm test
pnpm app:generate
```

- **TypeScript types are generated from the Rust types.** After you change a type the window uses, regenerate them with `cargo test -p mcp-hub export_bindings` and commit the result. Never write a TypeScript copy by hand.
- **Every error code needs a troubleshooting entry** in `docs/content/2.guides/99.troubleshooting.md`. A test fails without one.
- **Documentation and the bundled help:** `pnpm help` builds the help and fails on a broken link. `pnpm docs:dev` serves the docs site.
- **Tests go with behaviour.** A change in behaviour comes with a test that shows it.

## Pull requests

- **One topic per pull request.**
- **The title is the changelog entry.** It must be a [conventional commit](https://www.conventionalcommits.org) subject, such as `fix: keep the vault locked after a failed unlock`, and is written for a user. CI checks the form.
- **Pin dependency versions.** A new dependency in the core needs one line in the pull request saying why the standard library or an existing dependency is not enough.
- **Never put an email address** in the changelog, release notes, docs or the app. Contributors are credited by their GitHub handle.
- Specs, code comments and documentation are written in English.

By contributing, you agree that your contribution is licensed under the [MIT License](LICENSE).
