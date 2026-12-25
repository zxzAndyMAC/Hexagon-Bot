// INV-V38-IDE-02: Static ReDoS protection for IDE Find/Replace regex mode.
// Caps pattern length <= 256 chars, rejects nested/variable quantifiers in repeated groups,
// quantified backreferences, overlapping quantified alternations, and high-density/adjacent
// unbounded wildcards before constructing CM6 SearchQuery({ regexp: true }).

export const MAX_FIND_REGEX_LENGTH = 256
export const MAX_FIND_MATCHES = 5_000

export type RegexSafetyError = 'too_long' | 'invalid_syntax' | 'unsafe_backtracking'

export type RegexSafetyResult =
  | { ok: true }
  | { ok: false; reason: RegexSafetyError }

interface QuantifierInfo {
  end: number
  isVariableLength: boolean
  repeatsMultiple: boolean
  unbounded: boolean
}

interface GroupFrame {
  hasVariableQuantifier: boolean
  hasBackref: boolean
  alternatives: string[]
  currentAltStart: number
}

function readQuantifier(pattern: string, idx: number): QuantifierInfo | null {
  const ch = pattern[idx]
  if (ch === '+' || ch === '*') {
    const end = pattern[idx + 1] === '?' ? idx + 2 : idx + 1
    return { end, isVariableLength: true, repeatsMultiple: true, unbounded: true }
  }
  if (ch === '?') {
    const end = pattern[idx + 1] === '?' ? idx + 2 : idx + 1
    return { end, isVariableLength: true, repeatsMultiple: false, unbounded: false }
  }
  if (ch === '{') {
    const close = pattern.indexOf('}', idx + 1)
    if (close === -1) return null
    const body = pattern.slice(idx + 1, close)
    const m = /^(\d+)(?:,(\d*))?$/.exec(body)
    if (!m) return null
    const min = Number(m[1])
    const maxStr = m[2]
    const unbounded = maxStr === ''
    const isVariableLength = maxStr !== undefined && (unbounded || Number(maxStr) !== min)
    const repeatsMultiple = maxStr === undefined ? min >= 2 : unbounded || Number(maxStr) >= 2
    const end = pattern[close + 1] === '?' ? close + 2 : close + 1
    return { end, isVariableLength, repeatsMultiple, unbounded }
  }
  return null
}

function hasOverlappingAlternatives(alts: string[]): boolean {
  if (alts.length < 2) return false
  const firstTokens: string[] = []
  for (const raw of alts) {
    const alt = raw.trim()
    if (alt.length === 0) return true
    const ch = alt[0]
    if (ch === '.' || ch === '[' || ch === '(') return true
    if (ch === '\\' && alt.length > 1) {
      const esc = alt[1]
      if ('dDwWsSpP'.includes(esc)) return true
      firstTokens.push(`\\${esc}`)
      continue
    }
    firstTokens.push(ch)
  }
  const seen = new Set<string>()
  for (const tok of firstTokens) {
    if (seen.has(tok)) return true
    seen.add(tok)
  }
  for (let i = 0; i < alts.length; i += 1) {
    for (let j = i + 1; j < alts.length; j += 1) {
      if (alts[i].startsWith(alts[j]) || alts[j].startsWith(alts[i])) return true
    }
  }
  return false
}

/**
 * Validates a user-supplied find regex before constructing a CM6 `SearchQuery`.
 * Rejects patterns > 256 chars, syntax errors, quantified backreferences (`(a)(\1)+`),
 * nested/variable-length quantifiers inside repeated groups (`(a+)+`, `(a?a)+`, `(a?){25}a{25}`,
 * `([a-z]+)*`, `(.*a){2,}`), overlapping quantified alternations (`(a|aa)+`), and adjacent or
 * high-density unbounded wildcards (`.*.*`, `.*.*.*.*.*x`).
 */
export function validateSafeFindRegex(pattern: string): RegexSafetyResult {
  if (pattern.length === 0) return { ok: true }
  if (pattern.length > MAX_FIND_REGEX_LENGTH) {
    return { ok: false, reason: 'too_long' }
  }

  try {
    new RegExp(pattern, 'g')
  } catch {
    return { ok: false, reason: 'invalid_syntax' }
  }

  const stack: GroupFrame[] = []
  let inCharClass = false
  type AtomKind = 'none' | 'dot' | 'class_w' | 'class_s' | 'class_d' | 'char_class'
  let curAtomKind: AtomKind = 'none'
  let prevUnboundedKind: AtomKind = 'none'
  let totalUnboundedWildcardsInBranch = 0
  let i = 0

  const kindsCanOverlap = (a: AtomKind, b: AtomKind): boolean => a !== 'none' && a === b

  while (i < pattern.length) {
    const ch = pattern[i]

    if (ch === '\\') {
      const next = pattern[i + 1]
      if (!next) break
      if (!inCharClass) {
        // Numeric backreference (\1..\9+) or named backreference (\k<name>)
        let refEnd = -1
        if (next >= '1' && next <= '9') {
          refEnd = i + 2
          while (refEnd < pattern.length && pattern[refEnd] >= '0' && pattern[refEnd] <= '9') {
            refEnd += 1
          }
        } else if (next === 'k' && pattern[i + 2] === '<') {
          const closeAngle = pattern.indexOf('>', i + 3)
          if (closeAngle !== -1) refEnd = closeAngle + 1
        }
        if (refEnd !== -1) {
          for (const frame of stack) frame.hasBackref = true
          const q = readQuantifier(pattern, refEnd)
          if (q && q.repeatsMultiple) {
            return { ok: false, reason: 'unsafe_backtracking' }
          }
          curAtomKind = 'none'
          prevUnboundedKind = 'none'
          i = refEnd
          continue
        }
        if (next === 'w' || next === 'W') curAtomKind = 'class_w'
        else if (next === 's' || next === 'S') curAtomKind = 'class_s'
        else if (next === 'd' || next === 'D') curAtomKind = 'class_d'
        else {
          curAtomKind = 'none'
          prevUnboundedKind = 'none'
        }
      }
      i += 2
      continue
    }

    if (inCharClass) {
      if (ch === ']') {
        inCharClass = false
        curAtomKind = 'char_class'
      }
      i += 1
      continue
    }

    if (ch === '[') {
      inCharClass = true
      curAtomKind = 'none'
      i += 1
      continue
    }

    if (ch === '.') {
      curAtomKind = 'dot'
      i += 1
      continue
    }

    if (ch === '(') {
      let contentStart = i + 1
      if (pattern[i + 1] === '?') {
        if (pattern[i + 2] === ':' || pattern[i + 2] === '=' || pattern[i + 2] === '!') {
          contentStart = i + 3
        } else if (pattern[i + 2] === '<' && (pattern[i + 3] === '=' || pattern[i + 3] === '!')) {
          contentStart = i + 4
        } else if (pattern[i + 2] === '<') {
          const gt = pattern.indexOf('>', i + 3)
          if (gt !== -1) contentStart = gt + 1
        }
      }
      stack.push({
        hasVariableQuantifier: false,
        hasBackref: false,
        alternatives: [],
        currentAltStart: contentStart,
      })
      curAtomKind = 'none'
      prevUnboundedKind = 'none'
      i = contentStart
      continue
    }

    if (ch === '|') {
      const top = stack[stack.length - 1]
      if (top) {
        top.alternatives.push(pattern.slice(top.currentAltStart, i))
        top.currentAltStart = i + 1
      } else {
        totalUnboundedWildcardsInBranch = 0
      }
      curAtomKind = 'none'
      prevUnboundedKind = 'none'
      i += 1
      continue
    }

    if (ch === ')') {
      const frame = stack.pop()
      i += 1
      const q = readQuantifier(pattern, i)
      if (frame) {
        frame.alternatives.push(pattern.slice(frame.currentAltStart, i - 1))
        if (q && q.repeatsMultiple) {
          if (frame.hasVariableQuantifier || frame.hasBackref) {
            return { ok: false, reason: 'unsafe_backtracking' }
          }
          if (frame.alternatives.length > 1 && hasOverlappingAlternatives(frame.alternatives)) {
            return { ok: false, reason: 'unsafe_backtracking' }
          }
        }
        const parent = stack[stack.length - 1]
        if (parent) {
          if (frame.hasVariableQuantifier || (q && q.isVariableLength)) {
            parent.hasVariableQuantifier = true
          }
          if (frame.hasBackref) {
            parent.hasBackref = true
          }
        }
      }
      curAtomKind = 'none'
      prevUnboundedKind = 'none'
      if (q) {
        i = q.end
      }
      continue
    }

    const q = readQuantifier(pattern, i)
    if (q) {
      if (q.isVariableLength && stack.length > 0) {
        stack[stack.length - 1].hasVariableQuantifier = true
      }
      if (q.unbounded && curAtomKind !== 'none') {
        if (kindsCanOverlap(prevUnboundedKind, curAtomKind)) {
          return { ok: false, reason: 'unsafe_backtracking' }
        }
        if (curAtomKind === 'dot' || curAtomKind === 'char_class') {
          totalUnboundedWildcardsInBranch += 1
          if (totalUnboundedWildcardsInBranch >= 4) {
            return { ok: false, reason: 'unsafe_backtracking' }
          }
        }
        prevUnboundedKind = curAtomKind
      } else {
        prevUnboundedKind = 'none'
      }
      curAtomKind = 'none'
      i = q.end
      continue
    }

    curAtomKind = 'none'
    prevUnboundedKind = 'none'
    i += 1
  }

  return { ok: true }
}
