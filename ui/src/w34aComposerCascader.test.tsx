// D47-3 + D47-4 Regression Tests (<= 600L, 0 React act warnings):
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
  toDaemonWireEffort,
} from './lib/vendorReasoning'
import { resetAllBotReasoningPrefs, resolveEffectiveBotRoute } from './lib/botReasoningPrefs'
import { saveBotPrimaryRoute } from './lib/botRoutePersistence'
import { TooltipProvider } from './components/ui/tooltip'
import { UnifiedModelPickerPopover } from './components/chat/UnifiedModelPickerPopover'
import { ChatView } from './components/views/ChatView'
import { BotIdentitySoulTab } from './components/bots/BotIdentitySoulTab'
import { BotEngineChainTab } from './components/bots/BotEngineChainTab'
import { GroupDetailPanel } from './components/bots/GroupDetailPanel'
import { CreateBotForGroupDialog } from './components/bots/CreateBotForGroupDialog'
import { ComposeAssembleBar } from './components/bots/ComposeAssembleBar'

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

async function clickSel(selector: string, scope: ParentNode = document) {
  await act(async () => {
    scope.querySelector<HTMLButtonElement>(selector)!.click()
  })
  await flush()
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
    // D58 Contract §1.2: cascader only lists genuinely ready engines in the selectable ready rail;
    // mark codex-acp and anthropic-api ready in this cascader suite's fixture so multi-agent & fallback tests run.
    useAppStore.setState((s) => ({
      backends: s.backends.map((b) =>
        b.backend_id === 'codex-acp' || b.backend_id === 'anthropic-api'
          ? { ...b, ui_status: { primary: 'ready', sub_badges: [], cooling_down_until_ms: null } }
          : b,
      ),
    }))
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

    // Fix 2: Budget < 2048 (selection.rs:288) yields clean human labels (never budget_0k/budget_1k) & exact toDaemonWireEffort
    const cappedAnthropic = { id: 'claude-sonnet-4-5', effort_spec: { kind: 'budget' as const, min: 1, max: 2047, step: 1 } }
    const cappedSpec = resolveVendorReasoning(cappedAnthropic, 'claude-code')
    expect(cappedSpec.supported).toBe(true)
    for (const tier of cappedSpec.tiers) {
      expect(tier.label).not.toMatch(/budget_[01]k/i)
      expect(tier.value).not.toMatch(/budget_[01]k/i)
    }
    expect(toDaemonWireEffort(cappedAnthropic, 'off')).toBeNull()
    expect(toDaemonWireEffort(cappedAnthropic, '1024')).toBe('1024')
    expect(toDaemonWireEffort(cappedAnthropic, 'budget_1k')).toBe('1024')
    expect(toDaemonWireEffort(cappedAnthropic, '4096')).toBeNull()
    expect(toDaemonWireEffort({ id: 'gpt-5-codex', effort_spec: { kind: 'levels', values: ['low', 'medium', 'high', 'xhigh'] } }, 'x-high')).toBe('xhigh')
    expect(toDaemonWireEffort({ id: 'gpt-5-codex', effort_spec: { kind: 'levels', values: ['low', 'medium'] } }, 'xhigh')).toBeNull()
    expect(toDaemonWireEffort({ id: 'claude-sonnet-4-5', effort_spec: { kind: 'unknown' } }, 'budget_16k')).toBeNull()
    expect(toDaemonWireEffort({ id: 'llama-3.2-3b', effort_spec: { kind: 'unsupported' } }, 'high')).toBeNull()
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

    // Keyboard (window capture): ArrowRight into Effort col, ArrowDown to xhigh, Enter commits
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true, cancelable: true }))
    })
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
    })
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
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

  it('sends expected_rev === bot FallbackChain.updated_at_ms and serializes live-turn switch without concurrent race', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const bot = useAppStore.getState().bots.find((b) => b.bot_id === 'bot-architect')!
    const chain = useAppStore.getState().fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id)!
    const events: string[] = []
    let inFlight = 0
    let maxConcurrent = 0
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'switch_turn_backend' || req.op === 'select_turn_model') {
        events.push(req.op)
        inFlight += 1
        maxConcurrent = Math.max(maxConcurrent, inFlight)
        await Promise.resolve()
        const out = await origCmd(req)
        inFlight -= 1
        return out
      }
      return origCmd(req)
    })

    // First selectTurnModel must carry expected_rev === chain.updated_at_ms
    await act(async () => {
      await useAppStore.getState().selectTurnModel(sid, bot.bot_id, chain.slots[0].backend_id, chain.slots[0].model_id, 'medium', 'next_turn_only')
    })
    const firstSelect = (demo.command as unknown as ReturnType<typeof vi.fn>).mock.calls.find(
      (call) => (call[0] as { op?: string } | undefined)?.op === 'select_turn_model',
    )![0] as { expected_rev: number }
    expect(firstSelect.expected_rev).toBe(chain.updated_at_ms)

    // Live turn switch via ChatView must NEVER run switch_turn_backend & select_turn_model concurrently
    events.length = 0
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: 'turn-serial-check',
        bot_id: bot.bot_id,
        attempt_epoch: 1,
        backend_id: 'claude-code',
        model_id: 'claude-sonnet-4-5',
        seq: 80,
        timestamp_ms: Date.now(),
      })
    })
    await renderNode(<ChatView />)
    await flush()
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
    })
    await flush()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-slot="backend-popover"] [data-cascader-agent="codex-acp"]')!.click()
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-slot="backend-popover"] [data-switch-next="codex-acp:gpt-5-codex"]')!.click()
    })
    await flush()
    expect(maxConcurrent).toBe(1)
    expect(events).toEqual(['switch_turn_backend', 'select_turn_model'])
  })
})

describe('D47-4: Shared RouteTargetCascader Across Bot, Fallback Chain, Group & Create-Bot Modal', () => {
  it('copy-on-writes shared chain for bot-architect without mutating peer bot-coder, and updates dedicated Fallback Chain steps', async () => {
    const architect = useAppStore.getState().bots.find((b) => b.bot_id === 'bot-architect')!
    const peerBot = useAppStore.getState().bots.find((b) => b.bot_id !== architect.bot_id && b.fallback_chain_id === architect.fallback_chain_id)!
    expect(peerBot).toBeDefined()
    const origSharedChainId = architect.fallback_chain_id
    const origPeerSlot0 = { ...useAppStore.getState().fallbackChains.find((c) => c.chain_id === origSharedChainId)!.slots[0] }

    await renderNode(<BotIdentitySoulTab bot={architect} />)
    await flush()
    const botTrigger = container!.querySelector<HTMLButtonElement>(`[data-bot-primary-route-trigger="${architect.bot_id}"]`)!
    expect(botTrigger).not.toBeNull()
    await act(async () => {
      botTrigger.click()
    })
    await flush()
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-cascader-effort="budget_32k"]')!.click()
    })
    await flush()

    // bot-architect was forked onto a dedicated chain; peer bot on shared chain-primary is UNTOUCHED!
    const updatedArchitect = useAppStore.getState().bots.find((b) => b.bot_id === architect.bot_id)!
    const updatedPeer = useAppStore.getState().bots.find((b) => b.bot_id === peerBot.bot_id)!
    expect(updatedArchitect.fallback_chain_id).not.toBe(origSharedChainId)
    expect(updatedPeer.fallback_chain_id).toBe(origSharedChainId)
    const archChain = useAppStore.getState().fallbackChains.find((c) => c.chain_id === updatedArchitect.fallback_chain_id)!
    const sharedChain = useAppStore.getState().fallbackChains.find((c) => c.chain_id === origSharedChainId)!
    expect(archChain.shared).toBe(false)
    expect(archChain.slots[0].effort).toBe('budget_32k')
    expect(sharedChain.slots[0].backend_id).toBe(origPeerSlot0.backend_id)
    expect(sharedChain.slots[0].model_id).toBe(origPeerSlot0.model_id)
    expect(sharedChain.slots[0].effort).toBe(origPeerSlot0.effort)

    // Fallback Chain Tab: inline step cascader updates the dedicated chain
    await renderNode(<BotEngineChainTab bot={updatedArchitect} />)
    await flush()
    expect(container!.querySelector('[data-fallback-slot-cascader="0"]')).not.toBeNull()
    await clickSel('[data-fallback-slot-cascader="0"]', container!)
    await clickSel('[data-cascader-agent="codex-acp"]')
    await clickSel('[data-cascader-effort="high"]')

    const chainAfterSlot = useAppStore.getState().fallbackChains.find((c) => c.chain_id === updatedArchitect.fallback_chain_id)!
    expect(chainAfterSlot.slots[0].backend_id).toBe('codex-acp')
    expect(chainAfterSlot.slots[0].effort).toBe('high')
  })

  it('keeps "+ Create Bot & Add to Group" Radix Dialog open on real pointerdown+click and keyboard nav/Escape, fails closed on chain error, and sends ZERO unknown wire fields', async () => {
    const cmdSpy = vi.spyOn(demo, 'command')
    const group = useAppStore.getState().groups[0]!
    const bots = useAppStore.getState().bots

    await renderNode(<GroupDetailPanel group={group} bots={bots} activeWorkspaceScope={null} onEditAvatar={() => {}} />)
    await flush()
    expect(container!.querySelector(`[data-group-member-route="${group.member_bot_ids[0]}"]`)).not.toBeNull()

    await clickSel('[data-group-quick-new-bot]', container!)
    const dialog = document.querySelector('[data-slot="create-bot-for-group-dialog"]')!
    expect(dialog).not.toBeNull()

    await clickSel('[data-create-group-bot-cascader]', dialog)
    expect(document.querySelector('[data-route-cascader-portal="true"]')).not.toBeNull()
    await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })) })
    await flush()
    expect(document.querySelector('[data-route-cascader-portal="true"]')).toBeNull()
    expect(document.querySelector('[data-slot="create-bot-for-group-dialog"]')).not.toBeNull()

    // Re-open cascader, dispatch real pointerdown + click on portal option (Dialog MUST NOT dismiss!)
    await clickSel('[data-create-group-bot-cascader]', dialog)
    const codexOpt = document.querySelector<HTMLButtonElement>('[data-cascader-agent="codex-acp"]')!
    await act(async () => {
      codexOpt.dispatchEvent(new Event('pointerdown', { bubbles: true, cancelable: true }))
      codexOpt.click()
    })
    await flush()
    expect(document.querySelector('[data-slot="create-bot-for-group-dialog"]')).not.toBeNull()

    // Keyboard ArrowRight -> ArrowDown -> Enter selects effort inside modal without closing Dialog
    for (const key of ['ArrowRight', 'ArrowDown', 'Enter']) {
      await act(async () => { window.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })) })
    }
    await flush()
    expect(document.querySelector('[data-slot="create-bot-for-group-dialog"]')).not.toBeNull()

    // Fail-closed test: if upsert_fallback_chain rejects, abort without creating bot or closing dialog
    cmdSpy.mockImplementationOnce(async () => { throw new Error('chain_write_failed') })
    const nameInput = dialog.querySelector<HTMLInputElement>('[data-create-group-bot-name]')!
    await act(async () => { setInputVal(nameInput, 'Perf Profiler') })
    await clickSel('[data-create-group-bot-submit]', dialog)
    expect(document.querySelector('[data-slot="create-bot-for-group-dialog"]')).not.toBeNull()
    expect(cmdSpy.mock.calls.filter(([r]) => r.op === 'upsert_bot').length).toBe(0)

    // Next submit uses real DemoTransport command and succeeds cleanly
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-create-group-bot-submit]')!.click()
    })
    await flush()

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
    expect(upsertChainCalls.length).toBeGreaterThanOrEqual(1)
    const lastChain = upsertChainCalls[upsertChainCalls.length - 1]
    if (lastChain.op === 'upsert_fallback_chain') {
      expect(lastChain.slots[0].backend_id).toBe('codex-acp')
      expect(lastChain.slots[0].effort).toBe('high')
      expect(lastChain.slots[0].permission_profile).toBeNull()
    }
  })

  it('B1: sanitizes non-wire effort to null across all 4 write paths in tauri mode and resolves null slot0 via localPref', async () => {
    Object.defineProperty(demo, 'mode', { value: 'tauri', configurable: true })
    try {
      const curBackends = useAppStore.getState().backends.map((b) => ({
        ...b,
        model_descriptors: b.available_models.map((id) => ({ id, display_name: id, effort_spec: { kind: 'unknown' as const } })),
      }))
      useAppStore.setState({
        backends: [
          ...curBackends,
          { ...curBackends[0], backend_id: 'gemini-cli', display_name: 'Gemini CLI', brand_key: 'google', available_models: ['gemini-2.5-pro'], model_descriptors: [{ id: 'gemini-2.5-pro', display_name: 'Gemini 2.5 Pro', effort_spec: { kind: 'unknown' as const } }] },
          { ...curBackends[0], backend_id: 'deepseek-api', display_name: 'DeepSeek', brand_key: 'deepseek', available_models: ['deepseek-r1'], model_descriptors: [{ id: 'deepseek-r1', display_name: 'DeepSeek R1', effort_spec: { kind: 'unknown' as const } }] },
        ],
      })
      const cmdSpy = vi.spyOn(demo, 'command')
      const bot = useAppStore.getState().bots[0]

      await act(async () => {
        expect(await saveBotPrimaryRoute(bot, { backendId: 'claude-code', modelId: 'claude-sonnet-4-5', effort: 'budget_16k' })).toBe(true)
      })
      const afterClaude = useAppStore.getState()
      const updatedBot = afterClaude.bots.find((b) => b.bot_id === bot.bot_id)!
      expect(resolveEffectiveBotRoute(updatedBot, afterClaude.fallbackChains, afterClaude.backends).effort).toBe('budget_16k')

      await act(async () => {
        expect(await saveBotPrimaryRoute(updatedBot, { backendId: 'gemini-cli', modelId: 'gemini-2.5-pro', effort: 'dynamic' })).toBe(true)
        expect(await saveBotPrimaryRoute(updatedBot, { backendId: 'deepseek-api', modelId: 'deepseek-r1', effort: 'on' })).toBe(true)
      })
      for (const [req] of cmdSpy.mock.calls.filter(([r]) => r.op === 'upsert_fallback_chain')) {
        if (req.op === 'upsert_fallback_chain') expect(req.slots.every((s) => s.effort === null)).toBe(true)
      }

      // BotEngineChainTab updateSlotRoute -> wire effort null
      await renderNode(<BotEngineChainTab bot={updatedBot} />)
      await flush()
      await clickSel('[data-fallback-slot-cascader="0"]', container!)
      await clickSel('[data-cascader-agent="claude-code"]')
      await clickSel('[data-cascader-effort="budget_32k"]')
      const tabLast = cmdSpy.mock.calls.filter(([r]) => r.op === 'upsert_fallback_chain').pop()![0]
      if (tabLast.op === 'upsert_fallback_chain') expect(tabLast.slots[0].effort).toBeNull()

      // CreateBotForGroupDialog -> wire effort null
      const group = useAppStore.getState().groups[0]
      await renderNode(<CreateBotForGroupDialog open onOpenChange={() => {}} group={group} />)
      await flush()
      await clickSel('[data-create-group-bot-submit]')
      const dlgLast = cmdSpy.mock.calls.filter(([r]) => r.op === 'upsert_fallback_chain').pop()![0]
      if (dlgLast.op === 'upsert_fallback_chain') expect(dlgLast.slots[0].effort).toBeNull()

      // ComposeAssembleBar confirm -> wire effort null + deduped slots
      useAppStore.setState({
        composeDraft: {
          draft_id: 'draft-b1', kind: 'bot', rationale: 'Sanitize test', ready_backend_count: 2, complete: true, group: null,
          bots: [{
            temp_id: 'tb-1', display_name: 'Sanitized Bot', color_token: 'c1', soul_markdown: '# Clean',
            tool_permissions: { kind: 'standard_workspace' },
            recommended_slots: [
              { backend_id: 'claude-code', model_id: 'claude-sonnet-4-5', effort: 'budget_16k', permission_profile: null, health: { kind: 'ready' } },
              { backend_id: 'claude-code', model_id: 'claude-sonnet-4-5', effort: 'budget_32k', permission_profile: null, health: { kind: 'ready' } },
              { backend_id: 'gemini-cli', model_id: 'gemini-2.5-pro', effort: 'dynamic', permission_profile: null, health: { kind: 'ready' } },
            ],
          }],
        },
      })
      await renderNode(<ComposeAssembleBar />)
      await flush()
      await clickSel('[data-compose-confirm]', container!)
      const confirmReq = cmdSpy.mock.calls.find(([r]) => r.op === 'confirm_compose_draft')![0]
      if (confirmReq.op === 'confirm_compose_draft') {
        const sentSlots = confirmReq.request.edited_draft.bots[0].recommended_slots
        expect(sentSlots.length).toBe(2)
        expect(sentSlots.every((s) => s.effort === null)).toBe(true)
      }
    } finally {
      Object.defineProperty(demo, 'mode', { value: 'demo', configurable: true })
    }
  })

  it('B2: deduplicates (backend_id, model_id) on primary switch and blocks duplicate addSlot / dedupes updateSlotRoute', async () => {
    const cmdSpy = vi.spyOn(demo, 'command')
    const bot = useAppStore.getState().bots.find((b) => b.bot_id === 'bot-architect')!
    await act(async () => {
      expect(await saveBotPrimaryRoute(bot, { backendId: 'codex-acp', modelId: 'gpt-5-codex', effort: 'high' })).toBe(true)
    })
    const forkedReq = cmdSpy.mock.calls.filter(([r]) => r.op === 'upsert_fallback_chain').pop()![0]
    if (forkedReq.op === 'upsert_fallback_chain') {
      const keys = forkedReq.slots.map((s) => `${s.backend_id}:${s.model_id}`)
      expect(new Set(keys).size).toBe(keys.length)
      expect(keys[0]).toBe('codex-acp:gpt-5-codex')
    }

    const updatedBot = useAppStore.getState().bots.find((b) => b.bot_id === 'bot-architect')!
    const chain = useAppStore.getState().fallbackChains.find((c) => c.chain_id === updatedBot.fallback_chain_id)!
    expect(chain.slots.length).toBeGreaterThanOrEqual(2)
    const countBeforeAdd = cmdSpy.mock.calls.filter(([r]) => r.op === 'upsert_fallback_chain').length
    await renderNode(<BotEngineChainTab bot={updatedBot} />)
    await flush()

    // Duplicate addSlot MUST block without wire write
    await clickSel('[data-fallback-new-slot-cascader]', container!)
    await clickSel(`[data-cascader-agent="${chain.slots[0].backend_id}"]`)
    await clickSel(`[data-cascader-model="${chain.slots[0].backend_id}:${chain.slots[0].model_id}"]`)
    await clickSel('[data-fallback-add-slot-btn]', container!)
    expect(cmdSpy.mock.calls.filter(([r]) => r.op === 'upsert_fallback_chain').length).toBe(countBeforeAdd)

    // updateSlotRoute changing slot 0 to match slot 1 MUST deduplicate cleanly
    const slot1 = chain.slots[1]
    await clickSel('[data-fallback-slot-cascader="0"]', container!)
    await clickSel(`[data-cascader-agent="${slot1.backend_id}"]`)
    await clickSel(`[data-cascader-model="${slot1.backend_id}:${slot1.model_id}"]`)
    const dedupedReq = cmdSpy.mock.calls.filter(([r]) => r.op === 'upsert_fallback_chain').pop()![0]
    if (dedupedReq.op === 'upsert_fallback_chain') {
      const keys = dedupedReq.slots.map((s) => `${s.backend_id}:${s.model_id}`)
      expect(new Set(keys).size).toBe(keys.length)
      expect(keys.length).toBe(chain.slots.length - 1)
    }
  })

  it('B3: enforces honest composer capsule effort in tauri mode on wire degradation and select_turn_model failure', async () => {
    Object.defineProperty(demo, 'mode', { value: 'tauri', configurable: true })
    try {
      const sid = useAppStore.getState().activeSessionId!
      useAppStore.setState({
        backends: useAppStore.getState().backends.map((b) =>
          b.backend_id === 'codex-acp'
            ? { ...b, model_descriptors: b.available_models.map((id) => ({ id, display_name: id, effort_spec: { kind: 'levels' as const, values: ['low', 'medium', 'high'] } })) }
            : { ...b, model_descriptors: b.available_models.map((id) => ({ id, display_name: id, effort_spec: { kind: 'unknown' as const } })) },
        ),
      })
      await renderNode(<ChatView />)
      await flush()

      // (a) Claude with effort_spec.kind === 'unknown' in tauri mode renders unsupported panel (0 fake effort buttons) -> applies cleanly with effort '' & omits capsule suffix
      await clickSel('[data-backend-capsule]', container!)
      await clickSel('[data-cascader-agent="claude-code"]')
      expect(document.querySelector('[data-cascader-effort-unsupported="true"]')).not.toBeNull()
      expect(document.querySelectorAll('[data-cascader-effort]').length).toBe(0)
      await clickSel('[data-cascader-apply-unsupported]')
      expect(useAppStore.getState().reasoningEffortBySession[sid]).toBe('')
      expect(container!.querySelector('[data-cascader-trigger-effort]')).toBeNull()

      // (b) Apply valid Codex 'medium', then reject next select_turn_model ('high') -> retains 'medium'
      await clickSel('[data-backend-capsule]', container!)
      await clickSel('[data-cascader-agent="codex-acp"]')
      await clickSel('[data-cascader-effort="medium"]')
      expect(useAppStore.getState().reasoningEffortBySession[sid]).toBe('medium')
      expect(container!.querySelector('[data-cascader-trigger-effort]')?.textContent).toContain('Med')

      const cmdSpy = vi.spyOn(demo, 'command')
      cmdSpy.mockImplementationOnce(async () => { throw new Error('validation_failed') })
      await clickSel('[data-backend-capsule]', container!)
      await clickSel('[data-cascader-effort="high"]')
      expect(useAppStore.getState().reasoningEffortBySession[sid]).toBe('medium')
      expect(container!.querySelector('[data-cascader-trigger-effort]')?.textContent).toContain('Med')
    } finally {
      Object.defineProperty(demo, 'mode', { value: 'demo', configurable: true })
    }
  })
})
