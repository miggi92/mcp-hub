#!/usr/bin/env node
/**
 * Fail if an email address appears in generated, publishable output (ADR-0027).
 *
 *   node scripts/check-no-emails.mjs <file>...     scan files
 *   <producer> | node scripts/check-no-emails.mjs  scan stdin
 *
 * Why this exists: git author fields and `Co-Authored-By:` trailers carry real
 * addresses, including work addresses. This repository is public, and anything
 * published to a release is mirrored and indexed. A changelog generator that
 * passes author metadata through would leak them permanently.
 */

import { readFileSync } from 'node:fs'

const EMAIL = /[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g

// Addresses that are not a person: bot and no-reply identities.
const ALLOWED = [
  /^noreply@/i,
  /^[0-9]+\+[^@]+@users\.noreply\.github\.com$/i,
  /@users\.noreply\.github\.com$/i,
]

async function readStdin() {
  const chunks = []
  for await (const chunk of process.stdin) chunks.push(chunk)
  return Buffer.concat(chunks).toString('utf8')
}

function scan(label, text) {
  const hits = []
  for (const match of text.matchAll(EMAIL)) {
    const address = match[0]
    if (ALLOWED.some((re) => re.test(address))) continue

    const line = text.slice(0, match.index).split('\n').length
    hits.push({ label, line, address })
  }
  return hits
}

const files = process.argv.slice(2)
const sources = files.length
  ? files.map((f) => [f, readFileSync(f, 'utf8')])
  : [['<stdin>', await readStdin()]]

const hits = sources.flatMap(([label, text]) => scan(label, text))

if (hits.length) {
  console.error('Email addresses found in output that gets published:\n')
  for (const { label, line, address } of hits) {
    // Print the address so it can be traced; this output is CI-only.
    console.error(`  ${label}:${line}  ${address}`)
  }
  console.error('\nCredit contributors by GitHub handle instead (ADR-0027).')
  process.exit(1)
}

console.log(`No email addresses in ${sources.length} source(s).`)
