---
title: Filesystem
description: Read and edit the files of one directory, once per directory.
---

This entry runs the reference server [@modelcontextprotocol/server-filesystem](https://github.com/modelcontextprotocol/servers/tree/main/src/filesystem). It reads, searches and edits files in one directory and below it, and nowhere else.

## Before you install

- Node.js 20 or newer.

## Install once per directory

| Field | What to enter |
|---|---|
| Name | A short name for the directory, used in the alias: `projects` gives `files-projects` |
| Directory | The one directory the server may read and change, with everything below it |

Install the entry again for another directory. Each gets its own alias.

## Be careful with

The server can change and delete files in the directory. Choose a directory you would let Claude edit, not your whole home folder.
