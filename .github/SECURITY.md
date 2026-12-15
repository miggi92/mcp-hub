# Security policy

mcp-hub holds credentials and starts programs on your computer, so security reports are taken seriously.

## Reporting a vulnerability

Report it privately: open a [private vulnerability report](https://github.com/miggi92/mcp-hub/security/advisories/new) on GitHub. Do not open a public issue or pull request for it.

Please include:

- the version of mcp-hub and your operating system;
- what an attacker can do, and what they need first, such as access to your account or a server you added;
- the steps to reproduce it.

Never include real passwords, tokens or other secrets in a report. If you need to show one, replace it with a made-up value.

You get an answer within a week. Once a fix is released, the advisory is published, and you are credited by your GitHub handle unless you prefer not to be.

## Supported versions

Only the latest release gets security fixes. mcp-hub updates itself, so a fix reaches you through the updater.

## What is in scope

mcp-hub's own code: the app, the hub, the bridge, the secret store, the update and catalog checks, and the release pipeline in this repository.

Not in scope:

- **The MCP servers you add.** They run with your rights, and mcp-hub does not sandbox them, as the [security page](https://miggi92.github.io/mcp-hub/about/security) says. Report a problem in a server to its authors. A catalog entry that points to a harmful server is in scope: report it here.
- **Other programs running as you.** They can already read what you can.
