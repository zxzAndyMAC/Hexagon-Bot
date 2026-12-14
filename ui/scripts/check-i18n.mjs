#!/usr/bin/env node
// D19 i18n gate: verifies all 7 original locales exist, have 100% key parity with `en`,
// non-empty leaf values, and 100% matching {{placeholder}} interpolation variables.
import { readFileSync, readdirSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { fileURLToPath } from 'node:url'

const REQUIRED_LOCALES = ['en', 'es', 'fr', 'ja', 'pt', 'zh-CN', 'zh-TW']

const dir =
  process.env.I18N_LOCALES_DIR ??
  join(dirname(fileURLToPath(import.meta.url)), '../src/i18n/locales')

function loadLocale(file) {
  const raw = readFileSync(join(dir, file), 'utf8')
  if (file.endsWith('.json')) {
    return JSON.parse(raw)
  }
  const src = raw.replace(/^export default/, 'return')
  return new Function(src)()
}

function flatten(obj, prefix = '', out = new Map()) {
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k
    if (v && typeof v === 'object' && !Array.isArray(v)) {
      flatten(v, key, out)
    } else {
      out.set(key, v)
    }
  }
  return out
}

function extractPlaceholders(value) {
  if (typeof value !== 'string') return []
  return [...value.matchAll(/\{\{\s*([\w.-]+)\s*\}\}/g)].map((m) => m[1]).sort()
}

const files = readdirSync(dir)
  .filter((f) => f.endsWith('.json') || f.endsWith('.ts'))
  .sort()

const localeNames = new Set(files.map((f) => f.replace(/\.(json|ts)$/, '')))
let failed = false

for (const req of REQUIRED_LOCALES) {
  if (!localeNames.has(req)) {
    console.error(`missing required locale: ${req}`)
    failed = true
  }
}

const enFile = files.find((f) => f === 'en.json' || f === 'en.ts')
if (!enFile) {
  console.error('missing reference locale en.json / en.ts')
  process.exit(1)
}

const ref = flatten(loadLocale(enFile))

for (const f of files) {
  const map = flatten(loadLocale(f))
  const missing = [...ref.keys()].filter((k) => !map.has(k))
  const extra = [...map.keys()].filter((k) => !ref.has(k))
  const empty = []
  const placeholderMismatch = []

  for (const [k, v] of map.entries()) {
    if (typeof v !== 'string' || v.trim().length === 0) {
      empty.push(k)
      continue
    }
    if (ref.has(k)) {
      const want = extractPlaceholders(ref.get(k))
      const got = extractPlaceholders(v)
      if (want.join(',') !== got.join(',')) {
        placeholderMismatch.push(`${k}: expected [${want.join(', ')}], got [${got.join(', ')}]`)
      }
    }
  }

  if (missing.length || extra.length || empty.length || placeholderMismatch.length) {
    failed = true
    console.error(
      `${f}: ${map.size} keys — missing ${missing.length}, extra ${extra.length}, empty ${empty.length}, placeholder mismatches ${placeholderMismatch.length}`,
    )
    for (const k of missing.slice(0, 10)) console.error(`  - missing: ${k}`)
    for (const k of extra.slice(0, 10)) console.error(`  + extra: ${k}`)
    for (const k of empty.slice(0, 10)) console.error(`  ! empty: ${k}`)
    for (const m of placeholderMismatch.slice(0, 10)) console.error(`  ~ placeholder: ${m}`)
  } else {
    console.log(`${f}: ${map.size} keys — ok`)
  }
}

if (failed) process.exit(1)
console.log(`i18n ok — ${files.length} locales (${[...localeNames].sort().join(', ')}), ${ref.size} keys each`)
