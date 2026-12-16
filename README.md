<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="build-assets/logo-wordmark-dark.svg">
    <img src="build-assets/logo-wordmark.svg" alt="mcp-hub" width="360">
  </picture>
</h1>

One MCP server for Claude and GitHub Copilot, with every other server behind it.

mcp-hub is a desktop app for Windows, macOS and Linux. Claude or GitHub Copilot connects to it as a single MCP server. Behind it, the hub starts and looks after every MCP server you add, local or remote, and shows the client all of their tools. Add a server, turn one off or remove it in the app: the client sees the change at once, without a config file to edit and without a restart.

- **Credentials stay out of config files.** Passwords and tokens live in your operating system's keychain, or in an encrypted file vault.
- **A failed login is never retried by itself**, so a wrong password cannot lock your account.
- **You see what happens.** Every server's state, its errors and its output, a call log, and a way to run any tool by hand.
- **Remote servers sign in with OAuth** in your own browser.
- **A catalog** of servers to install in a few clicks, SAP servers among them, and templates for your own.
- **One account for several servers:** set up a user and password once and let every server that signs in with it use it.

## Install

Download the installer for your system from the [latest release](https://github.com/miggi92/mcp-hub/releases). The [install guide](https://miggi92.github.io/mcp-hub/getting-started/install) explains the warnings Windows and macOS show for an unsigned app.

## Quick start

1. **Install and start mcp-hub.** It opens with an empty dashboard.
2. **Connect your client.** In the app, open **Clients** and install the hub into Claude Desktop, Claude Code, VS Code with GitHub Copilot, or the GitHub Copilot app and CLI. Then restart the client once. See [Connect a client](https://miggi92.github.io/mcp-hub/getting-started/connect-claude).
3. **Add a server** from the catalog, or by hand. Its tools show up in your client. See [Your first server](https://miggi92.github.io/mcp-hub/getting-started/first-server).

## Documentation

Everything else is on the [docs site](https://miggi92.github.io/mcp-hub/), and inside the app under **Help**, offline.

## Status

mcp-hub is at version **0.1**, its first stable release. It works and is used every day. Until 1.0 the format of the configuration file and of the catalog may still change between versions; mcp-hub then updates your file by itself and keeps a copy of the old one.

- The installers are not signed by Microsoft or Apple yet, so Windows and macOS warn before the first start.
- The servers you add run with your own rights. mcp-hub does not sandbox them: add only servers you trust. See [Security](https://miggi92.github.io/mcp-hub/about/security).
- mcp-hub sends nothing about you anywhere. Besides the update check and the catalog download, it talks only to the servers and systems you add. See [Privacy](https://miggi92.github.io/mcp-hub/about/privacy).

## Contributing

Bug reports, ideas and catalog entries are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first. To report a security problem, follow [SECURITY.md](.github/SECURITY.md) and do not open a public issue.

## License

[MIT](LICENSE)
