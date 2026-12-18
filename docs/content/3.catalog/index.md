---
title: The catalog
description: What the catalog is, where its entries come from, and how far to trust them.
---

The catalog is a list of ready-made server templates. Installing from it fills in a form instead of writing a command line by hand.

## Where the entries come from

- **The official catalog** lives in the [mcp-hub repository](https://github.com/miggi92/mcp-hub/tree/main/catalog). New entries arrive in the app without an app update. It is signed, and the app takes it only with a valid signature.
- **Other sources** you add in **Settings** are never trusted, signed or not. Their entries carry a badge.
- **Your own templates** are ones you saved from a server you set up, or imported.

## What trust changes

Nothing about what runs. Before any server is installed, from any source, the app shows the exact command and asks you to confirm. Trust only decides how loudly the app warns.

Every server, from the catalog or not, runs with your rights. See [Security](/about/security).

## Entries

In the app, the catalog is grouped: SAP, This computer, Development and so on. The buttons above the list narrow it to one group.

- [SAP ABAP (ADT)](/catalog/sap-abap-adt)
- [SAP ADT for Eclipse](/catalog/sap-adt-eclipse)
- [SAP Notes](/catalog/sap-notes)
- [SAP Business Accelerator Hub](/catalog/sap-api-hub)
- [SAP Road Map Explorer](/catalog/sap-roadmap)
- [SAP Fiori](/catalog/sap-fiori)
- [SAP CAP](/catalog/sap-cap)
- [UI5](/catalog/sap-ui5)
- [UI5 Web Components](/catalog/sap-ui5-webcomponents)
- [Filesystem](/catalog/filesystem)
- [Nuxt](/catalog/nuxt)
- [Nuxt UI](/catalog/nuxt-ui)

## Add an entry

Entries are added by pull request to the `catalog/` folder of the repository. CI checks each entry the way the app reads it. [Contributing to the catalog](/catalog/contributing) explains the format and the checks.
