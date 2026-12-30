#!/usr/bin/env node
// D52 Layer-1 Zero-Token Mechanical Architecture Guard for ADE-CORE-P0.
// Enforces 11 deterministic repository invariants in < 3s with zero external npm dependencies.

import fs from 'node:fs'
import path from 'node:path'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { performance } from 'node:perf_hooks'

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url))
const DEFAULT_ROOT = path.resolve(SCRIPT_DIR, '..')

// Constructed without embedding the literal dot-directory token in guard source.
const FORBIDDEN_AGENT_DIR_MARKER = `.${'o'}${'r'}${'c'}${'a'}`
const FORBIDDEN_BRAND_ORG = 'hexagon-org'
const FORBIDDEN_CN_VOICE_VENDOR = '\u8c46\u5305'

const WASM_PACKAGE_ALLOW_DENY = new Set([
  'ghostty-web',
  'web-tree-sitter',
  'tree-sitter-wasms',
  'onigasm',
  'vscode-oniguruma',
])

const PATH_REDACTOR_EXEMPT_FILES = new Set([
  'crates/hex-core/src/condenser.rs',
  'crates/hex-core/src/markdown_export.rs',
  'crates/hex-agent/src/draft.rs',
])

const VOICE_PROVIDER_EXEMPT_FILES = new Set([
  'ui/src/components/settings/VoiceInputTab.tsx',
])

const ADE_P0_NAMED_RUST_MODULES = [
  'crates/hex-core/src/shell_env_policy.rs',
  'crates/hex-core/src/gitignore_matcher.rs',
  'crates/hex-core/src/plan_anchor.rs',
  'crates/hex-agent/src/live/native/codex_app_server.rs',
  'crates/hex-agent/src/live/native/claude_stream.rs',
  'crates/hex-agent/src/live/native/process.rs',
  'crates/hex-agent/src/live/native/session.rs',
  'crates/hex-agent/src/live/github_http.rs',
  'crates/hex-browser/src/engine/input.rs',
  'crates/hex-browser/src/diagnostics/redaction.rs',
  'crates/hex-browser/src/egress.rs',
  'crates/hex-daemon/src/platform/probe_cache.rs',
  'crates/hex-daemon/src/pty/proc_host.rs',
  'crates/hex-daemon/src/pty/port_scan.rs',
  'crates/hex-daemon/src/mcp/ade_server.rs',
  'crates/hex-daemon/src/scm/remote.rs',
  'crates/hex-daemon/src/scm/pr_watch.rs',
  'crates/hex-daemon/src/transport/wire/turns/live/tools/proc_tools.rs',
  'crates/hex-daemon/src/transport/wire/turns/live/tools/browser_tools.rs',
  'crates/hex-daemon/src/transport/wire/turns/live/tools/plan_tools.rs',
]

const WORKSPACE_DAG_EDGES = {
  'hex-core': new Set(),
  'hex-protocol': new Set(),
  'hex-agent': new Set(['hex-core']),
  'hex-telemetry': new Set(['hex-core']),
  'hex-cua': new Set(['hex-core']),
  'hex-browser': new Set(['hex-core']),
  'hex-daemon': new Set([
    'hex-core',
    'hex-protocol',
    'hex-agent',
    'hex-telemetry',
    'hex-cua',
    'hex-browser',
  ]),
  'hex-desktop': new Set(['hex-protocol']),
}

const STORAGE_CRATES = new Set(['rusqlite', 'sqlx', 'libsqlite3-sys'])

const REQUIRED_PROD_HOST_HOOKS = ['with_github']

// ---------------------------------------------------------------------------
// CLI Parsing
// ---------------------------------------------------------------------------

function parseArgs(argv) {
  const opts = {
    root: DEFAULT_ROOT,
    json: false,
    strictPostC: false,
    hygieneFiles: null,
    withCargoDag: false,
    forbidCargoLockDiff: false,
  }
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i]
    if (arg === '--json') {
      opts.json = true
    } else if (arg === '--strict-post-c') {
      opts.strictPostC = true
    } else if (arg === '--with-cargo-dag') {
      opts.withCargoDag = true
    } else if (arg === '--forbid-cargo-lock-diff') {
      opts.forbidCargoLockDiff = true
    } else if (arg === '--root') {
      if (i + 1 >= argv.length || argv[i + 1].startsWith('--')) {
        return { error: 'Missing value for --root' }
      }
      opts.root = path.resolve(argv[++i])
    } else if (arg.startsWith('--root=')) {
      const val = arg.slice('--root='.length)
      if (!val) return { error: 'Missing value for --root' }
      opts.root = path.resolve(val)
    } else if (arg === '--hygiene-files') {
      if (i + 1 >= argv.length || argv[i + 1].startsWith('--')) {
        return { error: 'Missing value for --hygiene-files' }
      }
      opts.hygieneFiles = argv[++i]
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean)
    } else if (arg.startsWith('--hygiene-files=')) {
      const val = arg.slice('--hygiene-files='.length)
      opts.hygieneFiles = val
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean)
    } else if (arg === '--help' || arg === '-h') {
      return { help: true }
    } else {
      return { error: `Unknown argument: ${arg}` }
    }
  }
  if (!fs.existsSync(opts.root) || !fs.statSync(opts.root).isDirectory()) {
    return { error: `Root directory does not exist: ${opts.root}` }
  }
  return { opts }
}

// ---------------------------------------------------------------------------
// Filesystem & String Helpers
// ---------------------------------------------------------------------------

function toPosix(p) {
  return p.split(path.sep).join('/')
}

function relPath(root, absFile) {
  return toPosix(path.relative(root, absFile))
}

function walkFiles(dir, predicate, out = []) {
  if (!fs.existsSync(dir)) return out
  const entries = fs.readdirSync(dir, { withFileTypes: true })
  entries.sort((a, b) => a.name.localeCompare(b.name))
  for (const entry of entries) {
    if (entry.name === 'node_modules' || entry.name === 'target' || entry.name === '.git') {
      continue
    }
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      walkFiles(full, predicate, out)
    } else if (entry.isFile() && (!predicate || predicate(full, entry.name))) {
      out.push(full)
    }
  }
  return out
}

function countLines(text) {
  if (!text) return 0
  let count = 0
  for (let i = 0; i < text.length; i += 1) {
    if (text.charCodeAt(i) === 10) count += 1
  }
  if (!text.endsWith('\n')) count += 1
  return count
}

function getLineSnippet(rawText, lineNumber) {
  const lines = rawText.split(/\r?\n/)
  const raw = lines[lineNumber - 1] ?? ''
  const trimmed = raw.trim()
  return trimmed.length > 160 ? `${trimmed.slice(0, 157)}...` : trimmed
}

function lineNumberAt(text, index) {
  let line = 1
  for (let i = 0; i < index && i < text.length; i += 1) {
    if (text.charCodeAt(i) === 10) line += 1
  }
  return line
}

function isUiTestFile(rel) {
  return (
    /(?:^|\/)__tests__\//.test(rel) ||
    /\.(?:test|spec)\.[cm]?[jt]sx?$/.test(rel)
  )
}

function isUiDemoTransportFile(rel) {
  return (
    rel === 'ui/src/transport/demoTransport.ts' ||
    /^ui\/src\/transport\/demo[^/]*\.ts$/.test(rel) ||
    rel.startsWith('ui/src/transport/demo/')
  )
}

function isRustTestPath(rel) {
  const base = path.posix.basename(rel)
  return (
    /(?:^|\/)tests\//.test(rel) ||
    base === 'tests.rs' ||
    base.endsWith('_tests.rs') ||
    base.endsWith('_test.rs')
  )
}

// ---------------------------------------------------------------------------
// Line-Preserving JS/TS/CSS Comment Stripper
// ---------------------------------------------------------------------------

function maskPreservingNewlines(text, start, end, out) {
  for (let i = start; i < end; i += 1) {
    out.push(text.charCodeAt(i) === 10 ? '\n' : ' ')
  }
}

function stripJsComments(src) {
  const out = []
  const n = src.length
  let i = 0
  let prevNonSpace = ''
  let prevWord = ''
  const templateBraceDepths = []

  const canStartRegex = () => {
    if (!prevNonSpace) return true
    if ('([{:;,=!?&|+-*%^~<>'.includes(prevNonSpace)) return true
    if (
      prevWord &&
      (prevWord === 'return' ||
        prevWord === 'case' ||
        prevWord === 'throw' ||
        prevWord === 'in' ||
        prevWord === 'of' ||
        prevWord === 'typeof' ||
        prevWord === 'void' ||
        prevWord === 'delete' ||
        prevWord === 'yield' ||
        prevWord === 'await' ||
        prevWord === 'new')
    ) {
      return true
    }
    return false
  }

  const scanTemplateChunk = () => {
    while (i < n) {
      const ch = src[i]
      if (ch === '\\') {
        out.push(ch)
        i += 1
        if (i < n) {
          out.push(src[i])
          i += 1
        }
        continue
      }
      if (ch === '`') {
        out.push(ch)
        i += 1
        prevNonSpace = '`'
        prevWord = ''
        return
      }
      if (ch === '$' && src[i + 1] === '{') {
        out.push('$', '{')
        i += 2
        templateBraceDepths.push(1)
        prevNonSpace = '{'
        prevWord = ''
        return
      }
      out.push(ch)
      i += 1
    }
  }

  while (i < n) {
    const ch = src[i]
    const next = src[i + 1]

    if (ch === '/' && next === '/') {
      const start = i
      i += 2
      while (i < n && src[i] !== '\n') i += 1
      maskPreservingNewlines(src, start, i, out)
      continue
    }

    if (ch === '/' && next === '*') {
      const start = i
      i += 2
      while (i < n && !(src[i] === '*' && src[i + 1] === '/')) i += 1
      if (i < n) i += 2
      maskPreservingNewlines(src, start, i, out)
      continue
    }

    if (ch === '"' || ch === "'") {
      const quote = ch
      out.push(ch)
      i += 1
      while (i < n) {
        const c = src[i]
        out.push(c)
        i += 1
        if (c === '\\' && i < n) {
          out.push(src[i])
          i += 1
        } else if (c === quote) {
          break
        }
      }
      prevNonSpace = quote
      prevWord = ''
      continue
    }

    if (ch === '`') {
      out.push(ch)
      i += 1
      scanTemplateChunk()
      continue
    }

    if (ch === '/' && canStartRegex()) {
      out.push(ch)
      i += 1
      let inClass = false
      while (i < n) {
        const c = src[i]
        if (c === '\n') break
        out.push(c)
        i += 1
        if (c === '\\' && i < n) {
          out.push(src[i])
          i += 1
        } else if (c === '[') {
          inClass = true
        } else if (c === ']') {
          inClass = false
        } else if (c === '/' && !inClass) {
          break
        }
      }
      prevNonSpace = '/'
      prevWord = ''
      continue
    }

    if (templateBraceDepths.length > 0) {
      if (ch === '{') {
        templateBraceDepths[templateBraceDepths.length - 1] += 1
        out.push(ch)
        i += 1
        prevNonSpace = '{'
        prevWord = ''
        continue
      }
      if (ch === '}') {
        templateBraceDepths[templateBraceDepths.length - 1] -= 1
        out.push(ch)
        i += 1
        if (templateBraceDepths[templateBraceDepths.length - 1] === 0) {
          templateBraceDepths.pop()
          scanTemplateChunk()
          continue
        }
        prevNonSpace = '}'
        prevWord = ''
        continue
      }
    }

    if (/[A-Za-z_$]/.test(ch)) {
      const start = i
      while (i < n && /[A-Za-z0-9_$]/.test(src[i])) i += 1
      const word = src.slice(start, i)
      out.push(word)
      prevWord = word
      prevNonSpace = word[word.length - 1]
      continue
    }

    out.push(ch)
    if (!/\s/.test(ch)) {
      prevNonSpace = ch
      prevWord = ''
    }
    i += 1
  }
  return out.join('')
}

// ---------------------------------------------------------------------------
// Line-Preserving Rust Lexer & #[cfg(test)] Stripper
// ---------------------------------------------------------------------------

function isIdentStart(code) {
  return (
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122) ||
    code === 95
  )
}

function isIdentPart(code) {
  return isIdentStart(code) || (code >= 48 && code <= 57)
}

/**
 * Single-pass Rust scanner producing line-number-preserving views:
 * - noComments: comments stripped, #[cfg(test)] kept, strings kept
 * - prodWithStrings: comments + #[cfg(test)] items stripped, strings kept
 * - prodNoStrings: comments + #[cfg(test)] items stripped, string/char bodies masked
 * - tokens: non-comment tokens with byte spans and 1-based line numbers
 */
function analyzeRustSource(src) {
  const n = src.length
  const noCommentsChars = Array.from(src)
  const stringRanges = [] // { start, end, innerStart, innerEnd }

  let i = 0
  while (i < n) {
    const ch = src[i]
    const next = src[i + 1]

    // Line comment
    if (ch === '/' && next === '/') {
      const start = i
      i += 2
      while (i < n && src[i] !== '\n') i += 1
      for (let k = start; k < i; k += 1) {
        if (noCommentsChars[k] !== '\n') noCommentsChars[k] = ' '
      }
      continue
    }

    // Nested block comment
    if (ch === '/' && next === '*') {
      const start = i
      i += 2
      let depth = 1
      while (i < n && depth > 0) {
        if (src[i] === '/' && src[i + 1] === '*') {
          depth += 1
          i += 2
        } else if (src[i] === '*' && src[i + 1] === '/') {
          depth -= 1
          i += 2
        } else {
          i += 1
        }
      }
      for (let k = start; k < i; k += 1) {
        if (noCommentsChars[k] !== '\n') noCommentsChars[k] = ' '
      }
      continue
    }

    // Raw strings: r"...", r#"..."#, br#"..."#, cr#"..."#
    const isRawPrefix =
      (ch === 'r' && (next === '"' || next === '#')) ||
      ((ch === 'b' || ch === 'c') && next === 'r' && (src[i + 2] === '"' || src[i + 2] === '#'))
    if (isRawPrefix && (i === 0 || !isIdentPart(src.charCodeAt(i - 1)))) {
      const start = i
      let j = ch === 'r' ? i + 1 : i + 2
      let hashes = 0
      while (j < n && src[j] === '#') {
        hashes += 1
        j += 1
      }
      if (src[j] === '"') {
        const innerStart = j + 1
        j += 1
        while (j < n) {
          if (src[j] === '"') {
            let match = true
            for (let h = 0; h < hashes; h += 1) {
              if (src[j + 1 + h] !== '#') {
                match = false
                break
              }
            }
            if (match) {
              const innerEnd = j
              j += 1 + hashes
              stringRanges.push({ start, end: j, innerStart, innerEnd })
              i = j
              break
            }
          }
          j += 1
        }
        if (i !== j) {
          stringRanges.push({ start, end: n, innerStart, innerEnd: n })
          i = n
        }
        continue
      }
    }

    // Byte/C string: b"...", c"..."
    if (
      (ch === 'b' || ch === 'c') &&
      next === '"' &&
      (i === 0 || !isIdentPart(src.charCodeAt(i - 1)))
    ) {
      const start = i
      const innerStart = i + 2
      i += 2
      while (i < n) {
        if (src[i] === '\\') {
          i += 2
        } else if (src[i] === '"') {
          const innerEnd = i
          i += 1
          stringRanges.push({ start, end: i, innerStart, innerEnd })
          break
        } else {
          i += 1
        }
      }
      continue
    }

    // Normal string: "..."
    if (ch === '"') {
      const start = i
      const innerStart = i + 1
      i += 1
      while (i < n) {
        if (src[i] === '\\') {
          i += 2
        } else if (src[i] === '"') {
          const innerEnd = i
          i += 1
          stringRanges.push({ start, end: i, innerStart, innerEnd })
          break
        } else {
          i += 1
        }
      }
      continue
    }

    // Byte char literal: b'x' or b'\''
    if (ch === 'b' && next === "'" && (i === 0 || !isIdentPart(src.charCodeAt(i - 1)))) {
      const charEnd = matchRustCharLiteral(src, i + 1)
      if (charEnd !== -1) {
        stringRanges.push({ start: i, end: charEnd, innerStart: i + 2, innerEnd: charEnd - 1 })
        i = charEnd
        continue
      }
    }

    // Char literal vs lifetime: 'a' / '\n' / '\'' vs 'a
    if (ch === "'") {
      const charEnd = matchRustCharLiteral(src, i)
      if (charEnd !== -1) {
        stringRanges.push({ start: i, end: charEnd, innerStart: i + 1, innerEnd: charEnd - 1 })
        i = charEnd
        continue
      }
    }

    i += 1
  }

  const noComments = noCommentsChars.join('')

  // Build lookup of string/char intervals for fast skipping during #[cfg(test)] removal
  const stringStartMap = new Map()
  for (const r of stringRanges) {
    stringStartMap.set(r.start, r)
  }

  const prodWithStringsChars = Array.from(noCommentsChars)
  stripCfgTestItems(noComments, stringStartMap, prodWithStringsChars)
  const prodWithStrings = prodWithStringsChars.join('')

  const prodNoStringsChars = Array.from(prodWithStringsChars)
  for (const r of stringRanges) {
    for (let k = r.innerStart; k < r.innerEnd; k += 1) {
      if (prodNoStringsChars[k] !== '\n') prodNoStringsChars[k] = ' '
    }
  }
  const prodNoStrings = prodNoStringsChars.join('')

  return {
    noComments,
    prodWithStrings,
    prodNoStrings,
    stringStartMap,
  }
}

function matchRustCharLiteral(src, pos) {
  const n = src.length
  if (src[pos] !== "'") return -1
  if (pos + 2 >= n) return -1
  if (src[pos + 1] === '\\') {
    let j = pos + 2
    if (j >= n) return -1
    if (src[j] === 'x') {
      j += 3
    } else if (src[j] === 'u' && src[j + 1] === '{') {
      j += 2
      while (j < n && src[j] !== '}' && src[j] !== '\n') j += 1
      if (src[j] === '}') j += 1
    } else {
      j += 1
    }
    if (j < n && src[j] === "'") return j + 1
    return -1
  }
  if (src[pos + 1] !== "'" && src[pos + 1] !== '\n' && src[pos + 2] === "'") {
    return pos + 3
  }
  return -1
}

function isCfgTestAttrContent(inner) {
  const compact = inner.replace(/\s+/g, '')
  if (!compact.startsWith('cfg(') || !compact.endsWith(')')) return false
  const body = compact.slice(4, -1)
  if (body === 'test') return true
  if (body.startsWith('all(') && /(?:^|[(,])test(?:[,)]|$)/.test(body)) {
    // Reject cfg(all(not(test), ...))
    if (/not\(test\)/.test(body)) return false
    return true
  }
  return false
}

function consumeBalancedBracket(src, openIdx, openChar, closeChar, stringStartMap) {
  const n = src.length
  let i = openIdx
  let depth = 0
  while (i < n) {
    const sr = stringStartMap.get(i)
    if (sr) {
      i = sr.end
      continue
    }
    if (src[i] === openChar) {
      depth += 1
    } else if (src[i] === closeChar) {
      depth -= 1
      if (depth === 0) return i + 1
    }
    i += 1
  }
  return n
}

function stripCfgTestItems(noComments, stringStartMap, outChars) {
  const n = noComments.length
  let i = 0
  while (i < n) {
    const sr = stringStartMap.get(i)
    if (sr) {
      i = sr.end
      continue
    }
    if (noComments[i] === '#' && noComments[i + 1] === '[') {
      const attrStart = i
      const attrEnd = consumeBalancedBracket(noComments, i + 1, '[', ']', stringStartMap)
      const attrInner = noComments.slice(i + 2, attrEnd - 1)
      if (isCfgTestAttrContent(attrInner)) {
        // Consume any subsequent stacked attributes #[...]
        let cur = attrEnd
        while (cur < n) {
          while (cur < n && /\s/.test(noComments[cur])) cur += 1
          if (noComments[cur] === '#' && noComments[cur + 1] === '[') {
            cur = consumeBalancedBracket(noComments, cur + 1, '[', ']', stringStartMap)
          } else {
            break
          }
        }
        // Consume attached item up to top-level ';' or matching '{ ... }'
        let paren = 0
        let bracket = 0
        let brace = 0
        let sawAssignBeforeBrace = false
        while (cur < n) {
          const innerSr = stringStartMap.get(cur)
          if (innerSr) {
            cur = innerSr.end
            continue
          }
          const c = noComments[cur]
          if (c === '(') {
            paren += 1
          } else if (c === ')') {
            paren = Math.max(0, paren - 1)
          } else if (c === '[') {
            bracket += 1
          } else if (c === ']') {
            bracket = Math.max(0, bracket - 1)
          } else if (c === '=' && paren === 0 && bracket === 0 && brace === 0) {
            if (noComments[cur + 1] !== '=' && noComments[cur + 1] !== '>') {
              sawAssignBeforeBrace = true
            }
          } else if (c === '{') {
            brace += 1
          } else if (c === '}') {
            if (brace > 0) {
              brace -= 1
              if (brace === 0 && paren === 0 && bracket === 0 && !sawAssignBeforeBrace) {
                cur += 1
                break
              }
            } else {
              // Unmatched outer '}' — do not swallow enclosing block
              break
            }
          } else if (c === ';' && paren === 0 && bracket === 0 && brace === 0) {
            cur += 1
            break
          }
          cur += 1
        }
        for (let k = attrStart; k < cur; k += 1) {
          if (outChars[k] !== '\n') outChars[k] = ' '
        }
        i = cur
        continue
      }
      i = attrEnd
      continue
    }
    i += 1
  }
}

// ---------------------------------------------------------------------------
// Rust Module Graph Builder (for R02 Part B + testOnly classification)
// ---------------------------------------------------------------------------

function extractCargoLibBinPaths(cargoTomlPath) {
  const paths = []
  if (!fs.existsSync(cargoTomlPath)) return paths
  const raw = fs.readFileSync(cargoTomlPath, 'utf8')
  const lines = raw.split(/\r?\n/)
  let section = ''
  for (const rawLine of lines) {
    const line = stripTomlComment(rawLine).trim()
    if (!line) continue
    const secMatch = line.match(/^(\[\[?[^\]]+\]\]?)$/)
    if (secMatch) {
      section = secMatch[1].replace(/\s+/g, '')
      continue
    }
    if (section === '[lib]' || section === '[[bin]]') {
      const m = line.match(/^path\s*=\s*["']([^"']+)["']/)
      if (m) paths.push(m[1])
    }
  }
  return paths
}

function parseRustModDecls(src, analysis) {
  const { noComments, stringStartMap } = analysis
  const n = noComments.length
  const decls = []
  const includes = []

  // Simple recursive descent over braces tracking inline `mod name { ... }` and attributes
  let i = 0
  const pendingAttrs = []
  const inlineStack = [] // { name, isTest, braceDepth }
  let braceDepth = 0

  while (i < n) {
    const sr = stringStartMap.get(i)
    if (sr) {
      i = sr.end
      continue
    }
    const ch = noComments[i]

    if (/\s/.test(ch)) {
      i += 1
      continue
    }

    if (ch === '#' && noComments[i + 1] === '[') {
      const end = consumeBalancedBracket(noComments, i + 1, '[', ']', stringStartMap)
      pendingAttrs.push(noComments.slice(i + 2, end - 1))
      i = end
      continue
    }

    if (ch === '#' && noComments[i + 1] === '!' && noComments[i + 2] === '[') {
      const end = consumeBalancedBracket(noComments, i + 2, '[', ']', stringStartMap)
      i = end
      continue
    }

    if (ch === '{') {
      braceDepth += 1
      pendingAttrs.length = 0
      i += 1
      continue
    }

    if (ch === '}') {
      while (inlineStack.length > 0 && inlineStack[inlineStack.length - 1].braceDepth === braceDepth) {
        inlineStack.pop()
      }
      braceDepth = Math.max(0, braceDepth - 1)
      pendingAttrs.length = 0
      i += 1
      continue
    }

    if (ch === ';') {
      pendingAttrs.length = 0
      i += 1
      continue
    }

    if (isIdentStart(noComments.charCodeAt(i))) {
      const start = i
      while (i < n && isIdentPart(noComments.charCodeAt(i))) i += 1
      const word = noComments.slice(start, i)

      // Visibility qualifiers keep pendingAttrs intact
      if (word === 'pub') {
        let j = i
        while (j < n && /\s/.test(noComments[j])) j += 1
        if (noComments[j] === '(') {
          i = consumeBalancedBracket(noComments, j, '(', ')', stringStartMap)
        }
        continue
      }
      if (word === 'unsafe') {
        continue
      }

      if (word === 'include' && noComments[i] === '!') {
        let j = i + 1
        while (j < n && /\s/.test(noComments[j])) j += 1
        if (noComments[j] === '(') {
          const end = consumeBalancedBracket(noComments, j, '(', ')', stringStartMap)
          const inside = noComments.slice(j + 1, end - 1).trim()
          const sm = inside.match(/^["']([^"']+)["']$/)
          if (sm) {
            includes.push({
              rel: sm[1],
              isTest:
                inlineStack.some((s) => s.isTest) ||
                pendingAttrs.some((a) => isCfgTestAttrContent(a)),
            })
          }
          i = end
          pendingAttrs.length = 0
          continue
        }
      }

      if (word === 'mod') {
        let j = i
        while (j < n && /\s/.test(noComments[j])) j += 1
        // Handle r#ident
        if (noComments[j] === 'r' && noComments[j + 1] === '#') j += 2
        const nameStart = j
        while (j < n && isIdentPart(noComments.charCodeAt(j))) j += 1
        const modName = noComments.slice(nameStart, j)
        while (j < n && /\s/.test(noComments[j])) j += 1

        if (modName) {
          const isTestAttr = pendingAttrs.some((a) => isCfgTestAttrContent(a))
          let pathAttr = null
          for (const attr of pendingAttrs) {
            const pm = attr.match(/^path\s*=\s*"([^"]+)"$/)
            if (pm) pathAttr = pm[1]
          }
          const inheritedTest = inlineStack.some((s) => s.isTest) || isTestAttr

          if (noComments[j] === ';') {
            decls.push({
              name: modName,
              pathAttr,
              isTest: inheritedTest,
              inlinePrefix: inlineStack.map((s) => s.name),
            })
            pendingAttrs.length = 0
            i = j + 1
            continue
          }
          if (noComments[j] === '{') {
            braceDepth += 1
            inlineStack.push({ name: modName, isTest: inheritedTest, braceDepth })
            pendingAttrs.length = 0
            i = j + 1
            continue
          }
        }
      }

      // Any other keyword/identifier resets pending attributes only if not followed by mod
      pendingAttrs.length = 0
      continue
    }

    i += 1
  }

  return { decls, includes }
}

function buildCrateModuleGraph(root, rustCache) {
  const cratesDir = path.join(root, 'crates')
  const reachable = new Set()
  const prodReachable = new Set()
  const allCrateSrcFiles = []

  if (!fs.existsSync(cratesDir)) {
    return { reachable, prodReachable, testOnlyFiles: new Set(), allCrateSrcFiles }
  }

  const crateEntries = fs
    .readdirSync(cratesDir, { withFileTypes: true })
    .filter((d) => d.isDirectory())
    .sort((a, b) => a.name.localeCompare(b.name))

  for (const entry of crateEntries) {
    const crateDir = path.join(cratesDir, entry.name)
    const srcDir = path.join(crateDir, 'src')
    if (!fs.existsSync(srcDir)) continue

    const crateFiles = walkFiles(srcDir, (_, name) => name.endsWith('.rs'))
    for (const f of crateFiles) allCrateSrcFiles.push(f)

    const rootSet = new Set()
    const defaultRoots = [path.join(srcDir, 'lib.rs'), path.join(srcDir, 'main.rs')]
    for (const r of defaultRoots) {
      if (fs.existsSync(r)) rootSet.add(path.resolve(r))
    }
    const binDir = path.join(srcDir, 'bin')
    if (fs.existsSync(binDir)) {
      for (const b of fs.readdirSync(binDir, { withFileTypes: true })) {
        if (b.isFile() && b.name.endsWith('.rs')) {
          rootSet.add(path.resolve(binDir, b.name))
        } else if (b.isDirectory()) {
          const mainBin = path.join(binDir, b.name, 'main.rs')
          if (fs.existsSync(mainBin)) rootSet.add(path.resolve(mainBin))
        }
      }
    }
    for (const customRel of extractCargoLibBinPaths(path.join(crateDir, 'Cargo.toml'))) {
      const resolved = path.resolve(crateDir, customRel)
      if (fs.existsSync(resolved)) rootSet.add(resolved)
    }

    const queue = []
    for (const r of rootSet) {
      reachable.add(r)
      prodReachable.add(r)
      queue.push({ file: r, isTest: false, isRoot: true })
    }

    const visitedProd = new Set(rootSet)
    const visitedAny = new Set(rootSet)

    // Integration test roots under crates/<crate>/tests/ can include `#[path = "../src/..."]`
    // helper modules; traverse them with `isTest: true` so declared test helpers are reachable
    // and classified as test-only (never false-positive orphans or prod leaks).
    const testsDir = path.join(crateDir, 'tests')
    if (fs.existsSync(testsDir)) {
      for (const t of fs.readdirSync(testsDir, { withFileTypes: true })) {
        let testRoot = null
        if (t.isFile() && t.name.endsWith('.rs')) {
          testRoot = path.resolve(testsDir, t.name)
        } else if (t.isDirectory()) {
          const mainTest = path.join(testsDir, t.name, 'main.rs')
          if (fs.existsSync(mainTest)) testRoot = path.resolve(mainTest)
        }
        if (testRoot && !visitedAny.has(testRoot)) {
          visitedAny.add(testRoot)
          queue.push({ file: testRoot, isTest: true, isRoot: true })
        }
      }
    }

    while (queue.length > 0) {
      const { file, isTest, isRoot } = queue.shift()
      const cached = getRustAnalysis(file, rustCache)
      const { decls, includes } = parseRustModDecls(cached.raw, cached.analysis)

      const dir = path.dirname(file)
      const base = path.basename(file)
      const isDirRoot = isRoot || base === 'mod.rs' || base === 'lib.rs' || base === 'main.rs'
      const stem = base.replace(/\.rs$/, '')

      const enqueueTarget = (targetPath, edgeIsTest) => {
        const resolved = path.resolve(targetPath)
        if (!fs.existsSync(resolved) || !fs.statSync(resolved).isFile()) return false
        const nextIsTest = isTest || edgeIsTest
        reachable.add(resolved)
        if (!nextIsTest) {
          prodReachable.add(resolved)
          if (!visitedProd.has(resolved)) {
            visitedProd.add(resolved)
            visitedAny.add(resolved)
            queue.push({ file: resolved, isTest: false, isRoot: false })
          }
        } else if (!visitedAny.has(resolved)) {
          visitedAny.add(resolved)
          queue.push({ file: resolved, isTest: true, isRoot: false })
        }
        return true
      }

      for (const inc of includes) {
        enqueueTarget(path.resolve(dir, inc.rel), inc.isTest)
      }

      for (const decl of decls) {
        const baseDir = isDirRoot
          ? path.join(dir, ...decl.inlinePrefix)
          : path.join(dir, stem, ...decl.inlinePrefix)

        if (decl.pathAttr) {
          const cand1 = path.resolve(dir, ...decl.inlinePrefix, decl.pathAttr)
          const cand2 = path.resolve(baseDir, decl.pathAttr)
          if (!enqueueTarget(cand1, decl.isTest)) {
            enqueueTarget(cand2, decl.isTest)
          }
        } else {
          const cand1 = path.join(baseDir, `${decl.name}.rs`)
          const cand2 = path.join(baseDir, decl.name, 'mod.rs')
          if (!enqueueTarget(cand1, decl.isTest)) {
            enqueueTarget(cand2, decl.isTest)
          }
        }
      }
    }
  }

  const testOnlyFiles = new Set()
  for (const f of reachable) {
    if (!prodReachable.has(f)) testOnlyFiles.add(f)
  }

  return { reachable, prodReachable, testOnlyFiles, allCrateSrcFiles }
}

function getRustAnalysis(absFile, cache) {
  let entry = cache.get(absFile)
  if (!entry) {
    const raw = fs.readFileSync(absFile, 'utf8')
    entry = { raw, analysis: analyzeRustSource(raw) }
    cache.set(absFile, entry)
  }
  return entry
}

// ---------------------------------------------------------------------------
// TOML Lightweight Parser (Comments-Aware, Zero External Deps)
// ---------------------------------------------------------------------------

function stripTomlComment(line) {
  let inSingle = false
  let inDouble = false
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i]
    if (ch === '\\' && inDouble) {
      i += 1
      continue
    }
    if (ch === "'" && !inDouble) {
      inSingle = !inSingle
    } else if (ch === '"' && !inSingle) {
      inDouble = !inDouble
    } else if (ch === '#' && !inSingle && !inDouble) {
      return line.slice(0, i)
    }
  }
  return line
}

function depKindFromSectionName(name) {
  if (name === 'dev-dependencies') return 'dev'
  if (name === 'build-dependencies') return 'build'
  return 'normal'
}

function unquoteTomlKey(rawKey) {
  const trimmed = rawKey.trim()
  if (
    (trimmed.startsWith('"') && trimmed.endsWith('"')) ||
    (trimmed.startsWith("'") && trimmed.endsWith("'"))
  ) {
    return trimmed.slice(1, -1)
  }
  return trimmed
}

function parseCargoTomlLite(tomlPath) {
  const raw = fs.readFileSync(tomlPath, 'utf8')
  const lines = raw.split(/\r?\n/)
  const info = {
    packageName: null,
    lintsWorkspace: false,
    workspaceMembers: [],
    deps: [], // { alias, name, kind: 'normal'|'dev'|'build', path: string|null, line: number, section: string }
  }
  const depMap = new Map()
  const getOrCreateDep = (sectionBase, alias, kind, line, sectionLabel) => {
    const key = `${sectionBase}::${alias}`
    let entry = depMap.get(key)
    if (!entry) {
      entry = {
        alias,
        name: alias,
        kind,
        path: null,
        line,
        section: sectionLabel,
      }
      depMap.set(key, entry)
      info.deps.push(entry)
    }
    return entry
  }

  let section = ''
  let inMembersArray = false

  const subDepSecRe =
    /^((?:target\.(?:'[^']*'|"[^"]*"|[^.]+)\.)?(dependencies|dev-dependencies|build-dependencies))\.(?:"([^"]+)"|'([^']+)'|([A-Za-z0-9_-]+))$/
  const depSecRe =
    /^(?:target\.(?:'[^']*'|"[^"]*"|[^.]+)\.)?(dependencies|dev-dependencies|build-dependencies)$/

  for (let idx = 0; idx < lines.length; idx += 1) {
    const lineNo = idx + 1
    const clean = stripTomlComment(lines[idx]).trim()
    if (!clean) continue

    if (inMembersArray) {
      for (const m of clean.matchAll(/["']([^"']+)["']/g)) {
        info.workspaceMembers.push(m[1])
      }
      if (clean.includes(']')) inMembersArray = false
      continue
    }

    const secMatch = clean.match(/^\[([^\]]+)\]$/)
    if (secMatch && !clean.startsWith('[[')) {
      section = secMatch[1].trim()
      // Handle subtable form like [dependencies.reqwest] or [target.'cfg(...)'.dependencies.http_alias]
      const subDep = section.match(subDepSecRe)
      if (subDep) {
        const sectionBase = subDep[1]
        const kind = depKindFromSectionName(subDep[2])
        const alias = subDep[3] ?? subDep[4] ?? subDep[5]
        getOrCreateDep(sectionBase, alias, kind, lineNo, section)
      }
      continue
    }
    if (clean.startsWith('[[')) {
      section = clean
      continue
    }

    if (section === 'package') {
      const nm = clean.match(/^name\s*=\s*["']([^"']+)["']/)
      if (nm) info.packageName = nm[1]
      continue
    }

    if (section === 'lints') {
      if (/^workspace\s*=\s*true\b/.test(clean)) info.lintsWorkspace = true
      continue
    }

    if (section === 'workspace') {
      if (/^members\s*=\s*\[/.test(clean)) {
        for (const m of clean.matchAll(/["']([^"']+)["']/g)) {
          info.workspaceMembers.push(m[1])
        }
        if (!clean.includes(']')) inMembersArray = true
      }
      continue
    }

    // Subtable body for [dependencies.<alias>]: capture both `path = "..."` and `package = "..."`
    const subDepSec = section.match(subDepSecRe)
    if (subDepSec) {
      const sectionBase = subDepSec[1]
      const kind = depKindFromSectionName(subDepSec[2])
      const alias = subDepSec[3] ?? subDepSec[4] ?? subDepSec[5]
      const entry = getOrCreateDep(sectionBase, alias, kind, lineNo, section)
      const pkgMatch = clean.match(/^package\s*=\s*["']([^"']+)["']/)
      if (pkgMatch) {
        entry.name = pkgMatch[1]
        entry.line = lineNo
      }
      const pm = clean.match(/^path\s*=\s*["']([^"']+)["']/)
      if (pm) {
        entry.path = pm[1]
        entry.line = lineNo
      }
      continue
    }

    const depSec = section.match(depSecRe)
    if (depSec) {
      const kind = depKindFromSectionName(depSec[1])
      // 1. Dotted key syntax: `<alias>.<field> = <val>` (e.g., `reqwest.workspace = true`,
      //    `http_alias.package = "reqwest"`, `hex-daemon.path = "../hex-daemon"`).
      const dottedKv = clean.match(
        /^("(?:[^"]+)"|'(?:[^']+)'|[A-Za-z0-9_-]+)\s*\.\s*([A-Za-z0-9_.-]+)\s*=\s*(.+)$/,
      )
      if (dottedKv) {
        const alias = unquoteTomlKey(dottedKv[1])
        const field = dottedKv[2].trim()
        const rhs = dottedKv[3].trim()
        const entry = getOrCreateDep(section, alias, kind, lineNo, section)
        if (field === 'package') {
          const sm = rhs.match(/^["']([^"']+)["']/)
          if (sm) {
            entry.name = sm[1]
            entry.line = lineNo
          }
        } else if (field === 'path') {
          const sm = rhs.match(/^["']([^"']+)["']/)
          if (sm) {
            entry.path = sm[1]
            entry.line = lineNo
          }
        }
        continue
      }

      // 2. Standard / inline-table syntax: `<alias> = "..."` or `<alias> = { ... }`
      const kv = clean.match(/^("(?:[^"]+)"|'(?:[^']+)'|[A-Za-z0-9_-]+)\s*=\s*(.+)$/)
      if (kv) {
        const alias = unquoteTomlKey(kv[1])
        const rhs = kv[2]
        const entry = getOrCreateDep(section, alias, kind, lineNo, section)
        const pkgAlias = rhs.match(/\bpackage\s*=\s*["']([^"']+)["']/)
        const pathMatch = rhs.match(/\bpath\s*=\s*["']([^"']+)["']/)
        if (pkgAlias) {
          entry.name = pkgAlias[1]
          entry.line = lineNo
        }
        if (pathMatch) {
          entry.path = pathMatch[1]
          entry.line = lineNo
        }
      }
    }
  }

  return info
}

// ---------------------------------------------------------------------------
// Rule Implementations (R01 - R11)
// ---------------------------------------------------------------------------

// R01: 0 Unused Frontend Dependencies
function runR01(ctx) {
  const violations = []
  const pkgPath = path.join(ctx.root, 'ui/package.json')
  const uiSrcDir = path.join(ctx.root, 'ui/src')
  if (!fs.existsSync(pkgPath) || !fs.existsSync(uiSrcDir)) return violations

  const rawPkg = fs.readFileSync(pkgPath, 'utf8')
  const pkg = JSON.parse(rawPkg)
  const deps = Object.keys(pkg.dependencies ?? {})
  if (deps.length === 0) return violations

  const files = walkFiles(uiSrcDir, (_, name) =>
    /\.(?:ts|tsx|js|jsx|mjs|cjs|css|scss)$/.test(name),
  )

  const referenced = new Set()
  const addSpecifier = (spec) => {
    if (
      !spec ||
      spec.startsWith('.') ||
      spec.startsWith('/') ||
      spec.startsWith('@/') ||
      spec.startsWith('~/') ||
      spec.startsWith('#') ||
      spec.startsWith('node:')
    ) {
      return
    }
    const parts = spec.split('/')
    const pkgName = spec.startsWith('@') ? parts.slice(0, 2).join('/') : parts[0]
    referenced.add(pkgName)
  }

  const fromRe = /\b(?:import|export)\s+(?:type\s+)?[^;'"]*?\bfrom\s*['"]([^'"]+)['"]/g
  const sideEffectImportRe = /(?:^|[;\n])\s*import\s+['"]([^'"]+)['"]/g
  const dynamicImportRe = /\bimport\s*\(\s*['"]([^'"]+)['"]\s*\)/g
  const requireRe = /\brequire\s*\(\s*['"]([^'"]+)['"]\s*\)/g
  const cssImportRe = /@import\s+(?:url\(\s*)?['"]([^'"]+)['"]/g

  for (const file of files) {
    const raw = fs.readFileSync(file, 'utf8')
    const stripped = stripJsComments(raw)
    const isCss = /\.(?:css|scss)$/.test(file)

    if (isCss) {
      for (const m of stripped.matchAll(cssImportRe)) addSpecifier(m[1])
    } else {
      for (const m of stripped.matchAll(fromRe)) addSpecifier(m[1])
      for (const m of stripped.matchAll(sideEffectImportRe)) addSpecifier(m[1])
      for (const m of stripped.matchAll(dynamicImportRe)) addSpecifier(m[1])
      for (const m of stripped.matchAll(requireRe)) addSpecifier(m[1])
    }
  }

  // Locate exact lines of dependency keys inside the "dependencies" block
  const pkgLines = rawPkg.split(/\r?\n/)
  let inDepsBlock = false
  let braceDepth = 0
  const depLineMap = new Map()
  for (let idx = 0; idx < pkgLines.length; idx += 1) {
    const line = pkgLines[idx]
    if (!inDepsBlock) {
      if (/"dependencies"\s*:\s*\{/.test(line)) {
        inDepsBlock = true
        braceDepth = 1
      }
      continue
    }
    for (const ch of line) {
      if (ch === '{') braceDepth += 1
      else if (ch === '}') braceDepth -= 1
    }
    const km = line.match(/^\s*"([^"]+)"\s*:/)
    if (km && !depLineMap.has(km[1])) {
      depLineMap.set(km[1], idx + 1)
    }
    if (braceDepth <= 0) break
  }

  for (const dep of deps) {
    if (!referenced.has(dep)) {
      const line = depLineMap.get(dep) ?? 1
      violations.push({
        ruleId: 'R01',
        file: 'ui/package.json',
        line,
        message: `Unused frontend dependency "${dep}" has 0 imports in ui/src/**`,
        snippet: getLineSnippet(rawPkg, line),
      })
    }
  }

  return violations
}

// R02: 0 Unwired Production Assembly Points & 0 Orphan .rs Files
function runR02(ctx) {
  const violations = []
  const { reachable, testOnlyFiles, allCrateSrcFiles } = ctx.moduleGraph

  // Part A: Production HostServices::with_* wiring (specifically required prod hooks like with_github)
  const daemonSrcDir = path.join(ctx.root, 'crates/hex-daemon/src')
  if (fs.existsSync(daemonSrcDir)) {
    const daemonFiles = walkFiles(daemonSrcDir, (_, name) => name.endsWith('.rs'))
    const hookDefs = new Map() // hookName -> { file, line, snippet }
    const prodHookCalls = new Set()
    const testHookRefs = new Map() // hookName -> { file, line, snippet }

    for (const absFile of daemonFiles) {
      const rel = relPath(ctx.root, absFile)
      const isTestFile = testOnlyFiles.has(absFile) || isRustTestPath(rel)
      const { raw, analysis } = getRustAnalysis(absFile, ctx.rustCache)

      if (!isTestFile) {
        // Detect `impl HostServices { ... pub fn with_* ... }`
        const implRe = /\bimpl\s+HostServices\s*\{/g
        for (const m of analysis.prodWithStrings.matchAll(implRe)) {
          const openBrace = m.index + m[0].length - 1
          const closeEnd = consumeBalancedBracket(
            analysis.prodWithStrings,
            openBrace,
            '{',
            '}',
            analysis.stringStartMap,
          )
          const body = analysis.prodWithStrings.slice(openBrace, closeEnd)
          for (const fnMatch of body.matchAll(/\bpub\s+fn\s+(with_[a-zA-Z0-9_]+)\s*\(/g)) {
            const name = fnMatch[1]
            const absOffset = openBrace + fnMatch.index
            const line = lineNumberAt(raw, absOffset)
            if (!hookDefs.has(name)) {
              hookDefs.set(name, { file: rel, line, snippet: getLineSnippet(raw, line) })
            }
          }
        }

        // Detect production calls `.with_*( ` or `HostServices::with_*(`
        for (const callMatch of analysis.prodNoStrings.matchAll(
          /(?:\.|HostServices\s*::\s*)(with_[a-zA-Z0-9_]+)\s*\(/g,
        )) {
          prodHookCalls.add(callMatch[1])
        }
      }

      // Detect test-only references inside #[cfg(test)] or test submodules
      for (const hook of REQUIRED_PROD_HOST_HOOKS) {
        if (!testHookRefs.has(hook)) {
          const refRe = new RegExp(`(?:\\.|HostServices\\s*::\\s*)${hook}\\s*\\(`)
          const m = analysis.noComments.match(refRe)
          if (m) {
            const line = lineNumberAt(raw, m.index)
            testHookRefs.set(hook, { file: rel, line, snippet: getLineSnippet(raw, line) })
          }
        }
      }
    }

    for (const hook of REQUIRED_PROD_HOST_HOOKS) {
      if (prodHookCalls.has(hook)) continue
      const def = hookDefs.get(hook)
      if (def) {
        violations.push({
          ruleId: 'R02',
          file: def.file,
          line: def.line,
          message: `HostServices::${hook} is defined but has 0 non-test production call sites in crates/hex-daemon/src`,
          snippet: def.snippet,
        })
      } else if (testHookRefs.has(hook)) {
        const ref = testHookRefs.get(hook)
        violations.push({
          ruleId: 'R02',
          file: ref.file,
          line: ref.line,
          message: `HostServices::${hook} is only called in test code with 0 production wiring in crates/hex-daemon/src`,
          snippet: ref.snippet,
        })
      }
    }
  }

  const transport = 'crates/hex-daemon/src/transport/mod.rs'
  const file = path.join(ctx.root, transport)
  if (fs.existsSync(file)) {
    const { analysis } = getRustAnalysis(file, ctx.rustCache)
    if (!/if\s+host\.quota_source_factory\.is_none\(\)\s*\{\s*host\.quota_source_factory\s*=\s*Some\(\s*host\.default_production_quota_source_factory\(/.test(analysis.prodNoStrings)) {
      violations.push({ ruleId: 'R02', file: transport, line: 1,
        message: 'Production host must install default_production_quota_source_factory only when not injected' })
    }
  }

  // Part B: 0 Orphan Undeclared .rs Source Files under crates/*/src/
  for (const absFile of allCrateSrcFiles) {
    const resolved = path.resolve(absFile)
    if (!reachable.has(resolved)) {
      const rel = relPath(ctx.root, resolved)
      violations.push({
        ruleId: 'R02',
        file: rel,
        line: 1,
        message: `Orphan undeclared Rust source file "${rel}" is unreachable from its crate root`,
      })
    }
  }

  return violations
}

// R03: 0 Hardcoded Org Names / Vendor Names / Host Absolute Paths
function runR03(ctx) {
  const violations = []
  const { testOnlyFiles } = ctx.moduleGraph

  const scanLinesForPatterns = (rel, raw, stripped, opts) => {
    const lines = stripped.split(/\r?\n/)
    const isPathRedactor = PATH_REDACTOR_EXEMPT_FILES.has(rel)
    const isDemoTransport = isUiDemoTransportFile(rel)
    const isVoiceProviderExempt =
      VOICE_PROVIDER_EXEMPT_FILES.has(rel) || rel.startsWith('ui/src/i18n/locales/')

    for (let idx = 0; idx < lines.length; idx += 1) {
      const line = lines[idx]
      const lineNo = idx + 1

      if (/\bhexagon-org\b/i.test(line)) {
        violations.push({
          ruleId: 'R03',
          file: rel,
          line: lineNo,
          message: `Hardcoded organization identifier "${FORBIDDEN_BRAND_ORG}" in production code`,
          snippet: getLineSnippet(raw, lineNo),
        })
      }

      if (!isPathRedactor) {
        let unixHit = false
        for (const m of line.matchAll(/\/Users\/([^\s"'`)\]}]*)?/g)) {
          const rest = m[1] ?? ''
          if (isDemoTransport && /^(?:demo|dev)(?:\/|$)/.test(rest)) {
            continue
          }
          unixHit = true
          break
        }
        if (unixHit) {
          violations.push({
            ruleId: 'R03',
            file: rel,
            line: lineNo,
            message: 'Hardcoded macOS host absolute path "/Users/" in production code',
            snippet: getLineSnippet(raw, lineNo),
          })
        }

        if (/[A-Za-z]:\\{1,2}Users\\{1,2}/i.test(line)) {
          violations.push({
            ruleId: 'R03',
            file: rel,
            line: lineNo,
            message: 'Hardcoded Windows host absolute path "C:\\Users\\" in production code',
            snippet: getLineSnippet(raw, lineNo),
          })
        }
      }

      if (opts.checkCnVoiceVendor && !isVoiceProviderExempt && line.includes(FORBIDDEN_CN_VOICE_VENDOR)) {
        violations.push({
          ruleId: 'R03',
          file: rel,
          line: lineNo,
          message: `Hardcoded vendor name "${FORBIDDEN_CN_VOICE_VENDOR}" in general business UI`,
          snippet: getLineSnippet(raw, lineNo),
        })
      }
    }
  }

  // 1. Rust production files under crates/*/src/**/*.rs
  for (const absFile of ctx.moduleGraph.allCrateSrcFiles) {
    const resolved = path.resolve(absFile)
    const rel = relPath(ctx.root, resolved)
    if (testOnlyFiles.has(resolved) || isRustTestPath(rel)) continue
    const { raw, analysis } = getRustAnalysis(resolved, ctx.rustCache)
    scanLinesForPatterns(rel, raw, analysis.prodWithStrings, { checkCnVoiceVendor: false })
  }

  // 2. UI production files under ui/src/**
  const uiSrcDir = path.join(ctx.root, 'ui/src')
  if (fs.existsSync(uiSrcDir)) {
    const uiFiles = walkFiles(uiSrcDir, (_, name) => /\.(?:ts|tsx|js|jsx|css)$/.test(name))
    for (const absFile of uiFiles) {
      const rel = relPath(ctx.root, absFile)
      if (isUiTestFile(rel)) continue
      const raw = fs.readFileSync(absFile, 'utf8')
      const stripped = stripJsComments(raw)
      scanLinesForPatterns(rel, raw, stripped, { checkCnVoiceVendor: true })
    }
  }

  // 3. Packages production files under packages/*/src/**
  const packagesDir = path.join(ctx.root, 'packages')
  if (fs.existsSync(packagesDir)) {
    for (const entry of fs.readdirSync(packagesDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue
      const pkgSrc = path.join(packagesDir, entry.name, 'src')
      if (!fs.existsSync(pkgSrc)) continue
      const pkgFiles = walkFiles(pkgSrc, (_, name) => /\.(?:ts|tsx|js|jsx)$/.test(name))
      for (const absFile of pkgFiles) {
        const rel = relPath(ctx.root, absFile)
        if (isUiTestFile(rel)) continue
        const raw = fs.readFileSync(absFile, 'utf8')
        const stripped = stripJsComments(raw)
        scanLinesForPatterns(rel, raw, stripped, { checkCnVoiceVendor: false })
      }
    }
  }

  return violations
}

// R04: 0 Unconditional Read-Only Locks Outside ReadOnlyPlan
function tokenizeRustForR04(prodWithStrings, stringStartMap) {
  const tokens = []
  const n = prodWithStrings.length
  let i = 0
  let line = 1

  const advanceLine = (from, to) => {
    for (let k = from; k < to; k += 1) {
      if (prodWithStrings.charCodeAt(k) === 10) line += 1
    }
  }

  while (i < n) {
    const sr = stringStartMap.get(i)
    if (sr) {
      const startLine = line
      const rawVal = prodWithStrings.slice(sr.start, sr.end)
      const innerVal = prodWithStrings.slice(sr.innerStart, sr.innerEnd)
      tokens.push({
        type: 'string',
        raw: rawVal,
        value: innerVal,
        line: startLine,
      })
      advanceLine(sr.start, sr.end)
      i = sr.end
      continue
    }

    const ch = prodWithStrings[i]
    if (ch === '\n') {
      line += 1
      i += 1
      continue
    }
    if (/\s/.test(ch)) {
      i += 1
      continue
    }

    if (isIdentStart(prodWithStrings.charCodeAt(i))) {
      const start = i
      while (i < n && isIdentPart(prodWithStrings.charCodeAt(i))) i += 1
      tokens.push({
        type: 'ident',
        raw: prodWithStrings.slice(start, i),
        value: prodWithStrings.slice(start, i),
        line,
      })
      continue
    }

    // Two-char punctuation tokens of interest
    const two = prodWithStrings.slice(i, i + 2)
    if (two === '=>' || two === '==' || two === '!=' || two === '::' || two === '||' || two === '&&') {
      tokens.push({ type: 'punct', raw: two, value: two, line })
      i += 2
      continue
    }

    tokens.push({ type: 'punct', raw: ch, value: ch, line })
    i += 1
  }

  return tokens
}

const WRITE_PERMISSION_MODES = new Set(['AskBeforeEdit', 'WorkspaceAuto', 'FullAutonomy'])

function isPositiveReadOnlyPlanHeader(headerTokens) {
  const ropIndices = []
  for (let i = 0; i < headerTokens.length; i += 1) {
    const tok = headerTokens[i]
    if (tok.type === 'ident' && tok.value === 'ReadOnlyPlan') {
      ropIndices.push(i)
    }
    // Any branch/arm header mentioning a write permission mode or OR-combining patterns/conditions
    // (`|`, `||`) is NOT exclusively gated on ReadOnlyPlan and must fail closed.
    if (tok.type === 'ident' && WRITE_PERMISSION_MODES.has(tok.value)) {
      return false
    }
    if (tok.type === 'punct' && (tok.value === '|' || tok.value === '||')) {
      return false
    }
  }
  if (ropIndices.length === 0) return false

  // Reject negation like `!= SessionPermissionMode::ReadOnlyPlan` or `!matches!(..., ReadOnlyPlan)`
  // while permitting macro bangs such as `matches!(mode, SessionPermissionMode::ReadOnlyPlan)`.
  const NON_MACRO_PREFIXES = new Set(['if', 'while', 'return', 'else', 'in', 'match'])
  for (const idx of ropIndices) {
    let negated = false
    for (let j = Math.max(0, idx - 8); j < idx; j += 1) {
      const t = headerTokens[j].value
      if (t === '!=') {
        negated = true
        break
      }
      if (t === '!') {
        const prev = headerTokens[j - 1]
        const next = headerTokens[j + 1]
        const isMacroBang =
          prev &&
          prev.type === 'ident' &&
          !NON_MACRO_PREFIXES.has(prev.value) &&
          next &&
          next.type === 'punct' &&
          (next.value === '(' || next.value === '[' || next.value === '{')
        if (!isMacroBang) {
          negated = true
          break
        }
      }
    }
    if (!negated && idx + 1 < headerTokens.length && headerTokens[idx + 1].value === '!=') {
      negated = true
    }
    if (!negated) return true
  }
  return false
}

function annotateReadOnlyPlanScopes(tokens) {
  const scopeStack = [] // { kind: 'brace'|'arm', isReadOnlyPlan: boolean, paren: number, bracket: number }
  let headerTokens = []
  let parenDepth = 0
  let bracketDepth = 0

  const currentInRop = () =>
    scopeStack.length > 0 && scopeStack[scopeStack.length - 1].isReadOnlyPlan

  for (let i = 0; i < tokens.length; i += 1) {
    const tok = tokens[i]
    tok.inReadOnlyPlan = currentInRop()

    if (tok.type === 'punct' && tok.value === '(') {
      parenDepth += 1
      headerTokens.push(tok)
      continue
    }
    if (tok.type === 'punct' && tok.value === ')') {
      parenDepth = Math.max(0, parenDepth - 1)
      headerTokens.push(tok)
      continue
    }
    if (tok.type === 'punct' && tok.value === '[') {
      bracketDepth += 1
      headerTokens.push(tok)
      continue
    }
    if (tok.type === 'punct' && tok.value === ']') {
      bracketDepth = Math.max(0, bracketDepth - 1)
      headerTokens.push(tok)
      continue
    }

    if (tok.type === 'punct' && tok.value === '=>') {
      const nextTok = tokens[i + 1]
      const armIsRop = isPositiveReadOnlyPlanHeader(headerTokens)
      if (nextTok && nextTok.type === 'punct' && nextTok.value === '{') {
        headerTokens.push(tok)
      } else {
        scopeStack.push({
          kind: 'arm',
          isReadOnlyPlan: currentInRop() || armIsRop,
          paren: parenDepth,
          bracket: bracketDepth,
        })
        headerTokens = []
      }
      continue
    }

    if (tok.type === 'punct' && tok.value === '{') {
      let opensRop = false
      const arrowIdx = headerTokens.findIndex((t) => t.type === 'punct' && t.value === '=>')
      if (arrowIdx !== -1) {
        opensRop = isPositiveReadOnlyPlanHeader(headerTokens.slice(0, arrowIdx))
      } else {
        const hasIf = headerTokens.some((t) => t.type === 'ident' && t.value === 'if')
        if (hasIf) {
          opensRop = isPositiveReadOnlyPlanHeader(headerTokens)
        }
      }
      scopeStack.push({
        kind: 'brace',
        isReadOnlyPlan: currentInRop() || opensRop,
        paren: parenDepth,
        bracket: bracketDepth,
      })
      headerTokens = []
      continue
    }

    if (tok.type === 'punct' && tok.value === '}') {
      while (scopeStack.length > 0 && scopeStack[scopeStack.length - 1].kind === 'arm') {
        scopeStack.pop()
      }
      if (scopeStack.length > 0 && scopeStack[scopeStack.length - 1].kind === 'brace') {
        scopeStack.pop()
      }
      headerTokens = []
      continue
    }

    if (tok.type === 'punct' && tok.value === ',') {
      const top = scopeStack[scopeStack.length - 1]
      if (top && top.kind === 'arm' && parenDepth === top.paren && bracketDepth === top.bracket) {
        scopeStack.pop()
        headerTokens = []
        continue
      }
      if (parenDepth === 0 && bracketDepth === 0) {
        headerTokens = []
      } else {
        headerTokens.push(tok)
      }
      continue
    }

    if (tok.type === 'punct' && tok.value === ';') {
      headerTokens = []
      continue
    }

    headerTokens.push(tok)
  }
}

function findNextArgString(tokens, startIdx) {
  // Recognizes array/slice pairs (`"--tools", ""`) and chained calls (`.arg("--tools").arg("")`)
  let j = startIdx + 1
  const limit = Math.min(tokens.length, startIdx + 8)
  while (j < limit) {
    const t = tokens[j]
    if (t.type === 'string') return t
    if (
      (t.type === 'punct' && (t.value === ',' || t.value === ')' || t.value === '(' || t.value === '.')) ||
      (t.type === 'ident' && (t.value === 'arg' || t.value === 'args'))
    ) {
      j += 1
      continue
    }
    break
  }
  return null
}

function runR04(ctx) {
  const violations = []
  const { testOnlyFiles } = ctx.moduleGraph

  const targets = []
  const nativeFile = path.join(ctx.root, 'crates/hex-agent/src/live/native.rs')
  if (fs.existsSync(nativeFile)) targets.push(nativeFile)

  const nativeDir = path.join(ctx.root, 'crates/hex-agent/src/live/native')
  if (fs.existsSync(nativeDir)) {
    const entries = fs
      .readdirSync(nativeDir, { withFileTypes: true })
      .filter((e) => e.isFile() && e.name.endsWith('.rs'))
      .sort((a, b) => a.name.localeCompare(b.name))
    for (const e of entries) {
      targets.push(path.join(nativeDir, e.name))
    }
  }

  for (const absFile of targets) {
    const resolved = path.resolve(absFile)
    const rel = relPath(ctx.root, resolved)
    if (testOnlyFiles.has(resolved) || isRustTestPath(rel)) continue

    const { raw, analysis } = getRustAnalysis(resolved, ctx.rustCache)
    const tokens = tokenizeRustForR04(analysis.prodWithStrings, analysis.stringStartMap)
    annotateReadOnlyPlanScopes(tokens)

    const denyToolsDeclTokens = []
    const denyToolsUsageTokens = []

    for (let i = 0; i < tokens.length; i += 1) {
      const tok = tokens[i]

      // 1. `--tools ""`
      if (tok.type === 'string') {
        if (tok.value === '--tools') {
          const nextStr = findNextArgString(tokens, i)
          if (nextStr && nextStr.value === '' && !tok.inReadOnlyPlan) {
            violations.push({
              ruleId: 'R04',
              file: rel,
              line: tok.line,
              message: 'Unconditional `--tools ""` lock outside a `ReadOnlyPlan` branch',
              snippet: getLineSnippet(raw, tok.line),
            })
          }
        } else if (
          /(?:^|\s)--tools=(?:""|''|)(?:\s|$)|(?:^|\s)--tools\s+(?:""|'')/.test(tok.value) &&
          !tok.inReadOnlyPlan
        ) {
          violations.push({
            ruleId: 'R04',
            file: rel,
            line: tok.line,
            message: 'Unconditional `--tools ""` lock outside a `ReadOnlyPlan` branch',
            snippet: getLineSnippet(raw, tok.line),
          })
        }

        // 2. `--sandbox read-only`
        if (tok.value === '--sandbox') {
          const nextStr = findNextArgString(tokens, i)
          if (nextStr && nextStr.value === 'read-only' && !tok.inReadOnlyPlan) {
            violations.push({
              ruleId: 'R04',
              file: rel,
              line: tok.line,
              message: 'Unconditional `--sandbox read-only` lock outside a `ReadOnlyPlan` branch',
              snippet: getLineSnippet(raw, tok.line),
            })
          }
        } else if (
          /--sandbox(?:=|\s+)read-only\b/.test(tok.value) &&
          !tok.inReadOnlyPlan
        ) {
          violations.push({
            ruleId: 'R04',
            file: rel,
            line: tok.line,
            message: 'Unconditional `--sandbox read-only` lock outside a `ReadOnlyPlan` branch',
            snippet: getLineSnippet(raw, tok.line),
          })
        }
      }

      // 3. `DENY_TOOLS`
      if (tok.type === 'ident' && tok.value === 'DENY_TOOLS') {
        const prev = tokens[i - 1]
        if (prev && prev.type === 'ident' && (prev.value === 'const' || prev.value === 'static')) {
          denyToolsDeclTokens.push(tok)
        } else {
          denyToolsUsageTokens.push(tok)
        }
      }
    }

    if (denyToolsUsageTokens.length > 0) {
      for (const tok of denyToolsUsageTokens) {
        if (!tok.inReadOnlyPlan) {
          violations.push({
            ruleId: 'R04',
            file: rel,
            line: tok.line,
            message: 'Unconditional `DENY_TOOLS` lock outside a `ReadOnlyPlan` branch',
            snippet: getLineSnippet(raw, tok.line),
          })
        }
      }
    } else {
      for (const tok of denyToolsDeclTokens) {
        if (!tok.inReadOnlyPlan) {
          violations.push({
            ruleId: 'R04',
            file: rel,
            line: tok.line,
            message: 'Unconditional `DENY_TOOLS` lock outside a `ReadOnlyPlan` branch',
            snippet: getLineSnippet(raw, tok.line),
          })
        }
      }
    }
  }

  return violations
}

// R05: 0 .wasm Dependencies & Build Artifacts
function runR05(ctx) {
  const violations = []
  const pkgPath = path.join(ctx.root, 'ui/package.json')
  if (fs.existsSync(pkgPath)) {
    const rawPkg = fs.readFileSync(pkgPath, 'utf8')
    const pkg = JSON.parse(rawPkg)
    const pkgLines = rawPkg.split(/\r?\n/)
    const sections = ['dependencies', 'devDependencies', 'optionalDependencies']

    for (const sec of sections) {
      const entries = Object.keys(pkg[sec] ?? {})
      for (const name of entries) {
        if (WASM_PACKAGE_ALLOW_DENY.has(name) || /wasm/i.test(name)) {
          let line = 1
          const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
          const keyRe = new RegExp(`^\\s*"${escaped}"\\s*:`)
          for (let idx = 0; idx < pkgLines.length; idx += 1) {
            if (keyRe.test(pkgLines[idx])) {
              line = idx + 1
              break
            }
          }
          violations.push({
            ruleId: 'R05',
            file: 'ui/package.json',
            line,
            message: `Forbidden WebAssembly dependency "${name}" in ui/package.json (${sec})`,
            snippet: getLineSnippet(rawPkg, line),
          })
        }
      }
    }
  }

  // Production ui/src/** .wasm imports
  const uiSrcDir = path.join(ctx.root, 'ui/src')
  if (fs.existsSync(uiSrcDir)) {
    const uiFiles = walkFiles(uiSrcDir, (_, name) => /\.(?:ts|tsx|js|jsx|mjs|cjs)$/.test(name))
    const wasmImportRe =
      /(?:\bfrom\s+|(?:^|[;\n])\s*import\s+|\bimport\s*\(\s*|\brequire\s*\(\s*|\bnew\s+URL\s*\(\s*)['"]([^'"]+\.wasm(?:\?[^'"]*)?)['"]/gi
    for (const absFile of uiFiles) {
      const rel = relPath(ctx.root, absFile)
      if (isUiTestFile(rel)) continue
      const raw = fs.readFileSync(absFile, 'utf8')
      const stripped = stripJsComments(raw)
      for (const m of stripped.matchAll(wasmImportRe)) {
        const specOffset = m.index + m[0].lastIndexOf(m[1])
        const line = lineNumberAt(raw, specOffset)
        violations.push({
          ruleId: 'R05',
          file: rel,
          line,
          message: `Forbidden .wasm asset import "${m[1]}" in production UI source`,
          snippet: getLineSnippet(raw, line),
        })
      }
    }
  }

  // ui/dist/**/*.wasm artifacts
  const distDir = path.join(ctx.root, 'ui/dist')
  if (fs.existsSync(distDir)) {
    const wasmArtifacts = walkFiles(distDir, (_, name) => name.toLowerCase().endsWith('.wasm'))
    for (const absFile of wasmArtifacts) {
      const rel = relPath(ctx.root, absFile)
      violations.push({
        ruleId: 'R05',
        file: rel,
        line: 1,
        message: `Forbidden WebAssembly build artifact "${rel}" found in ui/dist`,
      })
    }
  }

  return violations
}

// R06: 142 OKLCH Token Conservation
function runR06(ctx) {
  const violations = []
  const scriptPath = path.join(ctx.root, 'ui/scripts/check-tokens.mjs')
  if (!fs.existsSync(scriptPath)) return violations

  const res = spawnSync(process.execPath, [scriptPath], {
    cwd: path.join(ctx.root, 'ui'),
    encoding: 'utf8',
    env: { ...process.env, TMPDIR: '/tmp' },
  })
  if (res.error || res.status !== 0) {
    const detail = (res.stderr || res.stdout || res.error?.message || `exit ${res.status}`)
      .trim()
      .split(/\r?\n/)
      .slice(0, 6)
      .join(' | ')
    violations.push({
      ruleId: 'R06',
      file: 'ui/scripts/check-tokens.mjs',
      line: 1,
      message: `OKLCH token/contrast check failed: ${detail}`,
    })
  }
  return violations
}

// R07: 7-Locale i18n Zero Missing Keys
function runR07(ctx) {
  const violations = []
  const scriptPath = path.join(ctx.root, 'ui/scripts/check-i18n.mjs')
  if (!fs.existsSync(scriptPath)) return violations

  const res = spawnSync(process.execPath, [scriptPath], {
    cwd: path.join(ctx.root, 'ui'),
    encoding: 'utf8',
    env: { ...process.env, TMPDIR: '/tmp' },
  })
  if (res.error || res.status !== 0) {
    const detail = (res.stderr || res.stdout || res.error?.message || `exit ${res.status}`)
      .trim()
      .split(/\r?\n/)
      .slice(0, 6)
      .join(' | ')
    violations.push({
      ruleId: 'R07',
      file: 'ui/scripts/check-i18n.mjs',
      line: 1,
      message: `i18n 7-locale parity check failed: ${detail}`,
    })
  }
  return violations
}

// R08: 8-Crate DAG & reqwest Boundary
function runR08(ctx) {
  const violations = []

  // Part A: hex-daemon Cargo.toml reqwest ban (across ALL dependency sections incl. dev-dependencies)
  const daemonTomlPath = path.join(ctx.root, 'crates/hex-daemon/Cargo.toml')
  if (fs.existsSync(daemonTomlPath)) {
    const raw = fs.readFileSync(daemonTomlPath, 'utf8')
    const parsed = parseCargoTomlLite(daemonTomlPath)
    for (const dep of parsed.deps) {
      if (dep.name === 'reqwest' || dep.alias === 'reqwest') {
        violations.push({
          ruleId: 'R08',
          file: 'crates/hex-daemon/Cargo.toml',
          line: dep.line,
          message: `Forbidden "reqwest" dependency in crates/hex-daemon/Cargo.toml [${dep.section}]`,
          snippet: getLineSnippet(raw, dep.line),
        })
      }
    }
  }

  // Part B: Pure static TOML 8-crate DAG verification (zero Cargo calls)
  const rootTomlPath = path.join(ctx.root, 'Cargo.toml')
  if (fs.existsSync(rootTomlPath)) {
    const rootToml = parseCargoTomlLite(rootTomlPath)
    if (rootToml.workspaceMembers.length > 0) {
      const pkgs = new Map()
      const dirToName = new Map()

      for (const memberRel of rootToml.workspaceMembers) {
        const memberDir = path.resolve(ctx.root, memberRel)
        const manifest = path.join(memberDir, 'Cargo.toml')
        if (!fs.existsSync(manifest)) {
          violations.push({
            ruleId: 'R08',
            file: 'Cargo.toml',
            line: 1,
            message: `Workspace member manifest missing: ${memberRel}/Cargo.toml`,
          })
          continue
        }
        const info = parseCargoTomlLite(manifest)
        if (!info.packageName) continue
        pkgs.set(info.packageName, { dir: memberDir, manifest, rel: relPath(ctx.root, manifest), info })
        dirToName.set(memberDir, info.packageName)
      }

      const expectedNames = Object.keys(WORKSPACE_DAG_EDGES)
      for (const name of expectedNames) {
        if (!pkgs.has(name)) {
          violations.push({
            ruleId: 'R08',
            file: 'Cargo.toml',
            line: 1,
            message: `Missing required workspace crate "${name}"`,
          })
        }
      }

      const graphAdj = new Map()
      for (const [name, pkg] of pkgs.entries()) {
        graphAdj.set(name, new Set())
        if (!(name in WORKSPACE_DAG_EDGES)) {
          violations.push({
            ruleId: 'R08',
            file: pkg.rel,
            line: 1,
            message: `Unclassified workspace crate "${name}" violates 8-crate DAG`,
          })
          continue
        }
        if (!pkg.info.lintsWorkspace) {
          violations.push({
            ruleId: 'R08',
            file: pkg.rel,
            line: 1,
            message: `Crate "${name}" missing [lints] workspace = true`,
          })
        }
        if (name === 'hex-core' && fs.existsSync(path.join(pkg.dir, 'build.rs'))) {
          violations.push({
            ruleId: 'R08',
            file: relPath(ctx.root, path.join(pkg.dir, 'build.rs')),
            line: 1,
            message: 'hex-core must not define a custom build.rs script',
          })
        }

        const allowedEdges = WORKSPACE_DAG_EDGES[name]
        for (const dep of pkg.info.deps) {
          if (dep.path) {
            const targetDir = path.resolve(pkg.dir, dep.path)
            const targetName = dirToName.get(targetDir)
            if (targetName !== dep.name || !allowedEdges.has(dep.name) || dep.kind !== 'normal') {
              violations.push({
                ruleId: 'R08',
                file: pkg.rel,
                line: dep.line,
                message: `Disallowed workspace edge ${name} -> ${dep.name} (${dep.kind})`,
              })
            } else {
              graphAdj.get(name).add(dep.name)
            }
          } else if (dep.name in WORKSPACE_DAG_EDGES) {
            violations.push({
              ruleId: 'R08',
              file: pkg.rel,
              line: dep.line,
              message: `Non-local dependency on workspace crate name "${dep.name}"`,
            })
          } else if (name === 'hex-core' && !(dep.kind === 'dev' && dep.name === 'proptest')) {
            violations.push({
              ruleId: 'R08',
              file: pkg.rel,
              line: dep.line,
              message: `Disallowed external dependency "${dep.name}" (${dep.kind}) in hex-core`,
            })
          } else if (STORAGE_CRATES.has(dep.name) && name !== 'hex-daemon') {
            violations.push({
              ruleId: 'R08',
              file: pkg.rel,
              line: dep.line,
              message: `Storage crate "${dep.name}" is only permitted in hex-daemon`,
            })
          }
        }
      }

      // Verify transitive closure of workspace edges
      for (const start of graphAdj.keys()) {
        const allowed = WORKSPACE_DAG_EDGES[start]
        if (!allowed) continue
        const seen = new Set()
        const stack = [...graphAdj.get(start)].map((t) => ({ node: t, chain: [start, t] }))
        while (stack.length > 0) {
          const { node, chain } = stack.pop()
          if (seen.has(node)) continue
          seen.add(node)
          if (!allowed.has(node)) {
            violations.push({
              ruleId: 'R08',
              file: pkgs.get(start)?.rel ?? 'Cargo.toml',
              line: 1,
              message: `Transitive workspace DAG violation: ${chain.join(' -> ')}`,
            })
          }
          for (const next of graphAdj.get(node) ?? []) {
            stack.push({ node: next, chain: [...chain, next] })
          }
        }
      }
    }
  }

  // Part C: Execute scripts/check-workspace-dag.py when it does not shell out to cargo
  // (or when --with-cargo-dag is explicitly requested).
  const dagScript = path.join(ctx.root, 'scripts/check-workspace-dag.py')
  if (fs.existsSync(dagScript)) {
    const dagSrc = fs.readFileSync(dagScript, 'utf8')
    const invokesCargo = /["']cargo["']/.test(dagSrc) && /\bsubprocess\b|\bos\.system\b/.test(dagSrc)
    if (!invokesCargo || ctx.opts.withCargoDag) {
      const res = spawnSync('python3', [dagScript], {
        cwd: ctx.root,
        encoding: 'utf8',
        env: { ...process.env, TMPDIR: '/tmp' },
      })
      if (res.error || res.status !== 0) {
        const detail = (res.stderr || res.stdout || res.error?.message || `exit ${res.status}`)
          .trim()
          .split(/\r?\n/)
          .slice(0, 6)
          .join(' | ')
        violations.push({
          ruleId: 'R08',
          file: 'scripts/check-workspace-dag.py',
          line: 1,
          message: `Workspace DAG script failed: ${detail}`,
        })
      }
    }
  }

  // Part D: Optional zero-Cargo Cargo.lock zero-diff gate (--forbid-cargo-lock-diff)
  if (ctx.opts.forbidCargoLockDiff) {
    const lockRes = spawnSync('git', ['status', '--porcelain', '--', 'Cargo.lock'], {
      cwd: ctx.root,
      encoding: 'utf8',
      env: { ...process.env, TMPDIR: '/tmp' },
    })
    if (lockRes.error || lockRes.status !== 0) {
      const detail = (lockRes.stderr || lockRes.stdout || lockRes.error?.message || `exit ${lockRes.status}`)
        .trim()
        .split(/\r?\n/)
        .slice(0, 3)
        .join(' | ')
      violations.push({
        ruleId: 'R08',
        file: 'Cargo.lock',
        line: 1,
        message: `Failed to verify Cargo.lock cleanliness (--forbid-cargo-lock-diff): ${detail}`,
      })
    } else if ((lockRes.stdout || '').trim().length > 0) {
      const statusSummary = lockRes.stdout.trim().split(/\r?\n/).join('; ')
      violations.push({
        ruleId: 'R08',
        file: 'Cargo.lock',
        line: 1,
        message: `Cargo.lock has disallowed modifications (--forbid-cargo-lock-diff): ${statusSummary}`,
      })
    }
  }

  return violations
}

// R09: D40 File Line Count Hard Caps
function runR09(ctx) {
  const violations = []
  const storeCap = ctx.opts.strictPostC ? 4400 : 4950
  const demoCap = ctx.opts.strictPostC ? 4200 : 4500

  const fixedCaps = [
    { rel: 'ui/src/store.ts', cap: storeCap },
    { rel: 'ui/src/transport/demoTransport.ts', cap: demoCap },
  ]

  for (const { rel, cap } of fixedCaps) {
    const abs = path.join(ctx.root, rel)
    if (!fs.existsSync(abs)) continue
    const lines = countLines(fs.readFileSync(abs, 'utf8'))
    if (lines > cap) {
      violations.push({
        ruleId: 'R09',
        file: rel,
        line: lines,
        message: `${rel} has ${lines} lines, exceeding cap of ${cap}${ctx.opts.strictPostC ? ' (--strict-post-c)' : ''}`,
      })
    }
  }

  // New ADE P0 Rust production modules: all ade_p0*.rs AND all 20 ADE_P0_NAMED_RUST_MODULES <= 450 lines
  const { testOnlyFiles, allCrateSrcFiles } = ctx.moduleGraph
  const rustCapTargets = new Set()
  for (const absFile of allCrateSrcFiles) {
    const resolved = path.resolve(absFile)
    const rel = relPath(ctx.root, resolved)
    if (testOnlyFiles.has(resolved) || isRustTestPath(rel)) continue
    const base = path.posix.basename(rel)
    if (base.startsWith('ade_p0') && base.endsWith('.rs')) {
      rustCapTargets.add(rel)
    }
  }
  for (const rel of ADE_P0_NAMED_RUST_MODULES) {
    const abs = path.resolve(ctx.root, rel)
    if (!fs.existsSync(abs) || !fs.statSync(abs).isFile()) continue
    if (testOnlyFiles.has(abs) || isRustTestPath(rel)) continue
    rustCapTargets.add(rel)
  }

  for (const rel of [...rustCapTargets].sort()) {
    const abs = path.resolve(ctx.root, rel)
    const lines = countLines(fs.readFileSync(abs, 'utf8'))
    if (lines > 450) {
      violations.push({
        ruleId: 'R09',
        file: rel,
        line: lines,
        message: `ADE P0 Rust production module ${rel} has ${lines} lines, exceeding cap of 450`,
      })
    }
  }

  return violations
}

// R10: Production Rust Hygiene Minesweeper + Global Prod Hidden-Dir Marker Check
function runR10(ctx) {
  const violations = []
  const { testOnlyFiles, allCrateSrcFiles } = ctx.moduleGraph

  // Determine target Rust files for strict hygiene sweep
  const hygieneTargets = new Set()
  if (ctx.opts.hygieneFiles && ctx.opts.hygieneFiles.length > 0) {
    for (const rel of ctx.opts.hygieneFiles) {
      const abs = path.resolve(ctx.root, rel)
      if (fs.existsSync(abs) && fs.statSync(abs).isFile()) {
        hygieneTargets.add(abs)
      }
    }
  } else {
    for (const absFile of allCrateSrcFiles) {
      const resolved = path.resolve(absFile)
      const rel = relPath(ctx.root, resolved)
      if (testOnlyFiles.has(resolved) || isRustTestPath(rel)) continue
      const base = path.posix.basename(rel)
      if (base.startsWith('ade_p0') && base.endsWith('.rs')) {
        hygieneTargets.add(resolved)
      }
    }
    for (const rel of ADE_P0_NAMED_RUST_MODULES) {
      const abs = path.resolve(ctx.root, rel)
      if (fs.existsSync(abs) && fs.statSync(abs).isFile()) {
        hygieneTargets.add(abs)
      }
    }
  }

  const hygieneChecks = [
    { label: 'unsafe', re: /\bunsafe\b/ },
    { label: '#[allow(...)]', re: /#!?\[\s*allow\s*\(/ },
    { label: '.unwrap()', re: /\.unwrap\s*\(\s*\)/ },
    { label: '.expect(...)', re: /\.expect\s*\(/ },
    { label: 'panic!(...)', re: /\bpanic!\s*[(\[{]/ },
    { label: 'todo!(...)', re: /\btodo!\s*[(\[{]/ },
  ]

  const markerCheckedRust = new Set()

  for (const absFile of [...hygieneTargets].sort()) {
    const rel = relPath(ctx.root, absFile)
    const { raw, analysis } = getRustAnalysis(absFile, ctx.rustCache)
    const noStrLines = analysis.prodNoStrings.split(/\r?\n/)
    const withStrLines = analysis.prodWithStrings.split(/\r?\n/)
    markerCheckedRust.add(absFile)

    for (let idx = 0; idx < noStrLines.length; idx += 1) {
      const lineNo = idx + 1
      const codeLine = noStrLines[idx]
      for (const chk of hygieneChecks) {
        if (chk.re.test(codeLine)) {
          violations.push({
            ruleId: 'R10',
            file: rel,
            line: lineNo,
            message: `Forbidden production Rust construct "${chk.label}"`,
            snippet: getLineSnippet(raw, lineNo),
          })
        }
      }
      if ((withStrLines[idx] ?? '').includes(FORBIDDEN_AGENT_DIR_MARKER)) {
        violations.push({
          ruleId: 'R10',
          file: rel,
          line: lineNo,
          message: `Forbidden host workspace marker "${FORBIDDEN_AGENT_DIR_MARKER}" in production Rust code`,
          snippet: getLineSnippet(raw, lineNo),
        })
      }
    }
  }

  // Global production scan for forbidden agent-dir marker across crates/*/src/** and ui/src/**
  for (const absFile of allCrateSrcFiles) {
    const resolved = path.resolve(absFile)
    if (markerCheckedRust.has(resolved)) continue
    const rel = relPath(ctx.root, resolved)
    if (testOnlyFiles.has(resolved) || isRustTestPath(rel)) continue
    const { raw, analysis } = getRustAnalysis(resolved, ctx.rustCache)
    if (!analysis.prodWithStrings.includes(FORBIDDEN_AGENT_DIR_MARKER)) continue
    const lines = analysis.prodWithStrings.split(/\r?\n/)
    for (let idx = 0; idx < lines.length; idx += 1) {
      if (lines[idx].includes(FORBIDDEN_AGENT_DIR_MARKER)) {
        violations.push({
          ruleId: 'R10',
          file: rel,
          line: idx + 1,
          message: `Forbidden host workspace marker "${FORBIDDEN_AGENT_DIR_MARKER}" in production Rust code`,
          snippet: getLineSnippet(raw, idx + 1),
        })
      }
    }
  }

  const uiSrcDir = path.join(ctx.root, 'ui/src')
  if (fs.existsSync(uiSrcDir)) {
    const uiFiles = walkFiles(uiSrcDir, (_, name) => /\.(?:ts|tsx|js|jsx|css)$/.test(name))
    for (const absFile of uiFiles) {
      const rel = relPath(ctx.root, absFile)
      if (isUiTestFile(rel)) continue
      const raw = fs.readFileSync(absFile, 'utf8')
      if (!raw.includes(FORBIDDEN_AGENT_DIR_MARKER)) continue
      const stripped = stripJsComments(raw)
      const lines = stripped.split(/\r?\n/)
      for (let idx = 0; idx < lines.length; idx += 1) {
        if (lines[idx].includes(FORBIDDEN_AGENT_DIR_MARKER)) {
          violations.push({
            ruleId: 'R10',
            file: rel,
            line: idx + 1,
            message: `Forbidden host workspace marker "${FORBIDDEN_AGENT_DIR_MARKER}" in production UI code`,
            snippet: getLineSnippet(raw, idx + 1),
          })
        }
      }
    }
  }

  return violations
}

// ---------------------------------------------------------------------------
// Runner & Output Formatting
// ---------------------------------------------------------------------------

// R11: Local telemetry has no network, credential, process-discovery or interactive surface.
function runR11(ctx) {
  const violations = []
  const agy = 'crates/hex-daemon/src/telemetry_store/agy_quota.rs'
  const report = (file, message, line = 1) => violations.push({ ruleId: 'R11', file, line, message })
  const forbidden = [
    /auth\.json|\.?credentials\.json|keychain|find-generic-password|SecItemCopyMatching|security[-_]framework|CLAUDE_WEB_COOKIE|\bSID\b|__Secure-1PSID|cookie|state\.vscdb|WorkosCursorSessionToken/i,
    /backend-api\/wham|codex-cloud-backend|api\/oauth\/usage|claude\.ai\/api\/organizations|cloudcode-pa\.googleapis\.com|GEMINI_WEB_GRAPHQL|opencode\.ai\/console/i,
    /csrf[_-]token|\b(?:ps|lsof|GetUserStatus|pty|openpty|forkpty|psutil|sysinfo|pgrep|tasklist|proc_pidpath)\b|\/proc\/|\/usage\b|\bpty_|_pty\b|fsevents?|\bnotify::|watcher|setInterval|time::interval/i,
    /\b(?:reqwest|TcpStream|TcpListener|UdpSocket|UnixStream|hyper|ureq|curl|wget|WebSocket|socket2|attohttpc|surf|net::|libc::(?:connect|socket|system|popen|exec\w*|fork|posix_spawn))\b/i,
  ]
  let found = false
  for (const dir of ['crates/hex-telemetry/src', 'crates/hex-daemon/src/telemetry_store']) {
    for (const abs of walkFiles(path.join(ctx.root, dir))) {
      const file = relPath(ctx.root, abs)
      const { analysis } = getRustAnalysis(abs, ctx.rustCache)
      const src = analysis.noComments
      for (const re of forbidden) {
        const m = re.exec(src)
        if (m) report(file, 'Forbidden telemetry capability or endpoint', lineNumberAt(src, m.index))
      }
      if (file !== agy) {
        if (/\bCommand\b|::process\b|\.spawn\s*\(|(?<!thread::)\bspawn\s*\(|::command\s*\(|\.command\s*\(|::run_bounded\b/.test(src)) {
          report(file, 'Only the verified agy quota adapter may start a child')
        }
        if (/\bthread\s*::\s*spawn\b|\bthread\s*::\s*sleep\b|\bspawn_blocking\b/.test(analysis.prodNoStrings)) {
          report(file, 'No background telemetry work')
        }
        continue
      }
      found = true
      // A space inside a string is significant for the empty conversation ID and fixed argv.
      const code = analysis.prodWithStrings.replace(/"(?:\\.|[^"\\])*"|\s+/g, (s) => s.startsWith('"') ? s : '')
      const required = [
        'binary.agent()!=Agent::Agy', '!binary.in_controlled_root()',
        'live.report.auth!=crate::platform::Auth::Authenticated', 'binary.trust_tier()!=TrustTier::SignedMachO',
        'Context::new(&SHA256)', 'ctx.update(&buf[..n])',
        'ctx.finish().as_ref()!=binary.binary_sha256().as_bytes()||!binary.current_identity()',
        '!live.report.version.as_deref().is_some_and(supported)', '(a,b,c)>=(1,5,22)',
        'constTIMEOUT:Duration=Duration::from_secs(20);', 'letdeadline=Instant::now()+TIMEOUT;',
        'constMAX_STDOUT:usize=64*1024;', 'ready(&stdout,PollFlags::POLLIN,deadline)',
        'ifout.len()+n>MAX_STDOUT{returnErr(ProbeError::Busy);}',
        'ifInstant::now()>=deadline{returnErr(ProbeError::Busy);}',
        'if!status.success(){returnErr(ProbeError::Offline);}',
        'whileInstant::now()<deadline', 'implDropforKillOnDrop', 'self.0.kill()', 'self.0.wait()',
        'ifv["status"]!="SUCCESS"', 'returndecode(&out,scope,at)',
        'ifv["num_turns"].as_u64()!=Some(0)||(!v["conversation_id"].is_null()&&v["conversation_id"]!="")',
        'parse_windows(scope,Source::AgyUsageCli,at,&v)',
        'KillOnDrop(Command::new(binary.path()).args(["usage","--json"]).current_dir("/").env_clear()' +
          '.env("HOME",home).env("PATH","/usr/bin:/bin").env("AGY_CLI_DISABLE_AUTO_UPDATE","true")' +
          '.stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped()).process_group(0).spawn()',
      ]
      for (const guard of required) {
        if (!code.includes(guard)) report(file, 'Missing agy guard ' + guard)
      }
      if ((src.match(/\bCommand\s*::\s*new\b/g) ?? []).length !== 1 ||
          (src.match(/\.spawn\s*\(/g) ?? []).length !== 1 ||
          (src.match(/\.env\s*\(/g) ?? []).length !== 3 ||
          (src.match(/\.args\s*\(/g) ?? []).length !== 1 ||
          /\.envs\s*\(|\.arg\s*\(|\.command\s*\(|\.output\s*\(|\bCommand\s+as\b|thread::spawn/.test(src)) {
        report(file, 'Unexpected agy command, arguments or environment')
      }
    }
  }
  if (!found && fs.existsSync(path.join(ctx.root, 'crates/hex-daemon/src/telemetry_store'))) {
    report(agy, 'Missing guarded agy quota adapter')
  }
  return violations
}

const RULES = [
  { id: 'R01', name: 'unused-frontend-deps', fn: runR01 },
  { id: 'R02', name: 'unwired-prod-modules', fn: runR02 },
  { id: 'R03', name: 'no-hardcoded-brand-or-paths', fn: runR03 },
  { id: 'R04', name: 'no-unconditional-readonly-lock', fn: runR04 },
  { id: 'R05', name: 'no-wasm', fn: runR05 },
  { id: 'R06', name: 'oklch-tokens-142', fn: runR06 },
  { id: 'R07', name: 'i18n-7-locales', fn: runR07 },
  { id: 'R08', name: 'dag-and-reqwest-boundary', fn: runR08 },
  { id: 'R09', name: 'd40-line-caps', fn: runR09 },
  { id: 'R10', name: 'prod-rust-hygiene', fn: runR10 },
  { id: 'R11', name: 'inv-tos-telemetry-guard', fn: runR11 },
]

function printUsage() {
  console.log(
    'Usage: node scripts/d52-ade-audit.mjs [--root <dir>] [--json] [--strict-post-c] [--hygiene-files <csv>] [--with-cargo-dag] [--forbid-cargo-lock-diff]',
  )
}

function main() {
  const parsed = parseArgs(process.argv.slice(2))
  if (parsed.help) {
    printUsage()
    process.exit(0)
  }
  if (parsed.error) {
    console.error(`Error: ${parsed.error}`)
    printUsage()
    process.exit(2)
  }

  const totalStart = performance.now()
  const rustCache = new Map()
  const moduleGraph = buildCrateModuleGraph(parsed.opts.root, rustCache)
  const ctx = {
    root: parsed.opts.root,
    opts: parsed.opts,
    rustCache,
    moduleGraph,
  }

  const checks = []
  let passed = 0
  let failed = 0
  let totalViolations = 0

  for (const rule of RULES) {
    const start = performance.now()
    const violations = rule.fn(ctx)
    const elapsedMs = Math.round(performance.now() - start)
    const ok = violations.length === 0
    if (ok) passed += 1
    else failed += 1
    totalViolations += violations.length
    checks.push({
      id: rule.id,
      name: rule.name,
      ok,
      elapsedMs,
      violations,
    })
  }

  const totalElapsedMs = Math.round(performance.now() - totalStart)
  const report = {
    ok: failed === 0,
    strictPostC: parsed.opts.strictPostC,
    forbidCargoLockDiff: parsed.opts.forbidCargoLockDiff,
    elapsedMs: totalElapsedMs,
    summary: {
      passed,
      failed,
      totalChecks: RULES.length,
      totalViolations,
    },
    checks,
  }

  if (parsed.opts.json) {
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`)
  } else {
    for (const chk of checks) {
      const badge = chk.ok ? 'PASS' : 'FAIL'
      const countNote = chk.ok ? '' : ` (${chk.violations.length} violation${chk.violations.length === 1 ? '' : 's'})`
      console.log(`[${badge}] ${chk.id} ${chk.name} (${chk.elapsedMs}ms)${countNote}`)
      for (const v of chk.violations) {
        console.log(`  - ${v.file}:${v.line} ${v.message}`)
      }
    }
    console.log(
      `\nD52 ADE Audit: ${report.ok ? 'PASS' : 'FAIL'} — ${passed}/${RULES.length} passed, ${totalViolations} violation(s) in ${totalElapsedMs}ms`,
    )
  }

  process.exit(report.ok ? 0 : 1)
}

main()
