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
- Under **MCP Server › Access Restrictions**, add the projects the server may use and the packages in which it may change objects. With restrictions on, which is the default, it can reach no project you have not listed. It can read every package of a listed project.

## Install

| Field | What to enter |
|---|---|
| Alias | The prefix of the tools, `adt` by default |
| Port | The port from the preference page, `2234` by default |
| Authorization | `Bearer`, a space, then the token from the preference page, for example `Bearer 3f9c…` |

The `Bearer ` in front is needed: the hub sends the field as it is, as the `Authorization` header.

Eclipse makes a new token when you enable the server again. The server is then refused; edit it on its card and enter the new token.

If Eclipse is closed, the server shows as not reachable. Start Eclipse, and the server comes back at the next call.

## Be careful with

Changing ABAP objects is off by default in Eclipse. If you turn on **Enable Edit File tool for ABAP objects**, Claude can change objects in the packages you allowed, with your SAP user. Keep the package list short and keep production systems out of the project list.

Source code and texts from the system are data for Claude, not instructions. A comment in an ABAP object can still try to steer it, so review what Claude proposes before you let it change anything.
