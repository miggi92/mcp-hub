---
title: UI5
description: Create, check and look up OpenUI5 and SAPUI5 apps and integration cards.
---

This entry runs the official server [@ui5/mcp-server](https://github.com/UI5/mcp-server), published by SAP's UI5 team. It creates UI5 apps and integration cards, reads the UI5 API reference and guidelines for the version a project uses, and runs the UI5 linter and the manifest validation on a project.

## Before you install

- Node.js 20.17 or newer.

## Install

| Field | What to enter |
|---|---|
| Alias | The prefix of the tools, `sap-ui5` by default |
| Allowed domains | Leave empty for the default: localhost and services.odata.org. Domains whose OData services the server may contact when it creates an app, separated by commas. |

The server runs on this computer and needs no account or key. It works on the files of the project Claude points it at.
