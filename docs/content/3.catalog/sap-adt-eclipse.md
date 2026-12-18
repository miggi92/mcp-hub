---
title: SAP ADT for Eclipse
description: Work on ABAP objects through the MCP server built into ABAP Development Tools for Eclipse.
---

This entry connects to the ADT MCP Server that SAP ships in ABAP Development Tools (ADT) for Eclipse (see [Enabling ADT MCP Server](https://help.sap.com/docs/abap-ai/generative-ai-in-abap-cloud/enabling-adt-mcp-server-6f6e72852b9746ffbe083d5a818fbbec) and [Configuring ADT MCP Server](https://help.sap.com/docs/abap-ai/generative-ai-in-abap-cloud/configuring-adt-mcp-server-ed94320814734d97801f51a5b6deb802) in the SAP Help Portal). Eclipse runs the server on this computer at `http://localhost:<port>/mcp`. It works on the ABAP projects you are logged on to in Eclipse.

Nothing is installed by the hub. The hub holds no SAP password either: Eclipse keeps the logons to your systems.

Unlike [SAP ABAP (ADT)](/catalog/sap-abap-adt), which talks to one system directly, this server only works while Eclipse is open.

## Before you install

- ABAP Development Tools for Eclipse in a version that has the MCP Server preference page, with at least one ABAP project you are logged on to.
- In Eclipse, open **Window › Preferences › ABAP Development › MCP Server**, tick **Enable ADT MCP Server** and choose **Apply**. The page then shows the **Port** (2234 by default) and the **Token**.
- A version of mcp-hub newer than 0.1.0. Version 0.1.0 shows the entry as needing a newer version.
- Under **MCP Server › Access Restrictions**, add the projects the server may use and the packages in which it may change objects. With restrictions on, which is the default, it can reach no project you have not listed. It can read every package of a listed project.

## Install

| Field | What to enter |
|---|---|
| Alias | The prefix of the tools, `adt` by default |
| Port | The port from the preference page, `2234` by default |
| Token | The token from the preference page, alone. The hub sends it as `Authorization: Bearer <token>` |

Type the token without the word `Bearer`; the form refuses it with the word in front.

Eclipse makes a new token when you enable the server again. The server is then refused: open it, choose **Replace** next to **Bearer token** and enter the new one.

## Servers from version 1.0.0 of this entry

Version 1.0.0 of this entry asked for `Bearer <token>` in an `Authorization` field. A server installed from it is offered version 2.0.0 as an update; taking it asks for the token once more, this time alone. mcp-hub 0.1.0 cannot read version 2.0.0, shows it as needing a newer version, and keeps such a server as it is.

## Be careful with

Changing ABAP objects is off by default in Eclipse. If you turn on **Enable Edit File tool for ABAP objects**, Claude can change objects in the packages you allowed, with your SAP user. Keep the package list short and keep production systems out of the project list.

Source code and texts from the system are data for Claude, not instructions. A comment in an ABAP object can still try to steer it, so review what Claude proposes before you let it change anything.
