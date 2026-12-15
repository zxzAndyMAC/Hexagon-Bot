// D34 Vendor-Authentic Dynamic Reasoning Effort taxonomy mapped cleanly from `@hexagon/protocol-ts` EffortSpec
// and model/vendor identity (OpenAI/Codex, Anthropic Claude Extended Thinking, Gemini, DeepSeek, Bailian Qwen, Fixed).
import type { EffortSpec, ModelDescriptor } from '@hexagon/protocol-ts'

export type ReasoningVendorKind =
  | 'openai_effort'
  | 'claude_thinking'
  | 'gemini_thinking'
  | 'deepseek_toggle'
  | 'qwen_thinking'
  | 'fixed'

export interface ReasoningOptionItem {
  value: string
  label: string
  shortLabel: string
  detail?: string
}

export interface VendorReasoningSpec {
  kind: ReasoningVendorKind
  labelKey: string
  options: ReasoningOptionItem[]
  defaultValue: string | null
}

export function resolveVendorReasoningSpec(
  model: Pick<ModelDescriptor, 'id' | 'effort_spec'> | undefined,
  backendHint?: string | null,
): VendorReasoningSpec {
  if (!model) {
    return { kind: 'fixed', labelKey: 'reasoning.fixedTitle', options: [], defaultValue: null }
  }
  const spec: EffortSpec = model.effort_spec ?? { kind: 'unknown' }
  const idLower = model.id.toLowerCase()
  const hintLower = (backendHint ?? '').toLowerCase()

  if (spec.kind === 'unsupported') {
    return { kind: 'fixed', labelKey: 'reasoning.fixedTitle', options: [], defaultValue: null }
  }

  if (spec.kind === 'levels' && spec.values.length > 0) {
    const isClaude = idLower.includes('claude') || hintLower.includes('claude') || hintLower.includes('anthropic')
    const isGemini = idLower.includes('gemini') || hintLower.includes('gemini') || hintLower.includes('google')
    const isDeepSeek = idLower.includes('deepseek') || hintLower.includes('deepseek')
    const isQwen = idLower.includes('qwen') || hintLower.includes('bailian') || hintLower.includes('dashscope')

    const kind: ReasoningVendorKind = isClaude
      ? 'claude_thinking'
      : isGemini
        ? 'gemini_thinking'
        : isDeepSeek
          ? 'deepseek_toggle'
          : isQwen
            ? 'qwen_thinking'
            : 'openai_effort'

    const options: ReasoningOptionItem[] = spec.values.map((v) => formatLevelOption(v, kind))
    return {
      kind,
      labelKey:
        kind === 'claude_thinking'
          ? 'reasoning.claudeTitle'
          : kind === 'gemini_thinking'
            ? 'reasoning.geminiTitle'
            : kind === 'deepseek_toggle'
              ? 'reasoning.deepseekTitle'
              : kind === 'qwen_thinking'
                ? 'reasoning.qwenTitle'
                : 'reasoning.openaiTitle',
      options,
      defaultValue: spec.default_value ?? options[0]?.value ?? null,
    }
  }

  if (spec.kind === 'budget') {
    const isQwen = idLower.includes('qwen') || hintLower.includes('bailian')
    const isClaude = idLower.includes('claude') || hintLower.includes('claude') || hintLower.includes('anthropic')
    const steps = [0, 4096, 16384, 32768, 65536].filter((n) => n === 0 || (n >= spec.min && n <= spec.max))
    const finalSteps = steps.length > 1 ? steps : [0, spec.min, Math.round((spec.min + spec.max) / 2), spec.max]
    const options: ReasoningOptionItem[] = finalSteps.map((tok) =>
      tok === 0
        ? { value: 'off', label: 'Off', shortLabel: 'Off', detail: '0 tokens' }
        : {
            value: `budget_${Math.round(tok / 1024)}k`,
            label: `${Math.round(tok / 1024)}K tokens`,
            shortLabel: `${Math.round(tok / 1024)}K`,
            detail: `${tok.toLocaleString()} budget`,
          },
    )
    return {
      kind: isQwen ? 'qwen_thinking' : isClaude ? 'claude_thinking' : 'openai_effort',
      labelKey: isQwen ? 'reasoning.qwenTitle' : 'reasoning.claudeTitle',
      options,
      defaultValue: options[Math.min(2, options.length - 1)]?.value ?? null,
    }
  }

  // Fallback inference when effort_spec is 'unknown'
  if (idLower.includes('claude') && (idLower.includes('sonnet') || idLower.includes('opus'))) {
    return {
      kind: 'claude_thinking',
      labelKey: 'reasoning.claudeTitle',
      options: [
        { value: 'off', label: 'Off', shortLabel: 'Off' },
        { value: 'budget_4k', label: 'Low · 4K', shortLabel: '4K', detail: '4,096 tok' },
        { value: 'budget_16k', label: 'Med · 16K', shortLabel: '16K', detail: '16,384 tok' },
        { value: 'budget_32k', label: 'High · 32K', shortLabel: '32K', detail: '32,768 tok' },
        { value: 'budget_64k', label: 'Max · 64K', shortLabel: '64K', detail: '65,536 tok' },
      ],
      defaultValue: 'budget_16k',
    }
  }
  if (idLower.includes('gpt-5') || idLower.includes('o3') || idLower.includes('o4') || idLower.includes('codex')) {
    return {
      kind: 'openai_effort',
      labelKey: 'reasoning.openaiTitle',
      options: [
        { value: 'minimal', label: 'Minimal', shortLabel: 'Min' },
        { value: 'low', label: 'Low', shortLabel: 'Low' },
        { value: 'medium', label: 'Medium', shortLabel: 'Med' },
        { value: 'high', label: 'High', shortLabel: 'High' },
        { value: 'xhigh', label: 'Extra High', shortLabel: 'xHigh' },
      ],
      defaultValue: 'medium',
    }
  }
  if (idLower.includes('gemini-2.5') || idLower.includes('gemini-3')) {
    return {
      kind: 'gemini_thinking',
      labelKey: 'reasoning.geminiTitle',
      options: [
        { value: 'off', label: 'Off', shortLabel: 'Off' },
        { value: 'low', label: 'Low', shortLabel: 'Low' },
        { value: 'medium', label: 'Medium', shortLabel: 'Med' },
        { value: 'high', label: 'High', shortLabel: 'High' },
        { value: 'dynamic', label: 'Dynamic', shortLabel: 'Dyn' },
      ],
      defaultValue: 'dynamic',
    }
  }
  if (idLower.includes('deepseek')) {
    return {
      kind: 'deepseek_toggle',
      labelKey: 'reasoning.deepseekTitle',
      options: [
        { value: 'off', label: 'Off', shortLabel: 'Off' },
        { value: 'on', label: 'On', shortLabel: 'On' },
      ],
      defaultValue: 'on',
    }
  }

  return { kind: 'fixed', labelKey: 'reasoning.fixedTitle', options: [], defaultValue: null }
}

function formatLevelOption(value: string, kind: ReasoningVendorKind): ReasoningOptionItem {
  const lower = value.toLowerCase()
  const labels: Record<string, { label: string; shortLabel: string; detail?: string }> = {
    off: { label: 'Off', shortLabel: 'Off' },
    on: { label: 'On', shortLabel: 'On' },
    minimal: { label: 'Minimal', shortLabel: 'Min' },
    low: { label: 'Low', shortLabel: 'Low', detail: kind === 'claude_thinking' ? '4K budget' : undefined },
    medium: { label: 'Medium', shortLabel: 'Med', detail: kind === 'claude_thinking' ? '16K budget' : undefined },
    high: { label: 'High', shortLabel: 'High', detail: kind === 'claude_thinking' ? '32K budget' : undefined },
    max: { label: 'Max', shortLabel: 'Max', detail: kind === 'claude_thinking' ? '64K budget' : undefined },
    xhigh: { label: 'Extra High', shortLabel: 'xHigh' },
    dynamic: { label: 'Dynamic', shortLabel: 'Dyn' },
    budget_4k: { label: 'Low · 4K', shortLabel: '4K', detail: '4,096 tok' },
    budget_8k: { label: '8K', shortLabel: '8K', detail: '8,192 tok' },
    budget_16k: { label: 'Med · 16K', shortLabel: '16K', detail: '16,384 tok' },
    budget_32k: { label: 'High · 32K', shortLabel: '32K', detail: '32,768 tok' },
    budget_64k: { label: 'Max · 64K', shortLabel: '64K', detail: '65,536 tok' },
  }
  const hit = labels[lower]
  return hit ? { value, ...hit } : { value, label: value, shortLabel: value }
}
