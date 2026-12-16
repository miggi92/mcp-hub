# Security

mcp-hub holds the credentials for every MCP server a user has configured and launches
arbitrary local processes on their behalf. Both facts drive this document. Read it
before touching `secrets`, `transport`, `catalog`, `auth` or process spawning.

---

## 1. Threat model

**Assets**

1. Downstream server credentials (API keys, OAuth tokens, passwords).
2. The hub's own local endpoint — anything that reaches it can call every tool the user has configured.
3. The integrity of what gets executed: server command lines, catalog entries, app updates.
4. Data flowing through the hub (tool arguments and results may contain anything).

**Adversaries considered**

| # | Adversary | Mitigation |
|---|---|---|
| A1 | Another local process run by the same user | Loopback-only binding, random per-run token, owner-only file permissions. Honest limit: a process running as the user can read the token file. Documented, not hidden. |
| A2 | Another machine on the network | Never bind anything but `127.0.0.1`. No remote administration surface. |
| A3 | A malicious or compromised catalog entry | Explicit confirmation showing the exact command before first run; source provenance shown; third-party sources marked untrusted. |
| A4 | A malicious or compromised downstream MCP server | Treated as untrusted input end to end (§5). Not sandboxed in v1 — stated plainly in the docs. |
| A5 | Tampered update artifact | Tauri updater signature verification with a key held only in CI. |
| A6 | Someone with the config file (backup, repo, shared machine) | No secret values in the config; only references. |
| A7 | Shoulder-surfing / screen sharing | Secrets are write-only in the UI; no reveal action anywhere. |

**Explicitly out of scope for v1:** an attacker with administrator rights or physical
access to an unlocked machine; sandboxing downstream servers; protecting against the
user deliberately configuring a malicious server.

---

## 2. Secret handling

- Secrets live in the OS keychain by default, or an AES-256-GCM file vault with an
  Argon2id-derived key (ADR-0005).
- `config.json` stores a `SecretRef`, never a value.
- In memory, secret values use a wrapper with no value-revealing `Debug`/`Display` and
  `zeroize` on drop. They are resolved as late as possible and dropped immediately after
  use (at process spawn, at request signing).
- Secrets are never: logged, written to the ring buffer, included in a diagnostics
  bundle, sent to the WebView, included in an exported config, or passed as a
  command-line argument (argv is world-readable on most systems — use env or stdin).
- Redaction happens at the point of capture, not at the point of display, so a value
  cannot reach a buffer and leak from there later. It covers every secret resolved for a
  server's run, and literal `env` and header values whose names mark them as credentials
  (ADR-0039, ADR-0057). A URL in an error or a log line is shown without its query,
  fragment and user info (ADR-0057). Besides stderr, the logs and the call log, it covers the error a server's
  failure records and the reason a server is blocked, which `state.json` keeps
  (BACKEND.md §8.5).
- No hub tool takes or returns a secret value. Before the UI exists, secrets are entered
  with `mcp-hub-secrets` from a hidden terminal prompt or a `.env` file (ADR-0039).
- Deleting a server offers to delete its secrets. Orphaned references are detectable:
  `mcp-hub-secrets list` names them (`hub_core::secrets_admin`). Settings does not show
  them yet.
- A client's config file holds other servers' credentials in plain text. The hub reads
  it to detect, install and import, and nothing of it but entry names, commands,
  arguments with credential-looking ones hidden, and URLs reaches the WebView. An
  imported value under a credential's name goes to the secret store. The hub writes
  only its own `mcp-hub` member, after a backup beside the file (ADR-0044).

---

## 3. The local endpoints

The IPC endpoint for the bridge is the only one built. The loopback HTTP endpoint and
its client token (ADR-0025) are planned, not built yet (ROADMAP.md, "Later"); the rules
for them below are what it must meet when it is built.

- IPC and HTTP both bind to the local machine only. There is no configuration option to
  bind elsewhere; adding one requires an ADR.
- Two tokens, with different lifetimes for different paths (ADR-0025):
  - The **bridge token** is 256-bit, regenerated every hub run, written only to the
    runtime descriptor with owner-only permissions, never persisted across runs, never
    logged.
  - The **client token** (planned, with the HTTP endpoint) is 256-bit and long-lived,
    kept in the secret store, required by the HTTP endpoint. It necessarily ends up in the client's own config file in
    plaintext, which is why it is scoped to hub access alone, is no path to any downstream
    credential, and is rotatable in one click.
- Neither token is ever logged, and neither appears in a diagnostics bundle.
- The bridge token is checked in constant time, in a hello the hub reads with a size and
  a time limit (ADR-0029). Honest limit: on a shared machine another user could create
  the pipe name before the hub starts. The hub then fails to bind and says so; a bridge
  that connected to the impostor would have handed over only a per-run token that is
  worthless outside this hub run.
- The HTTP endpoint (planned) validates `Origin` and rejects browser-originating
  requests, so a web page the user visits cannot drive the hub.
- Token comparison is constant-time.
- `GET /healthz` (planned, with the HTTP endpoint) is the only unauthenticated route and
  returns nothing but version and readiness.

---

## 4. Executing downstream servers

A server entry is a command line. Treat adding one as consequential:

- No shell. argv vector only, no string concatenation, no `cmd /c`, no `sh -c`.
- No batch files on Windows, because `CreateProcess` would hand them to `cmd.exe` and
  its argument parsing. npm's generated `.cmd` shims are matched against known templates
  and their target is run directly; anything that does not match is refused
  (ADR-0030).
- Environment is constructed explicitly, not inherited wholesale (BACKEND.md §5).
- Before a server from a catalog entry or template runs for the first time, the UI shows
  the fully rendered command, args, env keys, URL and headers, with the source named.
- Template rendering is strict placeholder substitution with no expression language.
  Parameter values are never interpreted as code and never spliced into a shell string.
- Paths and runtime names from a catalog entry are not silently resolved against an
  unexpected location; `npx`/`uvx` resolution uses `PATH` and the result is shown —
  for a shim, the target it resolved to as well as the shim.

---

## 5. Treating downstream servers as untrusted

Everything a downstream server sends is data, never instruction:

- Tool descriptions, resource contents and prompt text are passed through to the client
  as-is. The hub does not act on them, and must not let them influence its own routing,
  naming or configuration.
- A downstream server cannot cause the hub to add, enable, reconfigure or authorise
  another server. There is no MCP-facing mutation surface (BACKEND.md §2) precisely for
  this reason.
- Names from downstream are sanitised before republication: charset-checked, clamped,
  deduplicated. A hostile name cannot collide with another server's namespace or with
  the reserved `hub_` prefix. Prompt names get the same check as tool names. A listed
  resource URI or template with a control character in it is not republished. Every
  republished URI carries the owning server's alias, so one server cannot hand out a
  URI that routes to another (ADR-0033).
- Response size and frame-rate limits protect the hub from a server that floods it.
- stderr is captured as opaque text and never parsed for control information.
- Connections to remote servers check certificates against the operating system's trust
  store, with no option to skip the check. Plain `http` is refused for anything but this
  machine. Redirects are followed only within the configured origin, so a server cannot
  pass the configured headers on to another host. An error page is kept to a 1 KiB
  single-line prefix (ADR-0035).

---

## 6. OAuth for remote servers

- OAuth 2.1 authorization code flow with PKCE (S256). No implicit flow, no client
  secrets in a public client.
- The redirect URI is a loopback listener on an ephemeral port, bound for the duration
  of the flow only, accepting exactly one matching request.
- `state` is random per flow and verified before anything else in the answer, an error
  answer included; a mismatch aborts the flow loudly (ADR-0057).
- The authorization URL is opened in the user's real browser, never in an embedded
  WebView — the user must be able to see the address bar and the certificate.
- Access and refresh tokens go straight to the secret store. Refresh happens ahead of
  expiry; a failed refresh moves the server to `NeedsAuth` rather than retrying blindly.
- Every request to an authorization server is `https`. Plain `http` is allowed only to
  a loopback address, for a server that itself runs on this machine. Discovered
  endpoints and the authorization address are checked before use (ADR-0055).
- The redirect listener binds `127.0.0.1` only. It answers with a fixed page that
  echoes nothing and closes after the first `/callback`.
- The app opens the authorization address from Rust through the OS's default handler,
  never through a shell. The WebView gets no opener permission.
- A refused token is not a failed login: the hub never sends a password, so it counts
  nothing towards the login budget and blocks nothing (ADR-0034, ADR-0055).
- Tokens are scoped per server; no token is ever reused across servers.

---

## 7. Updates

- Tauri updater with signature verification. The public key is compiled into the app;
  the private key exists only as a secret of the `release` environment, which deploys
  from `v*` tags only, and in an offline backup. Only the signing step has it; no job
  that builds or runs a dependency's build script does, and the signing job installs
  without install scripts (ADR-0053, ADR-0057).
- Workflows declare their token's permissions; a job that writes keeps no token in its
  checkout, and third-party actions are pinned to a commit (ADR-0057).
- The signature names the version it was made for, and the app requires it to match the
  manifest, so an older signed installer cannot be passed off as a newer one.
- A release is checked against the app's key before it is published.
- The app never asks for a root or administrator password to update: a `.deb` install is
  sent to its release page instead.
- Update manifest and artifacts are served over HTTPS from GitHub Releases.
- An update is never installed silently: the user confirms, and the release notes are
  shown. A failed or unreachable update check is a silent no-op.
- Losing the private key means no existing install can be updated again. Back it up
  before the first release. See [UPDATES.md](UPDATES.md).

---

## 8. Catalog integrity

- Sources are fetched over HTTPS with certificate validation; no plain HTTP, no
  certificate bypass option.
- The official source is the project's own GitHub Pages deployment and is marked
  trusted. Every user-added source is marked untrusted and shown as such on each entry.
  Nothing promotes it, neither the UI nor `trusted` in `config.json` (ADR-0023,
  ADR-0049).
- Plain HTTP is allowed only to this machine. Entries are fetched only from their index's
  origin, every body has a size limit, and redirects stay on the same origin.
- A catalog entry that fails schema validation is skipped with a visible notice; the
  rest of the catalog still loads.
- The official manifest is minisign-signed in addition to HTTPS (ADR-0023); a signature
  that does not verify means the cached copy is kept and the user is told. Third-party
  sources are not verified and never become trusted.
- The signature is checked again each time the cache is read. A signed index older than
  the one in use is refused, so an old index cannot be replayed (ADR-0049).
- The signing key is a secret of the `github-pages` environment, which deploys from main
  only. The signing tool is built before the key enters the job, so no dependency's
  build script sees it, and it reads the key from the environment only (ADR-0051).
- Signing covers the distribution path only. The control that actually matters is the
  confirmation-before-execution rule in §4, which applies to every source without
  exception.

---

## 9. Call-log payloads

The call log can hold the full content of every request and response (ADR-0014). Those
payloads are whatever the user's systems return — customer records, source code, table
contents. Treat the log as sensitive data, not as diagnostics.

- Default capture level is `summary`: timing, sizes and outcomes, no payload content.
  Recording content is a deliberate choice the user makes.
- Redaction happens at capture, before anything enters the buffer. A secret value must
  never exist in the buffer and be hidden only at render time.
- The buffer is memory-only unless per-server persistence is switched on. That switch
  warns that payloads will be written to disk, names the directory, and states the
  retention. What is written is the record as kept, masked at capture; clearing the log
  and removing the server delete the files (ADR-0046).
- The diagnostics bundle replaces every `env` and header literal in the config with
  `[redacted]`, whatever its name (ADR-0045), and is searched by the canary test.
- The diagnostics bundle includes call-log entries at `summary` detail only. Including
  payloads is a separate, explicitly ticked option, and the bundle's manifest lists what
  it contains so the user can see what they are about to share.
- `calls_export` with payloads is an explicit parameter, never a default. The file is
  written from Rust to a path the person picks in the native save dialog; the WebView
  gets no file access (ADR-0042).
- "Copy as curl" names a remote server's headers with placeholder variables and never
  carries their values or the URL's user info, query or fragment.
- A manual run's answer reaches the WebView masked with the run's redactor, like a
  payload. A saved call is never written with a credential in its arguments: the hub
  refuses the save and names the argument, never the value (ADR-0043).

## 10. Not locking the user out of their own systems

Many target systems lock an account after a few failed logins. An automatic retry loop
holding a wrong credential is therefore a way for this app to cause real harm outside
itself. Two controls, specified in ADR-0016 and ADR-0017:

- **Probe before authenticating.** A credential-free reachability check runs first, so a
  system that is simply not reachable — VPN down — never consumes a login attempt.
- **Never retry a credential automatically.** Authentication failures do not back off and
  retry; they block. The block is persisted, so a hub restart cannot spend attempts
  either. Where a failure cannot be positively classified and credentials are configured,
  the conservative branch is taken: at most one attempt.

Running a set of saved calls stops as soon as the server stops taking calls, so a
refused login is not followed by the rest of the set (ADR-0043). A login refused while
a server runs blocks it on the first refusal, and only a change to what the login is
made of, or "try again", lifts a block (ADR-0057).

Servers that refer to the same secret, such as the servers of one account, share a
block: when one is blocked, the others are stopped and blocked before they try the same
password. "Try again" lifts one of them at a time (ADR-0061).

A test asserts the attempt budget end to end (BACKEND.md §9). This is not a nice-to-have
check — it is the control that keeps a configuration mistake from locking a production
account.

## 11. What this app does not protect against — and says so

The docs must state these plainly rather than imply a stronger guarantee:

- Downstream MCP servers run with the user's full privileges and can read and write
  anything the user can. The hub does not sandbox them.
- Any local process running as the user can read the runtime token and therefore use the
  hub's endpoint.
- A tool result from one server is visible to the model alongside every other server's
  tools; the hub provides no isolation between them inside a conversation.

---

## 12. Review checklist

Any change touching these areas needs a deliberate pass:

- [ ] Does a secret value reach a log, a buffer, a diagnostics bundle, the WebView or an export?
- [ ] Does new code build a command string instead of an argv vector?
- [ ] Does new code bind to anything other than loopback?
- [ ] Does downstream-controlled data flow into a naming, routing or configuration decision?
- [ ] Does a new catalog or template feature introduce evaluation rather than substitution?
- [ ] Does a new endpoint skip the token check or the `Origin` check?
- [ ] Does an error message leak a token, a password or a full URL with credentials?
- [ ] Can a new retry, health-check or reconnect path reach a credential without passing the auth-attempt budget?
- [ ] Does a new probe or pre-check read a secret? It must not.
- [ ] Does new code copy payload bytes before checking the capture level?
- [ ] Does a new export, bundle or event carry payloads without an explicit opt-in?
- [ ] Does anything published — changelog, release body, docs, in-app panel — carry an email address?
