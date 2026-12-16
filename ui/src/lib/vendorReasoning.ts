// D47-3 / D47-4 Pure Vendor-Native Reasoning Effort Metadata (<= 220L, aligned 1:1 with w3-web-prototype & D34-3/D35-1).
// Strictly honest: never fabricates fake reasoning tiers for unsupported providers or models.
import type { EffortSpec, ModelDescriptor } from '@hexagon/protocol-ts'

export type VendorReasoningFamily = 'openai' | 'anthropic' | 'google' | 'deepseek' | 'qwen' | 'unsupported'

export interface VendorReasoningTier {
  value: string
  label: string
  shortLabel: string
  detail?: string
}

export interface VendorReasoningSpec {
  family: VendorReasoningFamily
  supported: boolean
  labelKey: string
  tiers: VendorReasoningTier[]
  defaultValue: string | null
}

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

const UNSUPPORTED_SPEC: VendorReasoningSpec = {
  family: 'unsupported',
  supported: false,
  labelKey: 'reasoning.fixedTitle',
  tiers: [],
  defaultValue: null,
}

const FAMILY_LABEL_KEY: Record<VendorReasoningFamily, string> = {
  anthropic: 'reasoning.claudeTitle',
  google: 'reasoning.geminiTitle',
  deepseek: 'reasoning.deepseekTitle',
  qwen: 'reasoning.qwenTitle',
  openai: 'reasoning.openaiTitle',
  unsupported: 'reasoning.fixedTitle',
}

export function resolveVendorFamily(
  backendId?: string | null,
  modelId?: string | null,
  brandKey?: string | null,
): VendorReasoningFamily {
  const m = (modelId ?? '').toLowerCase()
  const b = `${backendId ?? ''} ${brandKey ?? ''}`.toLowerCase()
  if (m.includes('claude') || b.includes('claude') || b.includes('anthropic')) return 'anthropic'
  if (m.includes('gemini') || b.includes('gemini') || b.includes('google') || b.includes('vertex')) return 'google'
  if (m.includes('deepseek') || b.includes('deepseek')) return 'deepseek'
  if (m.includes('qwen') || m.includes('qwq') || b.includes('bailian') || b.includes('dashscope')) return 'qwen'
  if (m.includes('gpt-5') || m.includes('codex') || /\bo[134](?:[-_]|$)/.test(m) || b.includes('codex') || b.includes('openai')) {
    return 'openai'
  }
  return 'unsupported'
}

function formatProtocolLevel(value: string, family: VendorReasoningFamily): VendorReasoningTier {
  const lower = value.toLowerCase()
  if (family === 'deepseek') {
    if (lower === 'on') return { value, label: 'Thinking On', shortLabel: 'On', detail: 'On' }
    if (lower === 'off') return { value, label: 'Thinking Off', shortLabel: 'Off', detail: 'Off' }
  }
  if (family === 'anthropic') {
    if (lower === 'off') return { value, label: 'Off', shortLabel: 'Off', detail: '0' }
    if (lower === 'low' || lower === 'budget_4k') return { value, label: 'Low (4K)', shortLabel: '4K', detail: '4K' }
    if (lower === 'medium' || lower === 'budget_16k') return { value, label: 'Medium (16K)', shortLabel: '16K', detail: '16K' }
    if (lower === 'high' || lower === 'budget_32k') return { value, label: 'High (32K)', shortLabel: '32K', detail: '32K' }
    if (lower === 'max' || lower === 'budget_64k') return { value, label: 'Max (64K)', shortLabel: '64K', detail: '64K' }
  }
  if (family === 'qwen') {
    if (lower === 'off') return { value, label: 'Thinking Off', shortLabel: 'Off', detail: 'Off' }
    if (lower === 'budget_8k') return { value, label: 'Standard (8K)', shortLabel: '8K', detail: '8K' }
    if (lower === 'budget_16k') return { value, label: 'Medium (16K)', shortLabel: '16K', detail: '16K' }
    if (lower === 'budget_32k') return { value, label: 'Deep (32K)', shortLabel: '32K', detail: '32K' }
  }
  const table: Record<string, { label: string; shortLabel: string; detail?: string }> = {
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
  const hit = table[lower]
  return hit ? { value, ...hit } : { value, label: value, shortLabel: value }
}

export function resolveVendorReasoning(
  model: Pick<ModelDescriptor, 'id' | 'effort_spec'> | null | undefined,
  backendId?: string | null,
  brandKey?: string | null,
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
    const base = effFamily === 'qwen' ? [0, 8192, 16384, 32768] : [0, 4096, 16384, 32768, 65536]
    const valid = base.filter((n) => n === 0 || (n >= spec.min && n <= spec.max))
    const steps = valid.length > 1 ? valid : [0, spec.min, Math.round((spec.min + spec.max) / 2), spec.max]
    const tiers = steps.map((tok) => formatProtocolLevel(tok === 0 ? 'off' : `budget_${Math.round(tok / 1024)}k`, effFamily))
    return { family: effFamily, supported: true, labelKey: FAMILY_LABEL_KEY[effFamily], tiers, defaultValue: tiers[Math.min(2, tiers.length - 1)]?.value ?? null }
  }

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

export function normalizeReasoningEffort(spec: VendorReasoningSpec, requestedEffort: string | null | undefined): string | null {
  if (!spec.supported || spec.tiers.length === 0) return null
  if (requestedEffort) {
    const exact = spec.tiers.find((t) => t.value === requestedEffort) ?? spec.tiers.find((t) => t.value.toLowerCase() === requestedEffort.toLowerCase())
    if (exact) return exact.value
  }
  return spec.defaultValue ?? spec.tiers[0]?.value ?? null
}

export function formatEffortCapsuleLabel(spec: VendorReasoningSpec, effort: string | null | undefined): string | null {
  if (!spec.supported || spec.tiers.length === 0) return null
  const normalized = normalizeReasoningEffort(spec, effort)
  return normalized ? (spec.tiers.find((t) => t.value === normalized)?.shortLabel ?? null) : null
}
