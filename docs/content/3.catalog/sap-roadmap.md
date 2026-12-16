---
title: SAP Road Map Explorer
description: Search the SAP Road Map Explorer with your SAP account.
---

This entry runs the community server `sap-roadmap-mcp` from [marianfoo/sap-mcp-servers](https://github.com/marianfoo/sap-mcp-servers). It searches the SAP Road Map Explorer for planned and delivered features and can export what it finds as Markdown. A road map is planning information, not a commitment by SAP.

## Before you install

- Node.js 22.12 or newer.
- An SAP account (SAP Universal ID or S-user) that can open the SAP Road Map Explorer (roadmaps.sap.com), and its password.
- Chromium for Playwright, which the package downloads the first time it is installed.

## Install

| Field | What to enter |
|---|---|
| Alias | The prefix of the tools, `sap-roadmap` by default |
| Account | An SAP account you have set up, or **Enter a user and password** |
| SAP user | The email address or S-user ID you sign in with, if you enter them here |
| Password | Your SAP password, if you enter it here. It goes into the secret store |
| Show the browser at sign-in | Off. Turn it on when your account asks for a second factor |

The server signs in when Claude first uses one of its tools, not when it starts. It opens a browser of its own for that, hidden unless **Show the browser at sign-in** is on.

## Signing in once for all SAP entries

SAP Notes, SAP Business Accelerator Hub and SAP Road Map Explorer sign in with the same SAP account. Install the first one with **Save them as an account** ticked, and choose that account for the others: the user and password are then entered once, and a new password goes in once, in **Settings → Accounts**. See [Accounts](/guides/credentials#accounts-one-user-and-password-for-several-servers).

The servers also keep the sign-in in `~/.sap-mcp/sso-storage-state.json` in your home folder and share it: once one of them has signed in, the others usually do not need to.

If your account asks for a second factor:

1. Edit the server and turn on **Show the browser at sign-in**.
2. Use one of its tools in Claude. A browser window opens: finish the sign-in there.
3. Edit the server again and turn the option off.

## Lockout protection

SAP locks an account after a few failed sign-ins. When the server reports that its sign-in failed, the hub stops it in **Blocked after failed login** and sends no further password. The other servers of the same account are blocked with it, before they try the same password. Correct the password, or choose **Try again with the same credential**. See [Account lockout](/guides/account-lockout).

A sign-in that waits for a second factor nobody enters also ends as a failed sign-in, so the server is blocked until you turn on **Show the browser at sign-in** or try again.
