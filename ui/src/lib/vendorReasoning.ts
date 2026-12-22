// D47-3 / D47-4 Pure Vendor-Native Reasoning Effort Metadata (<= 220L, aligned with selection.rs & effort_policy.rs).
// Strictly honest: never fabricates fake reasoning tiers for unsupported providers or models.
import type { EffortSpec, ModelDescriptor } from '@hexagon/protocol-ts'

export type VendorReasoningFamily = 'openai' | 'anthropic' | 'google' | 'deepseek' | 'qwen' | 'unsupported'

export interface VendorReasoningTier { value: string; label: string; shortLabel: string; detail?: string }
export interface VendorReasoningSpec { family: VendorReasoningFamily; supported: boolean; labelKey: string; tiers: VendorReasoningTier[]; defaultValue: string | null }

const OPENAI_TIERS: VendorReasoningTier[] = [
  { value: 'minimal', label: 'Minimal', shortLabel: 'Min' },
  { value: 'low', label: 'Low', shortLabel: 'Low' },
  { value: 'medium', label: 'Medium', shortLabel: 'Med' },
  { value: 'high', label: 'High', shortLabel: 'High' },
  { value: 'xhigh', label: 'Extra High', shortLabel: 'xHigh' },
]
const ANTHROPIC_TIERS: VendorReasoningTier[] = [
  { value: 'off', label: 'Off', shortLabel: 'Off', detail: '0' },
  { value: 'budget_4k', label: 'Low (4K)', shortLabel: '4K', detail: '4K' },
  { value: 'budget_16k', label: 'Medium (16K)', shortLabel: '16K', detail: '16K' },
  { value: 'budget_32k', label: 'High (32K)', shortLabel: '32K', detail: '32K' },
  { value: 'budget_64k', label: 'Max (64K)', shortLabel: '64K', detail: '64K' },
]
const GOOGLE_TIERS: VendorReasoningTier[] = [
  { value: 'off', label: 'Off', shortLabel: 'Off', detail: '0' },
  { value: 'low', label: 'Low', shortLabel: 'Low' },
  { value: 'medium', label: 'Medium', shortLabel: 'Med' },
  { value: 'high', label: 'High', shortLabel: 'High' },
  { value: 'dynamic', label: 'Dynamic', shortLabel: 'Dyn' },
]
const DEEPSEEK_TIERS: VendorReasoningTier[] = [
  { value: 'on', label: 'Thinking On', shortLabel: 'On', detail: 'On' },
  { value: 'off', label: 'Thinking Off', shortLabel: 'Off', detail: 'Off' },
]
const QWEN_TIERS: VendorReasoningTier[] = [
  { value: 'off', label: 'Thinking Off', shortLabel: 'Off', detail: 'Off' },
  { value: 'budget_8k', label: 'Standard (8K)', shortLabel: '8K', detail: '8K' },
  { value: 'budget_16k', label: 'Medium (16K)', shortLabel: '16K', detail: '16K' },
  { value: 'budget_32k', label: 'Deep (32K)', shortLabel: '32K', detail: '32K' },
]
const UNSUPPORTED_SPEC: VendorReasoningSpec = { family: 'unsupported', supported: false, labelKey: 'reasoning.fixedTitle', tiers: [], defaultValue: null }
const FAMILY_LABEL_KEY: Record<VendorReasoningFamily, string> = {
  anthropic: 'reasoning.claudeTitle',
  google: 'reasoning.geminiTitle',
  deepseek: 'reasoning.deepseekTitle',
  qwen: 'reasoning.qwenTitle',
  openai: 'reasoning.openaiTitle',
  unsupported: 'reasoning.fixedTitle',
}
const LEVEL_LABELS: Record<string, { label: string; shortLabel: string; detail?: string }> = {
  off: { label: 'Off', shortLabel: 'Off', detail: '0' },
  on: { label: 'On', shortLabel: 'On' },
  minimal: { label: 'Minimal', shortLabel: 'Min' },
  low: { label: 'Low', shortLabel: 'Low' },
  medium: { label: 'Medium', shortLabel: 'Med' },
  high: { label: 'High', shortLabel: 'High' },
  xhigh: { label: 'Extra High', shortLabel: 'xHigh' },
  max: { label: 'Max', shortLabel: 'Max' },
  dynamic: { label: 'Dynamic', shortLabel: 'Dyn' },
}

function parseWireEffortLevel(raw: string): 'minimal' | 'low' | 'medium' | 'high' | 'xhigh' | 'max' | null {
  const s = raw.trim().toLowerCase()
  if (s === 'minimal' || s === 'low' || s === 'medium' || s === 'high' || s === 'max') return s
  return s === 'xhigh' || s === 'x-high' || s === 'very_high' ? 'xhigh' : null
}

export function resolveVendorFamily(backendId?: string | null, modelId?: string | null, brandKey?: string | null): VendorReasoningFamily {
  const m = (modelId ?? '').toLowerCase()
  const b = `${backendId ?? ''} ${brandKey ?? ''}`.toLowerCase()
  if (m.includes('claude') || b.includes('claude') || b.includes('anthropic')) return 'anthropic'
  if (m.includes('gemini') || b.includes('gemini') || b.includes('google') || b.includes('vertex')) return 'google'
  if (m.includes('deepseek') || b.includes('deepseek')) return 'deepseek'
  if (m.includes('qwen') || m.includes('qwq') || b.includes('bailian') || b.includes('dashscope')) return 'qwen'
  if (m.includes('gpt-5') || m.includes('codex') || /\bo[134](?:[-_]|$)/.test(m) || b.includes('codex') || b.includes('openai')) return 'openai'
  return 'unsupported'
}

function formatBudgetTier(tokens: number, family: VendorReasoningFamily): VendorReasoningTier {
  if (tokens <= 0) {
    return family === 'qwen'
      ? { value: 'off', label: 'Thinking Off', shortLabel: 'Off', detail: 'Off' }
      : { value: 'off', label: 'Off', shortLabel: 'Off', detail: '0' }
  }
  const value = String(tokens)
  if (tokens % 1024 === 0) {
    const k = tokens / 1024
    if (family === 'anthropic' && k === 4) return { value, label: 'Low (4K)', shortLabel: '4K', detail: '4K' }
    if (family === 'qwen' && k === 8) return { value, label: 'Standard (8K)', shortLabel: '8K', detail: '8K' }
    if (k === 16) return { value, label: 'Medium (16K)', shortLabel: '16K', detail: '16K' }
    if (k === 32) return { value, label: family === 'qwen' ? 'Deep (32K)' : 'High (32K)', shortLabel: '32K', detail: '32K' }
    if (k === 64) return { value, label: 'Max (64K)', shortLabel: '64K', detail: '64K' }
    return { value, label: `${k}K tokens`, shortLabel: `${k}K`, detail: `${k}K` }
  }
  return { value, label: `${tokens} tok`, shortLabel: tokens >= 1024 ? `${(tokens / 1024).toFixed(1)}K` : `${tokens}`, detail: `${tokens}` }
}

function formatProtocolLevel(value: string, family: VendorReasoningFamily): VendorReasoningTier {
  const lower = value.toLowerCase()
  if (/^\d+$/.test(lower)) return formatBudgetTier(Number(lower), family)
  const budgetMatch = /^budget_(\d+)k$/.exec(lower)
  if (budgetMatch) return { ...formatBudgetTier(Number(budgetMatch[1]) * 1024, family), value }
  if (family === 'deepseek') {
    if (lower === 'on') return { value, label: 'Thinking On', shortLabel: 'On', detail: 'On' }
    if (lower === 'off') return { value, label: 'Thinking Off', shortLabel: 'Off', detail: 'Off' }
  }
  if (family === 'anthropic') {
    const map: Record<string, VendorReasoningTier> = {
      off: { value, label: 'Off', shortLabel: 'Off', detail: '0' },
      low: { value, label: 'Low (4K)', shortLabel: '4K', detail: '4K' },
      medium: { value, label: 'Medium (16K)', shortLabel: '16K', detail: '16K' },
      high: { value, label: 'High (32K)', shortLabel: '32K', detail: '32K' },
      xhigh: { value, label: 'Extra High', shortLabel: 'xHigh' },
      max: { value, label: 'Max (64K)', shortLabel: 'Max', detail: '64K' },
    }
    if (map[lower]) return map[lower]
  }
  if (family === 'qwen' && lower === 'off') return { value, label: 'Thinking Off', shortLabel: 'Off', detail: 'Off' }
  return LEVEL_LABELS[lower] ? { value, ...LEVEL_LABELS[lower] } : { value, label: value, shortLabel: value }
}

function buildBudgetSteps(min: number, max: number, step: number, family: VendorReasoningFamily): number[] {
  const safeMin = Math.max(1, Math.floor(min))
  const safeMax = Math.max(safeMin, Math.floor(max))
  const s = Math.max(1, Math.floor(step))
  const q = (n: number) => Math.max(safeMin, Math.min(safeMax, safeMin + Math.floor((n - safeMin) / s) * s))
  const presets = family === 'qwen' ? [8192, 16384, 32768] : [4096, 16384, 32768, 65536]
  const inRange = presets.filter((n) => n >= safeMin && n <= safeMax && (n - safeMin) % s === 0)
  const raw = inRange.length >= 2 ? inRange : [safeMin, q(Math.round(safeMin + (safeMax - safeMin) * 0.25)), q(Math.round(safeMin + (safeMax - safeMin) * 0.5)), q(safeMax)]
  return [0, ...Array.from(new Set(raw)).sort((a, b) => a - b)]
}

export function resolveVendorReasoning(
  model: Pick<ModelDescriptor, 'id' | 'effort_spec'> | null | undefined,
  backendId?: string | null,
  brandKey?: string | null,
  opts?: { strictAuthoritative?: boolean },
): VendorReasoningSpec {
  if (!model || !model.id) return UNSUPPORTED_SPEC
  const spec: EffortSpec = model.effort_spec ?? { kind: 'unknown' }
  if (spec.kind === 'unsupported') return UNSUPPORTED_SPEC
  const family = resolveVendorFamily(backendId, model.id, brandKey)

  if (spec.kind === 'levels') {
    if (spec.values.length === 0) return UNSUPPORTED_SPEC
    const effFamily = family === 'unsupported' ? 'openai' : family
    const tiers = spec.values.map((v) => formatProtocolLevel(v, effFamily))
    const def = spec.default_value && tiers.some((t) => t.value === spec.default_value) ? spec.default_value : (tiers[0]?.value ?? null)
    return { family: effFamily, supported: true, labelKey: FAMILY_LABEL_KEY[effFamily], tiers, defaultValue: def }
  }
  if (spec.kind === 'budget') {
    const effFamily: VendorReasoningFamily = family === 'qwen' ? 'qwen' : 'anthropic'
    const tiers = buildBudgetSteps(spec.min, spec.max, spec.step, effFamily).map((tok) => formatBudgetTier(tok, effFamily))
    return { family: effFamily, supported: true, labelKey: FAMILY_LABEL_KEY[effFamily], tiers, defaultValue: tiers[Math.min(2, tiers.length - 1)]?.value ?? null }
  }

  if (opts?.strictAuthoritative) return UNSUPPORTED_SPEC

  const idLower = model.id.toLowerCase()
  if (idLower.includes('embed') || idLower.includes('whisper') || idLower.includes('tts') || idLower.includes('dall-e')) return UNSUPPORTED_SPEC
  if (family === 'anthropic' && (idLower.includes('sonnet') || idLower.includes('opus') || idLower.includes('claude-4'))) {
    return { family: 'anthropic', supported: true, labelKey: 'reasoning.claudeTitle', tiers: ANTHROPIC_TIERS, defaultValue: 'budget_16k' }
  }
  if (family === 'openai' && (idLower.includes('gpt-5') || idLower.includes('codex') || /\bo[134](?:[-_]|$)/.test(idLower))) {
    return { family: 'openai', supported: true, labelKey: 'reasoning.openaiTitle', tiers: OPENAI_TIERS, defaultValue: 'medium' }
  }
  if (family === 'google' && (idLower.includes('gemini-2.5') || idLower.includes('gemini-3'))) {
    return { family: 'google', supported: true, labelKey: 'reasoning.geminiTitle', tiers: GOOGLE_TIERS, defaultValue: 'dynamic' }
  }
  if (family === 'deepseek' && (idLower.includes('deepseek-r1') || idLower.includes('reasoner') || idLower.includes('deepseek-v3') || idLower === 'deepseek')) {
    return { family: 'deepseek', supported: true, labelKey: 'reasoning.deepseekTitle', tiers: DEEPSEEK_TIERS, defaultValue: 'on' }
  }
  if (family === 'qwen' && (idLower.includes('qwen3') || idLower.includes('qwq') || idLower.includes('qwen-plus') || idLower.includes('qwen-max'))) {
    return { family: 'qwen', supported: true, labelKey: 'reasoning.qwenTitle', tiers: QWEN_TIERS, defaultValue: 'budget_8k' }
  }
  return UNSUPPORTED_SPEC
}

/**
 * Resolves the authoritative default effort level ONLY when daemon-reported `effort_spec`
 * explicitly declares `kind === 'levels'` with non-empty `values`.
 * Strictly returns `null` for `budget`, `unknown`, `unsupported`, or missing descriptors.
 */
export function resolveAuthoritativeDefaultEffort(
  model: Pick<ModelDescriptor, 'id' | 'effort_spec'> | null | undefined,
): string | null {
  const spec = model?.effort_spec
  if (!spec || spec.kind !== 'levels' || spec.values.length === 0) return null
  if (spec.default_value) {
    const matched = spec.values.find(
      (v) => v.toLowerCase() === spec.default_value!.toLowerCase(),
    )
    if (matched) return matched
  }
  return spec.values[0] ?? null
}

/** Maps a UI effort selection to the exact wire string accepted by hex-daemon `selection.rs:312-350` (fail-closed -> null). */
export function toDaemonWireEffort(
  model: Pick<ModelDescriptor, 'id' | 'effort_spec'> | null | undefined,
  requestedEffort: string | null | undefined,
): string | null {
  if (!model || !requestedEffort) return null
  const spec: EffortSpec = model.effort_spec ?? { kind: 'unknown' }
  if (spec.kind === 'levels') {
    const parsed = parseWireEffortLevel(requestedEffort)
    return parsed && spec.values.some((v) => parseWireEffortLevel(v) === parsed) ? parsed : null
  }
  if (spec.kind === 'budget') {
    const raw = requestedEffort.trim().toLowerCase()
    if (!raw || raw === 'off') return null
    const budgetK = /^budget_(\d+)k$/.exec(raw)
    const tokens = /^\d+$/.test(raw) ? Number(raw) : budgetK ? Number(budgetK[1]) * 1024 : NaN
    const step = Math.max(1, spec.step)
    return Number.isSafeInteger(tokens) && tokens >= spec.min && tokens <= spec.max && (tokens - spec.min) % step === 0 ? String(tokens) : null
  }
  return null
}

export function normalizeReasoningEffort(spec: VendorReasoningSpec, requestedEffort: string | null | undefined): string | null {
  if (!spec.supported || spec.tiers.length === 0) return null
  if (requestedEffort) {
    const exact = spec.tiers.find((t) => t.value === requestedEffort) ?? spec.tiers.find((t) => t.value.toLowerCase() === requestedEffort.toLowerCase())
    if (exact) return exact.value
  }
  return spec.defaultValue ?? spec.tiers[0]?.value ?? null
}

export function formatEffortCapsuleLabel(
  spec: VendorReasoningSpec,
  effort: string | null | undefined,
  fallbackToDefault = true,
): string | null {
  if (!spec.supported || spec.tiers.length === 0) return null
  if (!fallbackToDefault && !effort) return null
  const normalized = normalizeReasoningEffort(spec, effort)
  return normalized ? (spec.tiers.find((t) => t.value === normalized)?.shortLabel ?? null) : null
}
