---
title: SAP Fiori
description: Generate and change SAP Fiori apps, with the Fiori documentation at hand.
---

This entry runs the official server [@sap-ux/fiori-mcp-server](https://github.com/SAP/open-ux-tools/tree/main/packages/fiori-mcp-server), published by SAP. It searches the SAP Fiori documentation, lists the Fiori apps in the project, generates Fiori elements apps from an OData service or a CAP project, and adds or changes features of an existing app. It reads the SAP systems saved in the SAP Fiori tools Connection Manager.

## Before you install

- Node.js 22 or newer.
- The first documentation search downloads a small embedding model (about 90 MB) from Hugging Face.

## Install

| Field | What to enter |
|---|---|
| Alias | The prefix of the tools, `sap-fiori` by default |

The server runs on this computer and needs no account or key. It works on the files of the project Claude points it at.

The entry turns off the server's usage telemetry (`SAP_UX_FIORI_TOOLS_DISABLE_TELEMETRY`). Generating an app can take minutes, so a call may run for up to ten minutes.
