---
title: Contributing an entry
description: How to add a server to the official catalog with a pull request, and what CI checks before it is merged.
---

An entry in the official catalog is a JSON file and a help page, added by pull request to the [mcp-hub repository](https://github.com/miggi92/mcp-hub). Once merged, every installed app picks it up at its next catalog refresh, without an app update.

## Before you start

- A GitHub account and a fork of the repository.
- Node.js, to run the hash script.
- Optional: a Rust toolchain, to run the catalog check on your computer before CI does.
- The server you add works when you set it up by hand in mcp-hub. The quickest start is to set it up, choose **Save as template…** on its page, and export the template: the export never contains a secret value.

## What a pull request adds

| File | What it is |
|---|---|
| `catalog/entries/<id>.json` | The entry. Its fields are listed in [Catalog format](/reference/catalog-schema). |
| `catalog/index.json` | One more object in `entries`, pointing at the file. |
| `docs/content/3.catalog/<id>.md` | The entry's help page. |

Also add a link to the new page under **Entries** on [the catalog page](/catalog), `docs/content/3.catalog/index.md`.

`<id>` is lower-case letters, digits and dashes, at most 64 characters, and is the same in all three places.

## Write the entry

Start from an existing entry, such as `catalog/entries/filesystem.json`. The fields you always need:

- `schemaVersion`: `1`.
- `id`: the file name without `.json`.
- `version`: `1.0.0` for a new entry.
- `name`, and a `description` that says what the server can do and what it needs.
- `docsSlug`: `catalog/<id>`.
- `parameters`: one per value the person installing it must choose. Mark every password, token and key `"secret": true`.
- `transport`: the command and arguments, or the URL, with `${key}` placeholders for the parameters.

Rules worth knowing before CI tells you:

- A credential is never written into the entry. A secret parameter may only be the whole value of an env variable or header, such as `"API_TOKEN": "${token}"`, never part of a URL or an argument.
- An env variable or header whose name looks like a credential (it contains `PASSWORD`, `TOKEN`, `SECRET`, `KEY`, `AUTH` and the like, or is `Authorization`, `Cookie` or `X-Api-Key`) must hold a placeholder, not text.
- `maintainer` is a GitHub handle or project name, never an email address.
- If the target system locks accounts after failed logins, declare `auth.lockoutAfterAttempts` and `auth.failurePatterns`, the messages the server prints for a failed login. They let the hub stop at once instead of trying again. See [Account lockout](/guides/account-lockout).
- If the target is often behind a VPN, declare `reachability.probe` and a `hint`, so a person sees **Unreachable** instead of a failed login. See [Unreachable servers](/guides/unreachable).

## Add it to the index

Add an object to `entries` in `catalog/index.json`:

```json
{
  "id": "example-server",
  "version": "1.0.0",
  "name": "Example server",
  "summary": "One line that says what it does.",
  "categories": ["local", "files"],
  "keywords": ["example"],
  "docsSlug": "catalog/example-server",
  "minAppVersion": "0.1.0",
  "entryUrl": "entries/example-server.json",
  "entryHash": ""
}
```

`id`, `version`, `name` and `docsSlug` must match the entry file. `entryUrl` must be exactly `entries/<id>.json`. Set `minAppVersion` to the oldest mcp-hub your entry works with.

`categories` decide where the app shows the entry. The first one that names a group puts it there: `sap`, `local` (this computer), `development`, `web`, `data`, `productivity` or `other`. The rest are words for the search.

Then, from the repository root, run:

```bash
node scripts/catalog-hashes.mjs
```

It writes each entry's `entryHash` and moves `updatedAt` to now. Run it again after every change to an entry file. For a change to `index.json` alone, such as a new keyword, run it with `--touch`.

## Write the help page

Create `docs/content/3.catalog/<id>.md`. Look at [Filesystem](/catalog/filesystem) for the shape:

- Frontmatter with `title` and `description`, and no `#` heading in the body.
- **Before you install:** the programs it needs, and the accounts or access it needs.
- **Install:** each field of the form, what to enter, and where a credential comes from, for example which page of the service issues the token.
- **Be careful with:** what the server can change or delete.

Links go to other pages of these docs, or to `https` addresses.

## Check it on your computer

```bash
cargo run -p catalog-tool -- check catalog
node docs/scripts/build-help.mjs --out <a temporary folder>
```

The first prints `the catalog is fine` or every problem it finds. The second fails on a broken link or a `docsSlug` that names no page.

## What CI checks

When the pull request touches `catalog/` or `docs/`, the **Pages** workflow runs:

- **The hashes are current:** `node scripts/catalog-hashes.mjs --check`.
- **The catalog reads as the app reads it:** every entry the app would skip fails the check, for example a hash that does not match, an unknown placeholder, a secret in the wrong place, or an `id` or `version` that differs from the index.
- **The index is well formed:** `updatedAt` is an RFC 3339 time and not in the future, each `id` is listed once, `entryUrl` is `entries/<id>.json`, every file in `entries/` is listed, and each entry has a well-formed `docsSlug` and a category that names its group.
- **No credential is written in**, as described above.
- **Against the catalog on `main`:** a changed entry has a higher `version`, no version goes down, and a changed index has a later `updatedAt`.
- **The docs build:** every `docsSlug` names a page, and every link resolves.

The **CI** workflow also checks that the pull request title is a conventional commit subject, such as `feat(catalog): add the example server`. It becomes the changelog entry.

## Versions

An entry's version describes what it makes the hub run:

- A changed command, or a renamed parameter: a major version, such as `2.0.0`.
- A new optional parameter: a minor version, such as `1.1.0`.
- A fix to a description or help text: a patch version, such as `1.0.1`.

Any change to an entry file needs a higher version. Servers installed from the entry are offered the new version; nothing changes for them until the person reviews and accepts it.

## Review and trust

- Write the entry so a reviewer can see exactly what it runs: a well-known package or program, its `homepage`, its `license`.
- Being in the catalog does not make a server safe. It runs with the rights of the person who installs it, and mcp-hub does not sandbox it. See [Security](/about/security).
- After the merge, CI checks the catalog again, signs `index.json` and publishes it with the docs. The app takes the official catalog only with a valid signature.
- Before anything is installed, the app shows the exact command, arguments and environment, from every source. See [The catalog](/catalog).
