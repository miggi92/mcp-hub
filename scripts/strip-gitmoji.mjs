#!/usr/bin/env node
/**
 * Strip the leading gitmoji from changelog entries (ADR-0018).
 *
 *   changelogen --no-output --hideAuthorEmail | node scripts/strip-gitmoji.mjs
 *
 * Why: this repository writes commit subjects as `feat: :sparkles: description`,
 * which is pleasant in `git log`. changelogen already prints an emoji per
 * section heading, so passing the subject through verbatim yields a second
 * emoji on every line plus the double space the shortcode leaves behind:
 *
 *   - ✨  generate the changelog        ->  - generate the changelog
 *
 * Only list items are touched, and only a leading emoji. Section headings keep
 * theirs, and an emoji a human wrote inside a sentence is left alone.
 */

const LIST_ITEM = /^(\s*[-*]\s+)(.*)$/

// Pictographic characters plus the variation selector and ZWJ sequences that
// compose them. Anchored, so only a leading run is removed.
const LEADING_EMOJI
  = /^(?:\p{Extended_Pictographic}(?:️|‍\p{Extended_Pictographic})*[\u{1F3FB}-\u{1F3FF}]?\s*)+/u

async function readStdin() {
  const chunks = []
  for await (const chunk of process.stdin) chunks.push(chunk)
  return Buffer.concat(chunks).toString('utf8')
}

function stripLine(line) {
  const item = line.match(LIST_ITEM)
  if (!item) return line

  const [, bullet, rest] = item
  const stripped = rest.replace(LEADING_EMOJI, '')

  // A bullet that was nothing but an emoji keeps its original text: dropping
  // it would leave an empty entry, which is worse than a stray emoji.
  if (stripped.trim() === '') return line

  return bullet + stripped
}

const input = await readStdin()
process.stdout.write(input.split('\n').map(stripLine).join('\n'))
