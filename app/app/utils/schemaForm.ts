/**
 * A form from a tool's `inputSchema` (FRONTEND.md §3 `ToolRunner`). The schema
 * comes from the server and is untrusted: it only decides which fields show,
 * every text in it is shown as text, and anything the form cannot express is
 * a JSON field. The hub checks the arguments against the schema again before
 * it sends them (ADR-0043).
 */

export type FieldKind = 'string' | 'number' | 'integer' | 'boolean' | 'enum' | 'json'

export interface Field {
  name: string
  kind: FieldKind
  required: boolean
  description: string | null
  /** For `enum`: each option, as JSON text. */
  options: string[]
  /** The schema's `default`, shown as a hint and never filled in. */
  hint: string | null
}

/** More properties than this is no form anyone fills in: raw JSON instead. */
const MAX_FIELDS = 100
const MAX_TEXT = 500

type Plain = Record<string, unknown>

function isPlain(value: unknown): value is Plain {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function text(value: unknown): string | null {
  return typeof value === 'string' && value.length ? value.slice(0, MAX_TEXT) : null
}

function kindOf(property: Plain): FieldKind {
  if (Array.isArray(property.enum) && property.enum.length) return 'enum'
  switch (property.type) {
    case 'string': return 'string'
    case 'number': return 'number'
    case 'integer': return 'integer'
    case 'boolean': return 'boolean'
    default: return 'json'
  }
}

/** The fields for `schema`, or `null` when it is not one a form can show. */
export function fieldsOf(schema: unknown): Field[] | null {
  if (!isPlain(schema)) return null
  if (schema.type !== undefined && schema.type !== 'object') return null
  const properties = schema.properties ?? {}
  if (!isPlain(properties)) return null
  const names = Object.keys(properties)
  if (names.length > MAX_FIELDS) return null
  const required = new Set(Array.isArray(schema.required) ? schema.required.filter(r => typeof r === 'string') : [])
  return names.map((name) => {
    const property = properties[name]
    const plain = isPlain(property) ? property : {}
    const kind = isPlain(property) ? kindOf(plain) : 'json'
    return {
      name,
      kind,
      required: required.has(name),
      description: text(plain.description) ?? text(plain.title),
      options: kind === 'enum' ? (plain.enum as unknown[]).slice(0, 200).map(o => JSON.stringify(o)) : [],
      hint: plain.default === undefined ? null : JSON.stringify(plain.default).slice(0, MAX_TEXT),
    }
  })
}

export type Built = { ok: true, args: Plain } | { ok: false, field: string }

/**
 * The arguments the form's `values` make. An empty field is left out; a
 * number that is not one goes as typed, so the hub's check names it.
 */
export function buildArguments(fields: Field[], values: Record<string, string>): Built {
  const args: Plain = {}
  for (const field of fields) {
    const value = values[field.name] ?? ''
    if (value === '') continue
    switch (field.kind) {
      case 'string':
        args[field.name] = value
        break
      case 'number':
      case 'integer': {
        const n = Number(value)
        args[field.name] = value.trim() !== '' && Number.isFinite(n) ? n : value
        break
      }
      case 'boolean':
        args[field.name] = value === 'true'
        break
      case 'enum':
      case 'json':
        try {
          args[field.name] = JSON.parse(value)
        }
        catch {
          return { ok: false, field: field.name }
        }
        break
    }
  }
  return { ok: true, args }
}

/** The form's values for `args`, when going back from raw JSON. */
export function valuesFrom(fields: Field[], args: Plain): Record<string, string> {
  const values: Record<string, string> = {}
  for (const field of fields) {
    const value = args[field.name]
    if (value === undefined) values[field.name] = ''
    else if (field.kind === 'string' && typeof value === 'string') values[field.name] = value
    else if (field.kind === 'json') values[field.name] = JSON.stringify(value, null, 2)
    else values[field.name] = typeof value === 'string' && field.kind !== 'enum' ? value : JSON.stringify(value)
  }
  return values
}

/** Raw JSON text as arguments: an object, or nothing. */
export function parseObject(raw: string): Plain | null {
  if (raw.trim() === '') return {}
  try {
    const value: unknown = JSON.parse(raw)
    return isPlain(value) ? value : null
  }
  catch {
    return null
  }
}
