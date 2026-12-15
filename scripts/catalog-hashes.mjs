// Writes each catalog entry's sha256 into catalog/index.json as entryHash
// (CATALOG.md §2, ADR-0047). Whenever it writes, updatedAt becomes now: the
// app refuses an index older than the one it has, so a changed catalog needs
// a later time (ADR-0049, ADR-0051).
//
//   --check  only report entries whose hash is out of date; exit 1 if any
//   --touch  set updatedAt even when no hash changed (an index-only edit)
import { createHash } from 'node:crypto'
import { readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, normalize, isAbsolute } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = join(dirname(fileURLToPath(import.meta.url)), '..', 'catalog')
const indexPath = join(root, 'index.json')
const check = process.argv.includes('--check')
const touch = process.argv.includes('--touch')
const index = JSON.parse(readFileSync(indexPath, 'utf8'))
let stale = 0
for (const entry of index.entries) {
  const relative = normalize(entry.entryUrl)
  if (isAbsolute(relative) || relative.startsWith('..')) throw new Error(`${entry.id}: entryUrl leaves catalog/`)
  const hash = `sha256-${createHash('sha256').update(readFileSync(join(root, relative))).digest('base64')}`
  if (entry.entryHash !== hash) {
    stale += 1
    console.log(`${entry.id}: ${check ? 'entryHash is out of date' : 'entryHash updated'}`)
    entry.entryHash = hash
  }
}
if (check) process.exit(stale ? 1 : 0)
if (stale || touch) {
  // Whole seconds, as the rest of the index's times.
  index.updatedAt = new Date().toISOString().replace(/\.\d{3}Z$/, 'Z')
  console.log(`updatedAt is now ${index.updatedAt}`)
  writeFileSync(indexPath, `${JSON.stringify(index, null, 2)}\n`)
}
