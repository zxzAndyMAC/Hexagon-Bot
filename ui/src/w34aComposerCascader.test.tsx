// D47-3 + D47-4 Regression Tests (<= 450L, 0 React act warnings):
// - Pure vendorReasoning taxonomy across all 5 vendor families + honest unsupported state
// - Chat Composer 3-column cascading popover (26px capsule w/ & w/o effort, portal clamping, keyboard nav, real wire select_turn_model, archived guard)
// - Bot Detail, Fallback Chain steps, Group Member Routes, and "+ Create Bot & Add to Group" Radix Dialog
//   (Escape isolation inside Dialog + zero unknown JSON keys on upsert_bot / upsert_group wire payloads).
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import i18n from './i18n'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import {
  formatEffortCapsuleLabel,
  normalizeReasoningEffort,
  resolveVendorReasoning,
} from './lib/vendorReasoning'
import { resetAllBotReasoningPrefs } from './lib/botReasoningPrefs'
import { TooltipProvider } from './components/ui/tooltip'
import { UnifiedModelPickerPopover } from './components/chat/UnifiedModelPickerPopover'
import { BotIdentitySoulTab } from './components/bots/BotIdentitySoulTab'
import { BotEngineChainTab } from './components/bots/BotEngineChainTab'
import { GroupDetailPanel } from './components/bots/GroupDetailPanel'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function renderNode(node: ReactNode) {
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
}

async function flush() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
  })
}

function setInputVal(el: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
  setter.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
}

beforeEach(async () => {
  resetAllBotReasoningPrefs()
  await i18n.changeLanguage('en')
  demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  resetAllBotReasoningPrefs()
})

describe('D47-3/4 Core: vendorReasoning pure metadata', () => {
  it('resolves authentic vendor-native reasoning tiers for all 5 families and honest unsupported state', () => {
    const openai = resolveVendorReasoning({ id: 'gpt-5-codex' }, 'codex-acp')
    expect(openai.supported).toBe(true)
    expect(openai.family).toBe('openai')
    expect(openai.tiers.map((t) => t.value)).toEqual(['minimal', 'low', 'medium', 'high', 'xhigh'])

    const claude = resolveVendorReasoning({ id: 'claude-sonnet-4-5' }, 'claude-code')
    expect(claude.supported).toBe(true)
    expect(claude.family).toBe('anthropic')
    expect(claude.tiers.map((t) => t.value)).toEqual(['off', 'budget_4k', 'budget_16k', 'budget_32k', 'budget_64k'])
    expect(formatEffortCapsuleLabel(claude, 'budget_32k')).toBe('32K')

    const gemini = resolveVendorReasoning({ id: 'gemini-2.5-pro' }, 'gemini-cli')
    expect(gemini.supported).toBe(true)
    expect(gemini.family).toBe('google')
    expect(gemini.tiers.map((t) => t.value)).toEqual(['off', 'low', 'medium', 'high', 'dynamic'])

    const deepseek = resolveVendorReasoning({ id: 'deepseek-r1' }, 'deepseek')
    expect(deepseek.supported).toBe(true)
    expect(deepseek.family).toBe('deepseek')
    expect(deepseek.tiers.map((t) => t.value)).toEqual(['on', 'off'])

    const qwen = resolveVendorReasoning({ id: 'qwen3-coder-plus' }, 'bailian')
    expect(qwen.supported).toBe(true)
    expect(qwen.family).toBe('qwen')
    expect(qwen.tiers.map((t) => t.value)).toEqual(['off', 'budget_8k', 'budget_16k', 'budget_32k'])

    // Honest unsupported model: NEVER fabricates fake reasoning tiers
    const unsupported = resolveVendorReasoning({ id: 'llama-3.2-3b', effort_spec: { kind: 'unsupported' } }, 'ollama')
    expect(unsupported.supported).toBe(false)
    expect(unsupported.tiers).toEqual([])
    expect(normalizeReasoningEffort(unsupported, 'high')).toBeNull()
    expect(formatEffortCapsuleLabel(unsupported, 'high')).toBeNull()
  })
})

describe('D47-3: Chat Composer 3-Column Cascading Popover', () => {
  it('renders 26px capsule with effort when supported, omits effort suffix when unsupported, navigates via keyboard, and dispatches select_turn_model', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const backends = useAppStore.getState().backends
    const claudeBackend = backends.find((b) => b.backend_id === 'claude-code')!
    const onSelect = vi.fn(async (backendId: string, modelId: string, policy: 'next_turn_only' | 'abort_and_handoff', effort?: string | null) => {
      await useAppStore.getState().selectTurnModel(sid, 'bot-architect', backendId, modelId, effort ?? null, policy)
    })

    let isOpen = false
    const renderPicker = async (model: string, open: boolean, disabled = false) => {
      isOpen = open
      await renderNode(
        <UnifiedModelPickerPopover
          sessionId={sid}
          backends={[
            ...backends,
            {
              ...claudeBackend,
              backend_id: 'ollama-local',
              display_name: 'Ollama Local',
              kind: 'direct_llm',
              brand_key: 'ollama',
              available_models: ['llama-3.2-3b'],
              model_descriptors: [{ id: 'llama-3.2-3b', display_name: 'Llama 3.2 3B', effort_spec: { kind: 'unsupported' } }],
            },
          ]}
          activeBackend={model === 'llama-3.2-3b' ? { ...claudeBackend, backend_id: 'ollama-local', display_name: 'Ollama Local', brand_key: 'ollama', available_models: ['llama-3.2-3b'], model_descriptors: [{ id: 'llama-3.2-3b', display_name: 'Llama 3.2 3B', effort_spec: { kind: 'unsupported' } }] } : claudeBackend}
          activeModel={model}
          liveTurnActive={false}
          disabled={disabled}
          open={isOpen}
          onOpenChange={(next) => {
            isOpen = next
          }}
          onSelect={onSelect}
        />,
      )
    }

    await renderPicker('claude-sonnet-4-5', false)
    const capsule = container!.querySelector<HTMLButtonElement>('[data-backend-capsule]')!
    expect(capsule).not.toBeNull()
    expect(capsule.className).toContain('h-[26px]')
    expect(capsule.querySelector('[data-cascader-trigger-effort]')?.textContent).toContain('16K')

    // Unsupported model omits `· Effort` suffix cleanly
    await renderPicker('llama-3.2-3b', false)
    expect(container!.querySelector('[data-backend-capsule] [data-cascader-trigger-effort]')).toBeNull()

    // Open portal popover and navigate across columns with keyboard (ArrowLeft -> Agent, ArrowRight -> Model, ArrowRight -> Effort, ArrowDown, Enter)
    await renderPicker('claude-sonnet-4-5', true)
    await flush()
    const portal = document.querySelector<HTMLDivElement>('[data-slot="backend-popover"]')!
    expect(portal).not.toBeNull()
    expect(portal.parentElement).toBe(document.body)
    expect(portal.className).toContain('pointer-events-auto')

    // Click Codex in Col 1 -> Col 2 shows Codex models -> Col 3 shows OpenAI xhigh tier
    await act(async () => {
      portal.querySelector<HTMLButtonElement>('[data-cascader-agent="codex-acp"]')!.click()
    })
    await flush()
    expect(portal.querySelector('[data-cascader-effort="xhigh"]')).not.toBeNull()

    // Keyboard: ArrowRight into Effort col, ArrowDown to xhigh, Enter commits
    await act(async () => {
      portal.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true }))
    })
    await act(async () => {
      portal.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
      portal.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
    })
    await act(async () => {
      portal.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    await flush()

    expect(onSelect).toHaveBeenCalledTimes(1)
    expect(onSelect.mock.calls[0][0]).toBe('codex-acp')
    expect(onSelect.mock.calls[0][3]).toBe('xhigh')
    const resolved = useAppStore.getState().activeModelSelectionBySession[sid]
    expect(resolved?.next_turn_backend_id).toBe('codex-acp')
    expect(resolved?.next_turn_effort).toBe('xhigh')

    // Archived session disables trigger
    await act(async () => {
      await useAppStore.getState().updateSessionMeta(sid, { archived: true })
    })
    await renderPicker('claude-sonnet-4-5', false)
    expect(container!.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.disabled).toBe(true)
  })
})

describe('D47-4: Shared RouteTargetCascader Across Bot, Fallback Chain, Group & Create-Bot Modal', () => {
  it('updates Bot primary route and Fallback Chain steps natively on FallbackSlot.effort', async () => {
    const bot = useAppStore.getState().bots[0]!

    await renderNode(<BotIdentitySoulTab bot={bot} />)
    await flush()
    const botTrigger = container!.querySelector<HTMLButtonElement>(`[data-bot-primary-route-trigger="${bot.bot_id}"]`)!
    expect(botTrigger).not.toBeNull()
    await act(async () => {
      botTrigger.click()
    })
    await flush()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-cascader-effort="budget_32k"]')!.click()
    })
    await flush()

    const chainAfterBot = useAppStore.getState().fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)!
    expect(chainAfterBot.slots[0].effort).toBe('budget_32k')

    // Fallback Chain Tab: inline step cascader + Add step cascader
    await renderNode(<BotEngineChainTab bot={bot} />)
    await flush()
    const slot0Trigger = container!.querySelector<HTMLButtonElement>('[data-fallback-slot-cascader="0"]')!
    expect(slot0Trigger).not.toBeNull()
    await act(async () => {
      slot0Trigger.click()
    })
    await flush()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-cascader-agent="codex-acp"]')!.click()
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-cascader-effort="high"]')!.click()
    })
    await flush()

    const chainAfterSlot = useAppStore.getState().fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)!
    expect(chainAfterSlot.slots[0].backend_id).toBe('codex-acp')
    expect(chainAfterSlot.slots[0].effort).toBe('high')
  })

  it('isolates Escape inside "+ Create Bot & Add to Group" Radix Dialog and sends ZERO unknown wire fields on upsert_bot / upsert_group', async () => {
    const cmdSpy = vi.spyOn(demo, 'command')
    const group = useAppStore.getState().groups[0]!
    const bots = useAppStore.getState().bots

    await renderNode(
      <GroupDetailPanel
        group={group}
        bots={bots}
        activeWorkspaceScope={null}
        onEditAvatar={() => {}}
      />,
    )
    await flush()

    // Group member routes reuse RouteTargetCascader
    expect(container!.querySelector(`[data-group-member-route="${group.member_bot_ids[0]}"]`)).not.toBeNull()

    // Open "+ New Bot & Add" modal
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-group-quick-new-bot]')!.click()
    })
    await flush()
    const dialog = document.querySelector('[data-slot="create-bot-for-group-dialog"]')!
    expect(dialog).not.toBeNull()

    // Open RouteTargetCascader inside the Dialog
    const modalCascader = dialog.querySelector<HTMLButtonElement>('[data-create-group-bot-cascader]')!
    await act(async () => {
      modalCascader.click()
    })
    await flush()
    expect(document.querySelector('[data-route-cascader-portal="true"]')).not.toBeNull()

    // Escape closes ONLY the cascader popover — parent Dialog MUST stay open!
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    })
    await flush()
    expect(document.querySelector('[data-route-cascader-portal="true"]')).toBeNull()
    expect(document.querySelector('[data-slot="create-bot-for-group-dialog"]')).not.toBeNull()

    // Re-open cascader inside Dialog, pick Codex + high effort, fill Bot name, and submit
    await act(async () => {
      modalCascader.click()
    })
    await flush()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-cascader-agent="codex-acp"]')!.click()
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-cascader-effort="high"]')!.click()
    })
    await flush()

    const nameInput = dialog.querySelector<HTMLInputElement>('[data-create-group-bot-name]')!
    await act(async () => {
      setInputVal(nameInput, 'Perf Profiler')
    })
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-create-group-bot-submit]')!.click()
    })
    await flush()

    // Verify wire safety: ZERO unknown keys (e.g. `reasoning_effort` or `effort`) on `upsert_bot` / `upsert_group`
    const upsertBotCalls = cmdSpy.mock.calls.filter(([req]) => req.op === 'upsert_bot').map(([req]) => req as Record<string, unknown>)
    const upsertGroupCalls = cmdSpy.mock.calls.filter(([req]) => req.op === 'upsert_group').map(([req]) => req as Record<string, unknown>)
    const upsertChainCalls = cmdSpy.mock.calls.filter(([req]) => req.op === 'upsert_fallback_chain').map(([req]) => req)

    expect(upsertBotCalls.length).toBeGreaterThanOrEqual(1)
    for (const payload of upsertBotCalls) {
      expect('reasoning_effort' in payload).toBe(false)
      expect('effort' in payload).toBe(false)
    }
    expect(upsertGroupCalls.length).toBeGreaterThanOrEqual(1)
    for (const payload of upsertGroupCalls) {
      expect('reasoning_effort' in payload).toBe(false)
      expect('effort' in payload).toBe(false)
    }
    // Native `FallbackSlot.effort` IS persisted on the new bot's dedicated chain
    expect(upsertChainCalls.length).toBeGreaterThanOrEqual(1)
    const lastChain = upsertChainCalls[upsertChainCalls.length - 1]
    if (lastChain.op === 'upsert_fallback_chain') {
      expect(lastChain.slots[0].backend_id).toBe('codex-acp')
      expect(lastChain.slots[0].effort).toBe('high')
    }
  })
})
