// Thin compatibility adapter over D47-3/D47-4 single-source-of-truth `vendorReasoning.ts` (zero duplication).
import type { ModelDescriptor } from '@hexagon/protocol-ts'
import {
  resolveVendorReasoning,
  type VendorReasoningFamily,
  type VendorReasoningTier,
} from './vendorReasoning'

export type ReasoningVendorKind =
  | 'openai_effort'
  | 'claude_thinking'
  | 'gemini_thinking'
  | 'deepseek_toggle'
  | 'qwen_thinking'
  | 'fixed'

export type ReasoningOptionItem = VendorReasoningTier

export interface VendorReasoningSpec {
  kind: ReasoningVendorKind
  labelKey: string
  options: ReasoningOptionItem[]
  defaultValue: string | null
}

function familyToLegacyKind(family: VendorReasoningFamily): ReasoningVendorKind {
  switch (family) {
    case 'openai':
      return 'openai_effort'
    case 'anthropic':
      return 'claude_thinking'
    case 'google':
      return 'gemini_thinking'
    case 'deepseek':
      return 'deepseek_toggle'
    case 'qwen':
      return 'qwen_thinking'
    default:
      return 'fixed'
  }
}

export function resolveVendorReasoningSpec(
  model: Pick<ModelDescriptor, 'id' | 'effort_spec'> | undefined,
  backendHint?: string | null,
): VendorReasoningSpec {
  const spec = resolveVendorReasoning(model, backendHint)
  return {
    kind: spec.supported ? familyToLegacyKind(spec.family) : 'fixed',
    labelKey: spec.labelKey,
    options: spec.tiers,
    defaultValue: spec.defaultValue,
  }
}
