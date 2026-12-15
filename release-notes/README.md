# Release notes

Optional, one file per version: `release-notes/<version>.md`, written by hand in the
pull request that prepares the release (ADR-0019, ADR-0053). When a file exists, its
highlights open the GitHub Release text and the app's What's new panel; without one,
the panel shows the `feat:` entries.

Each highlight is a `## Title` heading, the text under it, and an optional link into
the app:

```markdown
## Updates itself
mcp-hub finds, downloads and installs new versions by itself, signed by this project.
Link: app://settings
```

A link is `app://<route>` or `help://<page>` (a page under `docs/content`, such as
`help://guides/updating`). CI checks every file (`node scripts/whats-new.mjs --check`).
No email addresses.
