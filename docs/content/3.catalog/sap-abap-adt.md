---
title: SAP ABAP (ADT)
description: Read ABAP objects from an SAP system over ADT, once per system.
---

This entry runs the community server [mcp-abap-adt](https://github.com/mario-andreschak/mcp-abap-adt). It reads ABAP objects over the ABAP Development Tools (ADT) REST API: source code, table structures and contents, packages, classes and function groups.

## Before you install

- Node.js 20 or newer.
- The ADT service `/sap/bc/adt` is active in transaction `SICF`.
- An SAP user that may use ADT, and its password.
- The system reachable from your computer, often over the company VPN.

## Install once per system

Install the entry once for each system: development, test and production each get their own alias and their own credentials. The alias defaults to `sap-` and the system ID, so tools read like `sap-dev_GetTable`.

| Field | What to enter |
|---|---|
| System ID | The three-character system ID, for example `DEV` |
| System URL | Where the system answers HTTPS, with the port, for example `https://sap-dev.example.com:44300` |
| Client | The three-digit client, `100` by default |
| Logon language | Optional, for example `EN` |
| User, Password | The SAP user. The password goes into the secret store |

## Lockout protection

SAP locks a user after a few failed logins. The hub never retries a failed login: the server stops in **Blocked after failed login** and waits for you. See [Account lockout](/guides/account-lockout).

The hub checks that the system answers before it logs in. Without the VPN the server shows **Unreachable** and no password is used. See [Unreachable servers](/guides/unreachable).
