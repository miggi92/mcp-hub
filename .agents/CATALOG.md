# Catalog and templates

The catalog is a collection of ready-made, parameterised MCP server definitions that
users can install in a few clicks. It is published from this repository's GitHub Pages
site and refreshes independently of app releases (ADR-0011), and its entries are
templates that can be instantiated many times with different parameters (ADR-0012).

The motivating case: one `sap-abap-adt` template, instantiated once per system — dev,
test, production — each with its own host, client and credentials.

---

## 1. Where it lives

```
catalog/
├─ index.json                  ← the manifest the app fetches
├─ entries/
│  ├─ sap-abap-adt.json
│  ├─ github.json
│  └─ ...
```

An `icons/` folder and an index `icon` field are planned, not built: the app shows no
catalog icons yet, and an `icon` field is ignored (ADR-0056).

`catalog/` is published to GitHub Pages together with the docs site, so the official
source URL is `https://<org>.github.io/mcp-hub/catalog/index.json`. Adding or changing
an entry is a pull request against this repo; merging to `main` deploys it, and every
installed app picks it up at its next refresh. No release needed.

---

## 2. `index.json`

```jsonc
{
  "schemaVersion": 1,
  "updatedAt": "2026-12-08T09:00:00Z",
  "entries": [
    {
      "id": "sap-abap-adt",
      "version": "1.4.0",
      "name": "SAP ABAP (ADT)",
      "summary": "Read ABAP objects from an SAP system over ADT.",
      "categories": ["enterprise", "sap"],
      "keywords": ["abap", "sap", "adt"],
      "docsSlug": "catalog/sap-abap-adt",
      "minAppVersion": "0.4.0",
      "entryUrl": "entries/sap-abap-adt.json",
      "entryHash": "sha256-..."
    }
  ]
}
```

`categories` are words for the search, and the first of them that names a group puts
the entry in that group: `sap`, `local` (this computer), `development`, `web`, `data`,
`productivity` or `other`, in the order the app shows them. An entry with none is in
`other` (ADR-0060).

The index is deliberately small. The app downloads it with `If-None-Match` on every
refresh, and fetches again only the entries whose `entryHash` changed, so the whole
catalog is cached and works offline (ADR-0049). `entryHash` also detects tampering
between index and entry fetch. An `entryUrl` resolves against the index URL and must
stay on its origin.

An entry's `schemaVersion` is 1, or 2 when it uses `transport.auth` (ADR-0068); the
index stays at 1.

Compatibility: an app skips an entry whose `schemaVersion` is newer than it understands,
or whose `minAppVersion` is above its own, and shows a single "N entries need a newer
version" notice. It never hard-fails on an entry it cannot parse.

---

## 3. An entry

```jsonc
{
  "schemaVersion": 1,
  "id": "sap-abap-adt",
  "version": "1.4.0",
  "name": "SAP ABAP (ADT)",
  "description": "Longer Markdown description shown in the catalog detail view.",
  "homepage": "https://github.com/example/mcp-abap-adt",
  "license": "MIT",
  "maintainer": "example",
  "docsSlug": "catalog/sap-abap-adt",

  "requires": {
    "runtimes": [{ "name": "node", "minVersion": "20" }]
  },

  "reachability": {                   // ADR-0016; lets the hub probe before authenticating
    "probe": { "kind": "tls", "host": "${host|host}", "port": "${host|port}" },
    "hint": "Reachable only over the company VPN."
  },

  "auth": {                           // ADR-0017; copied into the server's `auth` (ADR-0034)
    "lockoutAfterAttempts": 3,        // what the *target system* tolerates; shown in the UI
    "failurePatterns": [
      "(?i)logon not possible",
      "(?i)password logon no longer possible",
      "(?i)user is locked"
    ]
  },

  "account": {                        // ADR-0061; optional
    "kind": "sap-id",                 // which accounts the install form offers
    "user": "username",               // the parameter that is the account's user
    "password": "password"            // the secret parameter that is its password
  },

  "parameters": [
    {
      "key": "alias",
      "label": "Alias",
      "type": "alias",
      "default": "sap-${systemId|lower}",
      "help": "Prefix for this system's tool names, e.g. sap-dev_GetTable."
    },
    {
      "key": "systemId",
      "label": "System ID",
      "type": "string",
      "pattern": "^[A-Z0-9]{3}$",
      "required": true,
      "placeholder": "DEV"
    },
    {
      "key": "host",
      "label": "Host",
      "type": "url",
      "required": true,
      "placeholder": "https://sap-dev.example.com:44300"
    },
    {
      "key": "client",
      "label": "Client",
      "type": "string",
      "pattern": "^[0-9]{3}$",
      "default": "100",
      "required": true
    },
    {
      "key": "username",
      "label": "User",
      "type": "string",
      "required": true
    },
    {
      "key": "password",
      "label": "Password",
      "type": "string",
      "secret": true,
      "required": true,
      "help": "Stored in the OS keychain, never written to the configuration file."
    }
  ],

  "transport": {
    "type": "stdio",
    "command": "npx",
    "args": ["-y", "mcp-abap-adt"],
    "env": {
      "SAP_URL": "${host}",
      "SAP_CLIENT": "${client}",
      "SAP_USERNAME": "${username}",
      "SAP_PASSWORD": "${password}"
    }
  },

  "defaults": {
    "startPolicy": "lazy",
    "limits": { "callTimeoutMs": 180000 }
  },

  "instancing": {
    "multiple": true,
    "aliasFrom": "alias"
  }
}
```

### A remote server

`transport` may instead be `{ "type": "http", "url": ..., "headers": {...} }`. A remote
server that takes a fixed token as `Authorization: Bearer <token>` says so in
`transport.auth`, and its entry declares `schemaVersion` 2 (ADR-0068):

```jsonc
"transport": {
  "type": "http",
  "url": "http://localhost:${port}/mcp",
  "auth": { "kind": "bearer", "token": "token" }   // "bearer" or "none"
}
```

`token` names a parameter that is a required secret `string`, used nowhere else in the
template. The person types the token alone; the hub sends the scheme. A template with
`bearer` sets no `Authorization` header. OAuth is not offered here yet.

### Parameter types

`string` · `number` · `boolean` · `url` · `path` · `enum` (with `options`) · `alias`.

Every parameter may carry `required`, `default`, `pattern`, `help`, `placeholder`, and
`secret`. A parameter marked `secret` is written to the secret store and referenced from
the config; it is never stored in `origin.parameters` and never appears in an export.
A secret parameter may only be the whole value of an env variable or a header, without a
transform; a template that uses one anywhere else is invalid (ADR-0047).

`pattern` must match the whole value. An `alias` parameter's `default` may use the other
parameters' placeholders. `url` takes an absolute `http` or `https` URL.

---

## 4. Rendering rules

Template rendering is strict substitution of `${key}` placeholders in `command`, `args`,
`cwd`, `env`, `url`, `headers` and the reachability probe's `host`, `port` and `url`.
Nothing else. `transport.auth` is copied, its `token` naming the secret parameter.

- A bearer token that starts with `Bearer ` (any case) is refused under its parameter,
  not cut: the hub adds the scheme itself (ADR-0068).
- An unknown placeholder, or a required parameter with no value, is an error — never an
  empty string. An env variable or header whose whole value is an optional parameter
  without a value is left out (ADR-0047).
- Rendering is one pass: a substituted value is never read for placeholders again.
- The only transforms allowed are a small fixed set written as `${key|transform}`:
  `lower`, `upper`, `slug`, `trim`, and `host`/`port` which extract those parts from a
  URL parameter for the reachability probe. No arbitrary expressions, no conditionals,
  no loops, no arithmetic.
- A value is substituted into exactly one argv element or one env value. It is never
  concatenated into a shell string, and no shell is ever involved (SECURITY.md §4). This
  holds on Windows too: a template may say `"command": "npx"`, and the hub runs the
  target of the `npx.cmd` shim rather than the batch file (ADR-0030).
- Rendering happens in Rust, in the core, and is covered by unit tests including hostile
  inputs: quotes, spaces, newlines, `$(...)`, backticks, `%VAR%`, path traversal.

---

## 5. Instantiating

1. The user opens an entry and fills the parameter form.
2. The app renders the result and shows a confirmation: exact command, argv, env keys,
   URL and headers, secret values masked, source and trust level named.
3. On confirm: secret parameters go to the secret store; a `ServerConfig` with
   `SecretRef`s and an `origin` block is written; the server starts and its handshake
   result is shown inline.
4. Instantiating the same entry again produces a new server with a new alias. The app
   suggests the next free alias and rejects a duplicate.

### Template updates

When a refreshed catalog carries a newer `version` for an entry a server was built
from, the app marks that server "template updated". The user can review a diff of the
rendered configuration — old versus new, with their parameters reapplied — and accept
or ignore it. Nothing is ever re-rendered automatically; a template update must not
silently change what gets executed.

- The review is the entry's parameter form, prefilled from `origin.parameters`. A secret
  left empty keeps its stored value where the server already holds it as a reference,
  or, for the bearer token, where the server sends one. A token held as a whole
  `Authorization` header carries the scheme and is asked for again (ADR-0068).
- The diff compares the server as it is with the server as it would be, field by field,
  secrets named but never shown.
- Taking it keeps the server's id, names, switch and start policy.
- Ignoring a version writes `origin.ignoredVersion`; a later version is offered again
  (ADR-0049).

---

## 6. Local templates

The same `Template` type, stored as `templates/<id>.json` (ADR-0050). Users can:

- **Save a configured server as a template.** The app lists every value of the server,
  each with a checkbox, a key and a label. Env variables, headers, the URL and arguments
  that look like a URL or path are ticked to start with. A secret, a value whose name
  looks like a credential, and a value holding `${` are always parameters and never keep
  their value. A bearer token becomes a secret parameter `token` with `transport.auth`
  `bearer`, and the template `schemaVersion` 2; any other is written as 1 (ADR-0068).
  The server itself does not change.
- **Import a template** from a file or a pasted JSON block. It is checked as a catalog
  entry is. An env variable or header with a credential-looking name may only hold
  placeholders.
- **Export a template**, which never includes secret values, ready to open as a pull
  request against the public catalog.

A local template is changed by importing a newer version of it. The same or an older
version is refused. Servers built from the older version are offered the update
(§5).

Local templates show in the catalog as source `local` with a neutral "Local" badge
instead of a trust badge, because the user authored them. They are managed on
`/templates`.

---

## 7. Adding an entry to the official catalog

A pull request that:

1. Adds `catalog/entries/<id>.json` and an index entry with a bumped `version`, and
   runs `node scripts/catalog-hashes.mjs`, which writes the `entryHash` and moves
   `updatedAt` (`--touch` for an index-only edit).
2. Passes CI validation (`mcp-hub-catalog check`, ADR-0051):
   - everything the app would skip: the schema, the hash, placeholder resolution, and id
     and version agreeing with the index;
   - no credential written into an env variable or header;
   - a changed entry has a higher version, and a changed index a later `updatedAt`;
   - `docsSlug` is well formed. That it names a real docs page is checked by the help
     build (ADR-0054);
   - a category names the entry's group (ADR-0060).
3. Includes a docs page under `docs/content/3.catalog/<id>.md` describing prerequisites
   and where to get credentials.

Merged to main, the catalog is checked again, signed and deployed to Pages together with
the docs site by `.github/workflows/pages.yml` (ADR-0054).

Versioning of an entry is semver over its *rendered configuration*: a changed command or
a renamed parameter is a major bump, a new optional parameter is a minor one, a
description fix is a patch.

### Entries for systems that lock accounts

An entry whose target system locks accounts after failed logins should declare
`auth.lockoutAfterAttempts` and `auth.failurePatterns`. The patterns let the hub classify
a failure as authentication rather than "unknown", which is what keeps it from spending a
second attempt (ADR-0017). Patterns are matched against stderr and error messages only;
they never influence routing or configuration.

An entry whose servers sign in with an account that several entries share should name
it in `account` (ADR-0061): the install form then offers that account, and its servers
are blocked together after one failed login. `user` names a string parameter, and
`password` a secret one.

An entry whose target is typically behind a VPN should declare `reachability.probe` and a
`hint`, so the user sees "not reachable, VPN?" instead of a login failure.

---

## 8. Trust

- The official source is trusted and marked as such.
- Every user-added source is untrusted. Its entries are badged on the card, in the
  detail view and in the install confirmation.
- Trust changes nothing about execution: the confirmation showing the exact command is
  always required, from every source. Trust only affects how loudly the UI warns.
- The official manifest is signed with minisign on top of HTTPS (ADR-0023), by CI on
  main with a key separate from the updater key, kept as a secret of the `github-pages`
  environment (ADR-0051). The app verifies the signature and
  refuses an official catalog that fails it, falling back to the cached copy.
  - The signature is `index.json.minisig` next to the index and covers the index; entries
    are bound to it by `entryHash`.
  - The key is SLH-DSA, built into the app (ADR-0052). A signature file may weigh 16
    KiB.
  - A signed index older than the one in use is refused as well (ADR-0049).
- Third-party sources are never verified and never become trusted, signed or not.
  Signing protects the distribution path; it says nothing about whether an entry is safe
  to run. That is what the confirmation is for.
