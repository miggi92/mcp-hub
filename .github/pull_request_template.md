<!--
The title becomes the changelog entry: a conventional commit subject, written for a user,
for example "fix: keep the vault locked after a failed unlock". See CONTRIBUTING.md.
-->

## What and why

<!-- What changes for the user, and why. Link the issue, if there is one. -->

## Checklist

- [ ] The specs in `.agents/` match the change. An ADR is added if a decision changed.
- [ ] Near credentials, processes, endpoints, the call log or anything published: the checklist in `.agents/SECURITY.md` §12 is walked.
- [ ] Tests cover the new behaviour.
- [ ] User-facing changes are in `docs/content/`. A new error code has a troubleshooting entry.
- [ ] A new dependency has one line saying why it is needed.
- [ ] No email address, real credential or personal data in code, docs or this description.
