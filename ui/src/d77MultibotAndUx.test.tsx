// D77-UI-MULTIBOT Comprehensive Regression Suite (All 7 Contract Test Groups · Zero act() Warnings)
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type {
  AgentBackendStatus,
  BackendUpdateInfo,
  Bot,
  FallbackChain,
  Group,
  NeedsYouEntry,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import { ChatComposer, MAX_SEND_MESSAGE_TEXT_BYTES } from '@/components/chat/ChatComposer'
import { GroupReplyTargetControl } from '@/components/chat/ChatComposerExtras'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { ChatView } from '@/components/views/ChatView'
import { NeedsYouView } from '@/components/views/NeedsYouView'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { EnginesToolbarAndUpdates } from '@/components/views/EnginesToolbarAndUpdates'
import { GeneralSettingsTab } from '@/components/settings/GeneralSettingsTab'
import { ToastHost } from '@/components/ToastHost'
import { TooltipProvider } from '@/components/ui/tooltip'
import { MAX_TEXT_DOCUMENT_BYTES, processIncomingAttachments } from '@/lib/attachments'
import {
  extractBotPrefixFromNotice,
  formatProtocolErrorMessage,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException } from '@/transport/client'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import jaLocale from '@/i18n/locales/ja.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import ptLocale from '@/i18n/locales/pt.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

async function setupDemoStore(lang: 'en' | 'zh-CN' = 'en') {
  await i18n.changeLanguage(lang)
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
}

async function mountNode(node: ReactNode) {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  host?.remove()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(
      <TooltipProvider delayDuration={0}>
        {node}
        <ToastHost />
      </TooltipProvider>,
    )
  })
  return host
}

function setTextareaValue(el: HTMLTextAreaElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value')!.set!
  setter.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
}

function makeBackend(
  overrides: Partial<AgentBackendStatus> & { backend_id: string; display_name: string },
): AgentBackendStatus {
  const base = useAppStore.getState().backends[0]!
  return {
    ...base,
    ...overrides,
    ui_status: overrides.ui_status ?? {
      primary: 'ready',
      sub_badges: [],
      cooling_down_until_ms: null,
    },
  }
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  host?.remove()
  host = null
  document.body.innerHTML = ''
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    settingsOpen: false,
    settingsActiveTab: 'general',
    activeView: 'chat',
    sessionErrors: {},
    groupReplyTargetBySession: {},
    activeModelSelectionBySession: {},
    needsYouEntries: [],
    ideOpenTabs: [],
    ideActivePath: null,
    ideContentByPath: {},
    ideDraftsByPath: {},
    ideShaByPath: {},
    workspaceFilesByKey: {},
    workspaceFilesErrorByKey: {},
    workspaceTreeVersionByScope: {},
  })
})

describe('D77-5 Group 1: @ mention member scoping, session reset & manual/pasted mention parsing', () => {
  it('excludes non-members from group @ popover, resets selectedMentions on switch, and parses manual/pasted @names while ignoring emails', async () => {
    await setupDemoStore('zh-CN')
    const st0 = useAppStore.getState()
    const baseBot = st0.bots[0]!
    const now = Date.now()
    const frontendBot: Bot = {
      ...baseBot,
      bot_id: 'bot-fe-qa',
      display_name: '前端设计师-QA',
    }
    const reviewerBot: Bot = {
      ...baseBot,
      bot_id: 'bot-rev-qa',
      display_name: '全栈审查师-QA',
    }
    const outsiderBot: Bot = {
      ...baseBot,
      bot_id: 'bot-outsider',
      display_name: 'Offline demo',
    }
    const qaGroup: Group = {
      group_id: 'grp-qa-duet',
      display_name: '双引擎协作工坊-QA',
      color_token: 'c2',
      member_bot_ids: [frontendBot.bot_id, reviewerBot.bot_id],
      policy: { routing_mode: { kind: 'mention_only' }, max_bot_hops: 3 },
      created_at_ms: now,
      updated_at_ms: now,
    }

    const onSend = vi.fn(async () => {})
    const sid1 = 'sess-grp-1'
    const sid2 = 'sess-grp-2'

    await act(async () => {
      useAppStore.setState({
        bots: [frontendBot, reviewerBot, outsiderBot],
        groups: [qaGroup],
        draftsBySession: { [sid1]: '', [sid2]: '' },
      })
    })

    const textareaRef = { current: null as HTMLTextAreaElement | null }
    const renderComposer = (sid: string) => (
      <ChatComposer
        sessionId={sid}
        mac={false}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={qaGroup}
        activeGroupMembers={[frontendBot, reviewerBot]}
        focusedGroupBot={null}
        activeBackend={useAppStore.getState().backends[0] ?? null}
        activeModel="default"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={textareaRef}
        onOpenFilePicker={() => {}}
        onSend={onSend}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />
    )

    const el = await mountNode(renderComposer(sid1))
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!

    // 1. Typing @ lists ONLY activeGroupMembers (never outsider "Offline demo")
    await act(async () => {
      setTextareaValue(textarea, '@')
    })
    const pop = el.querySelector<HTMLElement>('[data-slot="mention-popover"]')!
    expect(pop).not.toBeNull()
    expect(pop.querySelector('[data-mention-option="bot-fe-qa"]')).not.toBeNull()
    expect(pop.querySelector('[data-mention-option="bot-rev-qa"]')).not.toBeNull()
    expect(pop.querySelector('[data-mention-option="bot-outsider"]')).toBeNull()
    expect(pop.textContent).not.toContain('Offline demo')

    // Pick bot-fe-qa via popover so selectedMentions has bot-fe-qa
    await act(async () => {
      pop.querySelector<HTMLButtonElement>('[data-mention-option="bot-fe-qa"]')!.click()
    })

    // 2. Switching session resets selectedMentions so sending plain text on sid2 does NOT leak bot-fe-qa
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          {renderComposer(sid2)}
          <ToastHost />
        </TooltipProvider>,
      )
    })
    const textarea2 = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!
    await act(async () => {
      setTextareaValue(textarea2, 'Contact a@b.com or foo@前端设计师-QA.com without mentions')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-send-btn]')!.click()
    })
    expect(onSend).toHaveBeenCalledTimes(1)
    expect(onSend).toHaveBeenLastCalledWith(undefined, [])

    // 3. Manual/pasted "@前端设计师-QA @全栈审查师-QA" auto-resolves both member IDs in order
    onSend.mockClear()
    await act(async () => {
      setTextareaValue(
        textarea2,
        '@前端设计师-QA @全栈审查师-QA 请介绍职责（邮件 a@b.com 不算点名）',
      )
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-send-btn]')!.click()
    })
    expect(onSend).toHaveBeenCalledTimes(1)
    expect(onSend).toHaveBeenLastCalledWith(undefined, ['bot-fe-qa', 'bot-rev-qa'])

    // 4. P2: Mention immediately followed by CJK text with no trailing space resolves cleanly,
    // while emails (dev@前端设计师-QA.com) and partial prefixes (@前端) do NOT falsely match
    onSend.mockClear()
    await act(async () => {
      setTextareaValue(textarea2, '@前端设计师-QA请回答')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-send-btn]')!.click()
    })
    expect(onSend).toHaveBeenCalledTimes(1)
    expect(onSend).toHaveBeenLastCalledWith(undefined, ['bot-fe-qa'])

    onSend.mockClear()
    await act(async () => {
      setTextareaValue(textarea2, '联系 dev@前端设计师-QA.com 或者 @前端 不应误匹配')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-send-btn]')!.click()
    })
    expect(onSend).toHaveBeenCalledTimes(1)
    expect(onSend).toHaveBeenLastCalledWith(undefined, [])
  })
})

describe('D77-5 Group 2: Group routing policy inheritance & wire reply_target', () => {
  it('inherits mention_only / lead_bot / smart_route labels and omits wire reply_target for mention_only when unoverridden', async () => {
    await setupDemoStore('zh-CN')
    const st0 = useAppStore.getState()
    const members = st0.bots.slice(0, 2)
    const leadBot = members[0]!

    // 1. mention_only capsule & menu option 1
    const el1 = await mountNode(
      <GroupReplyTargetControl
        members={members}
        target={{ mode: 'smart' }}
        routingMode={{ kind: 'mention_only' }}
        onChange={() => {}}
      />,
    )
    const btn1 = el1.querySelector<HTMLButtonElement>('[data-group-reply-target-btn]')!
    expect(btn1.getAttribute('data-group-routing-mode')).toBe('mention_only')
    expect(btn1.textContent).toContain('仅按 @ 点名')
    await act(async () => {
      btn1.click()
    })
    expect(document.querySelector('[data-group-reply-option="smart"]')?.textContent).toContain('仅按 @ 点名')

    // 2. lead_bot includes resolved lead display_name
    const el2 = await mountNode(
      <GroupReplyTargetControl
        members={members}
        target={{ mode: 'smart' }}
        routingMode={{ kind: 'lead_bot', lead_bot_id: leadBot.bot_id }}
        onChange={() => {}}
      />,
    )
    const btn2 = el2.querySelector<HTMLButtonElement>('[data-group-reply-target-btn]')!
    expect(btn2.textContent).toContain('指定主控 Bot')
    expect(btn2.textContent).toContain(leadBot.display_name)

    // 3. smart_route
    const el3 = await mountNode(
      <GroupReplyTargetControl
        members={members}
        target={{ mode: 'smart' }}
        routingMode={{ kind: 'smart_route', max_active_bots: 2 }}
        onChange={() => {}}
      />,
    )
    expect(el3.querySelector('[data-group-reply-target-btn]')?.textContent).toContain('智能路由')

    // 4. Wire check in store.sendMessage: mention_only omits reply_target; explicit all / bot send explicit targets
    const grpMention: Group = {
      ...st0.groups[0]!,
      group_id: 'grp-mention-wire',
      policy: { routing_mode: { kind: 'mention_only' }, max_bot_hops: 2 },
    }
    await act(async () => {
      useAppStore.setState((s) => ({ groups: [...s.groups, grpMention] }))
    })
    const created = await useAppStore
      .getState()
      .createNewSession({ kind: 'group_chat', group_id: grpMention.group_id }, { kind: 'unbound' })
    expect(created).not.toBeNull()
    const sid = created!.session_id

    const sentFrames: Array<Record<string, unknown>> = []
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'send_message') {
        sentFrames.push(req as unknown as Record<string, unknown>)
        return { op: 'message_accepted', session_id: sid, user_entry_seq: 1, dispatched_turn_ids: [] }
      }
      return DemoTransport.prototype.command.call(demo, req)
    })

    try {
      await act(async () => {
        await useAppStore.getState().sendMessage(sid, 'Hello mention only', [leadBot.bot_id])
      })
      expect(sentFrames).toHaveLength(1)
      expect('reply_target' in sentFrames[0]).toBe(false)

      await act(async () => {
        useAppStore.getState().setGroupReplyTarget(sid, { mode: 'all' })
        await useAppStore.getState().sendMessage(sid, 'Broadcast all', [])
      })
      expect(sentFrames[1].reply_target).toEqual({ kind: 'all' })

      await act(async () => {
        useAppStore.getState().setGroupReplyTarget(sid, { mode: 'bot', botId: leadBot.bot_id })
        await useAppStore.getState().sendMessage(sid, 'Direct member', [])
      })
      expect(sentFrames[2].reply_target).toEqual({ kind: 'single_bot', bot_id: leadBot.bot_id })
    } finally {
      cmdSpy.mockRestore()
    }
  })
})

describe('D77-5 Group 3: Heterogeneous group Plan A capsule & effort isolation', () => {
  it('renders summary capsule when idle multi-member, opens member popover, and shows focused/liveTurn member slot0 effort (Low) without mutating member[0]', async () => {
    await setupDemoStore('en')
    const codexBackend = makeBackend({
      backend_id: 'codex',
      display_name: 'Codex',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
      available_models: ['gpt-6.3-astra'],
      model_descriptors: [
        {
          id: 'gpt-6.3-astra',
          display_name: 'GPT-6.3-Astra',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high'], default_value: 'medium' },
        },
      ],
    })
    const agyBackend = makeBackend({
      backend_id: 'agy',
      display_name: 'Agy',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
      available_models: ['gemini-4-neon', 'gemini-pro-orchestrator-neon'],
      model_descriptors: [
        {
          id: 'gemini-4-neon',
          display_name: 'Gemini Neon',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high'], default_value: 'high' },
        },
        {
          id: 'gemini-pro-orchestrator-neon',
          display_name: 'Orchestrator',
          effort_spec: { kind: 'unknown' },
        },
      ],
    })

    const st0 = useAppStore.getState()
    const now = Date.now()
    const chainA: FallbackChain = {
      chain_id: 'chain-hetero-a',
      name: 'Codex Low',
      shared: false,
      slots: [
        {
          backend_id: 'codex',
          model_id: 'gpt-6.3-astra',
          effort: 'low',
          permission_profile: null,
          health: { kind: 'ready' },
        },
      ],
      updated_at_ms: now,
    }
    const chainB: FallbackChain = {
      chain_id: 'chain-hetero-b',
      name: 'Agy Unknown Effort',
      shared: false,
      slots: [
        {
          backend_id: 'agy',
          model_id: 'gemini-pro-orchestrator-neon',
          effort: null,
          permission_profile: null,
          health: { kind: 'ready' },
        },
      ],
      updated_at_ms: now,
    }
    const botA: Bot = {
      ...st0.bots[0]!,
      bot_id: 'bot-hetero-a',
      display_name: 'Codex Reviewer',
      fallback_chain_id: chainA.chain_id,
    }
    const botB: Bot = {
      ...st0.bots[1]!,
      bot_id: 'bot-hetero-b',
      display_name: 'Agy Designer',
      fallback_chain_id: chainB.chain_id,
    }
    const heteroGroup: Group = {
      group_id: 'grp-hetero-plan-a',
      display_name: 'Heterogeneous Squad',
      color_token: 'c3',
      member_bot_ids: [botA.bot_id, botB.bot_id],
      policy: { routing_mode: { kind: 'mention_only' }, max_bot_hops: 3 },
      created_at_ms: now,
      updated_at_ms: now,
    }

    Object.defineProperty(demo, 'mode', { value: 'tauri', configurable: true })
    try {
      const sid = 'sess-hetero-1'
      const baseSnap = st0.snapshots[st0.activeSessionId!]!
      await act(async () => {
        useAppStore.setState({
          backends: [codexBackend, agyBackend],
          bots: [botA, botB],
          fallbackChains: [chainA, chainB],
          groups: [heteroGroup],
          activeSessionId: sid,
          sessions: [
            {
              ...baseSnap.summary,
              session_id: sid,
              target: { kind: 'group_chat', group_id: heteroGroup.group_id },
              workspace: { kind: 'unbound' },
            },
          ],
          snapshots: {
            [sid]: {
              ...baseSnap,
              summary: {
                ...baseSnap.summary,
                session_id: sid,
                target: { kind: 'group_chat', group_id: heteroGroup.group_id },
                workspace: { kind: 'unbound' },
              },
              entries: [],
            },
          },
          // Seed cross-member selection for botB + stale unscoped session effort 'high' to verify zero contamination
          activeModelSelectionBySession: {
            [sid]: {
              session_id: sid,
              bot_id: botB.bot_id,
              saved_backend_id: 'agy',
              saved_model_id: 'gemini-4-neon',
              next_turn_backend_id: 'agy',
              next_turn_model_id: 'gemini-4-neon',
              next_turn_effort: 'high',
              applied_policy: 'next_turn_only',
              resolved_at_ms: now,
              rev: 1,
            },
          },
          reasoningEffortBySession: { [sid]: 'high' },
        })
      })

      const chatEl = await mountNode(<ChatView />)

      // 1. Idle multi-member: renders Group Member Routes Summary Capsule (NOT single-bot backend capsule)
      const summaryBtn = chatEl.querySelector<HTMLButtonElement>('[data-group-routes-capsule]')!
      expect(summaryBtn).not.toBeNull()
      expect(summaryBtn.textContent).toContain('2 members')
      expect(chatEl.querySelector('[data-backend-capsule]')).toBeNull()

      // Clicking opens popover listing both members with honest effort (Codex has Low; Agy unknown omits fake effort)
      await act(async () => {
        summaryBtn.click()
      })
      const popover = document.querySelector<HTMLElement>('[data-slot="group-routes-popover"]')!
      expect(popover).not.toBeNull()
      expect(popover.querySelector('[data-group-route-summary="bot-hetero-a"]')?.textContent).toContain('Low')
      const summaryB = popover.querySelector('[data-group-route-summary="bot-hetero-b"]')?.textContent ?? ''
      expect(summaryB).toContain('Orchestrator')
      expect(summaryB).not.toMatch(/\b(Low|Med|High)\b/)

      // 2. Focused single member via groupReplyTarget -> renders single-bot capsule with botA's real slot0 effort ("Low", NOT Med/High)
      await act(async () => {
        useAppStore.getState().setGroupReplyTarget(sid, { mode: 'bot', botId: botA.bot_id })
      })
      expect(chatEl.querySelector('[data-group-routes-capsule]')).toBeNull()
      const focusedEffort = chatEl.querySelector('[data-cascader-trigger-effort]')
      expect(focusedEffort?.textContent).toContain('Low')
      expect(focusedEffort?.textContent).not.toContain('Med')
      expect(focusedEffort?.textContent).not.toContain('High')

      // 3. Active liveTurn for botA while groupReplyTarget is 'smart' -> shows botA's real slot0 effort ('Low')
      await act(async () => {
        useAppStore.getState().setGroupReplyTarget(sid, { mode: 'smart' })
        useAppStore.setState({
          liveTurns: {
            [sid]: {
              session_id: sid,
              turn_id: 'turn-live-a',
              bot_id: botA.bot_id,
              attempt_epoch: 1,
              last_seq: 1,
              backend_id: 'codex',
              model_id: 'gpt-6.3-astra',
              text: 'Working...',
              reasoning: '',
              reasoning_elapsed_ms: 0,
              live_tok_per_sec: null,
              tool_receipts: [],
              status: 'streaming',
              error: null,
            },
          },
        })
      })
      expect(chatEl.querySelector('[data-cascader-trigger-effort]')?.textContent).toContain('Low')
    } finally {
      Object.defineProperty(demo, 'mode', { value: 'demo', configurable: true })
    }
  })
})

describe('D77-5 Group 4: Error dedup, retry suppression, inspect_unknown_side_effect preservation & Bot attribution', () => {
  it('dedupes conflict/policy_hard_refusal notices, suppresses retry on forbidden & non-retryable generic errors, preserves unknown_side_effect across failed resend, and shows Bot attribution badges', async () => {
    await setupDemoStore('en')
    const sid = useAppStore.getState().activeSessionId!
    const bot = useAppStore.getState().bots[0]!
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const now = Date.now()

    // 1. extractBotPrefixFromNotice unit checks
    expect(extractBotPrefixFromNotice('[前端设计师-QA] Permission denied')).toEqual({
      botLabel: '前端设计师-QA',
      cleanMessage: 'Permission denied',
    })
    expect(extractBotPrefixFromNotice('[FYI] Informational notice')).toEqual({
      botLabel: null,
      cleanMessage: '[FYI] Informational notice',
    })
    expect(extractBotPrefixFromNotice('[] Empty')).toEqual({
      botLabel: null,
      cleanMessage: '[] Empty',
    })

    // 2. Synthesized inspect_unknown_side_effect when recovery_action is absent
    const synthUnknown = parseStructuredChatError({
      code: 'unknown_side_effect_in_flight',
      message: 'Paused due to unverified write',
      recovery_action: { kind: 'none' },
    })
    expect(synthUnknown.primaryAction?.kind).toBe('inspect_unknown_side_effect')

    // 3. Dedup + Bot attribution + retry suppression on policy_hard_refusal (with duplicate trailing notices + distinct bot notice)
    const userEntry: TimelineEntry = {
      seq: 1,
      session_id: sid,
      timestamp_ms: now - 5000,
      kind: { kind: 'user_message', text: 'Run group task', attachments: [], mentions: [] },
    }
    const botBNotice: TimelineEntry = {
      seq: 2,
      session_id: sid,
      timestamp_ms: now - 4000,
      kind: {
        kind: 'system_notice',
        code: 'policy_hard_refusal',
        message: '[全栈审查师-QA] Blocked by sandbox policy.',
        severity: 'alert',
      },
    }
    const botANoticeDup1: TimelineEntry = {
      seq: 3,
      session_id: sid,
      timestamp_ms: now - 3000,
      kind: {
        kind: 'system_notice',
        code: 'policy_hard_refusal',
        message: `[${bot.display_name}] The current permissions do not allow this operation.`,
        severity: 'alert',
      },
    }
    const botANoticeDup2: TimelineEntry = {
      seq: 4,
      session_id: sid,
      timestamp_ms: now - 2000,
      kind: {
        kind: 'system_notice',
        code: 'policy_hard_refusal',
        message: `[${bot.display_name}] The current permissions do not allow this operation.`,
        severity: 'alert',
      },
    }

    await act(async () => {
      useAppStore.setState({
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: {
            ...baseSnap,
            entries: [userEntry, botBNotice, botANoticeDup1, botANoticeDup2],
          },
        },
        sessionErrors: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-policy-1',
            bot_id: bot.bot_id,
            error: {
              code: 'policy_hard_refusal',
              message: 'The current permissions do not allow this operation.',
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          },
        },
      })
    })

    const el = await mountNode(<ChatView />)
    // Distinct bot notice (seq 2) is preserved with its Bot badge; botA duplicate notices (seq 3, 4) are suppressed in favor of the bottom inline card with bot.display_name badge!
    expect(el.querySelectorAll('[data-structured-error-card="true"]')).toHaveLength(2)
    expect(el.querySelector('[data-entry-seq="2"] [data-structured-error-bot]')?.textContent).toBe('全栈审查师-QA')
    expect(el.querySelector('[data-entry-seq="3"]')).toBeNull()
    expect(el.querySelector('[data-entry-seq="4"]')).toBeNull()
    expect(
      el.querySelector('[data-slot="session-inline-error"] [data-structured-error-bot]')?.textContent,
    ).toBe(bot.display_name)
    // Zero retry buttons on policy_hard_refusal
    expect(el.querySelectorAll('[data-retry-last-turn-btn]')).toHaveLength(0)

    // 3b. P1: Inverted-order 2-bot same-code failure dedup:
    // [BotA] at seq 3 precedes [BotB] at seq 4 while activeSessionError.bot_id = BotA ->
    // renders exactly 1 timeline card for Bot B (seq 4) + 1 inline card for Bot A (zero duplicate Bot A card)
    const invertedBotANotice: TimelineEntry = {
      seq: 3,
      session_id: sid,
      timestamp_ms: now - 3000,
      kind: {
        kind: 'system_notice',
        code: 'policy_hard_refusal',
        message: `[${bot.display_name}] The current permissions do not allow this operation.`,
        severity: 'alert',
      },
    }
    const invertedBotBNotice: TimelineEntry = {
      seq: 4,
      session_id: sid,
      timestamp_ms: now - 2000,
      kind: {
        kind: 'system_notice',
        code: 'policy_hard_refusal',
        message: '[全栈审查师-QA] Blocked by sandbox policy.',
        severity: 'alert',
      },
    }
    await act(async () => {
      useAppStore.setState({
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: {
            ...baseSnap,
            entries: [userEntry, invertedBotANotice, invertedBotBNotice],
          },
        },
        sessionErrors: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-policy-inverted',
            bot_id: bot.bot_id,
            error: {
              code: 'policy_hard_refusal',
              message: 'The current permissions do not allow this operation.',
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          },
        },
      })
    })
    expect(el.querySelectorAll('[data-structured-error-card="true"]')).toHaveLength(2)
    expect(el.querySelector('[data-entry-seq="3"]')).toBeNull()
    expect(el.querySelector('[data-entry-seq="4"] [data-structured-error-bot]')?.textContent).toBe('全栈审查师-QA')
    expect(
      el.querySelector('[data-slot="session-inline-error"] [data-structured-error-bot]')?.textContent,
    ).toBe(bot.display_name)

    // 4. Non-retryable generic error suppresses retry button
    await act(async () => {
      useAppStore.setState({
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: { ...baseSnap, entries: [userEntry] },
        },
        sessionErrors: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-generic-nonretry',
            error: {
              code: 'internal',
              message: 'Unrecoverable error',
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          },
        },
      })
    })
    expect(el.querySelectorAll('[data-retry-last-turn-btn]')).toHaveLength(0)

    // 5. unknown_side_effect_in_flight preserved across secondary failed sendMessage (with toast instead of overwrite)
    const unknownRecovery = {
      kind: 'inspect_unknown_side_effect' as const,
      session_id: sid,
      turn_id: 'turn-unknown-preserve',
    }
    await act(async () => {
      useAppStore.setState({
        toasts: [],
        recoveryQueue: null,
        sessionErrors: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-unknown-preserve',
            bot_id: bot.bot_id,
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'External write unconfirmed',
              retryable: false,
              recovery_action: unknownRecovery,
            },
          },
        },
      })
    })

    const cmdSpy = vi.spyOn(demo, 'command').mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'conflict',
        message: 'Session locked pending recovery',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    try {
      await act(async () => {
        await useAppStore.getState().sendMessage(sid, 'Try sending while blocked')
      })
      const preserved = useAppStore.getState().sessionErrors[sid]
      expect(preserved?.error.code).toBe('unknown_side_effect_in_flight')
      expect(preserved?.turn_id).toBe('turn-unknown-preserve')
      expect(preserved?.error.recovery_action).toEqual(unknownRecovery)
      expect(useAppStore.getState().toasts.some((t) => t.tone === 'err')).toBe(true)
      expect(el.querySelector('[data-inspect-unknown-btn]')).not.toBeNull()
    } finally {
      cmdSpy.mockRestore()
    }

    // 6. Reloaded persisted ChatMessageItem with [BotName] + policy_hard_refusal renders bot badge and 0 retry buttons
    await act(async () => {
      useAppStore.setState({ sessionErrors: {} })
    })
    const itemEl = await mountNode(
      <ChatMessageItem
        entry={botBNotice}
        sessionId={sid}
        isGroupChat
        isGroupedContinuation={false}
        spacingClass="pt-4"
        spacingKind="first"
        retryPrompt={null}
        liveTurnActive={false}
        switched={false}
        bots={useAppStore.getState().bots}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
      />,
    )
    expect(itemEl.querySelector('[data-structured-error-bot]')?.textContent).toBe('全栈审查师-QA')
    expect(itemEl.querySelectorAll('[data-retry-last-turn-btn]')).toHaveLength(0)
  })
})

describe('D77-4 Group 5 (v1.1): 16 KiB inline text cap, 128 KiB non-PDF text attachment cap & friendly errors', () => {
  it('enforces exact 16 KiB UTF-8 inline text boundary (ASCII & multi-byte CJK), 128 KiB single & cumulative text attachment limit (keeping PDFs at 10 MiB), and formats hiring/validation errors cleanly', async () => {
    await setupDemoStore('en')
    expect(MAX_SEND_MESSAGE_TEXT_BYTES).toBe(16 * 1024)
    expect(MAX_TEXT_DOCUMENT_BYTES).toBe(128 * 1024)

    // 1. 128 KiB single non-PDF text cap (131_072 B passes, 131_073 B blocked) vs 10 MiB PDF cap
    const okText = new File(['a'.repeat(131_072)], 'exact-128k.ts', { type: 'text/plain' })
    const overText = new File(['a'.repeat(131_073)], 'oversized.html', { type: 'text/html' })
    const okPdf = new File([new Uint8Array(512 * 1024)], 'spec.pdf', { type: 'application/pdf' })

    const res = await processIncomingAttachments(
      [
        { kind: 'file', file: okText },
        { kind: 'file', file: overText },
        { kind: 'file', file: okPdf },
      ],
      [],
      'files',
      'truncated',
    )
    expect(res.accepted.map((a) => a.fileName)).toEqual(['exact-128k.ts', 'spec.pdf'])
    expect(res.skipped).toHaveLength(1)
    expect(res.skipped[0]).toMatchObject({
      name: 'oversized.html',
      reason: 'text_file_too_large',
      sizeBytes: 131_073,
      maxBytes: 131_072,
      cumulative: false,
    })

    // 2. ChatComposer UTF-8 inline text boundary:
    //    - 16_384 B exact ASCII passes
    //    - 16_385 B ASCII is blocked pre-submit with 16 KiB + file-attachment guidance
    //    - Multi-byte UTF-8 CJK (> 16_384 B with .length < 16_384) is blocked pre-submit with file-attachment guidance
    const sid = useAppStore.getState().activeSessionId!
    const exactAscii = 'x'.repeat(16_384)
    const overAscii = 'x'.repeat(16_385)
    const overUtf8Cjk = '汉'.repeat(5_462) // 5_462 chars (JS .length < 16_384) = 16_386 UTF-8 bytes (> 16_384 B)
    expect(overUtf8Cjk.length).toBeLessThan(16_384)
    expect(new TextEncoder().encode(overUtf8Cjk).byteLength).toBe(16_386)

    const onSend = vi.fn(async () => {})
    const composerEl = await mountNode(
      <ChatComposer
        sessionId={sid}
        mac={false}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={null}
        activeGroupMembers={[]}
        activeBackend={useAppStore.getState().backends[0] ?? null}
        activeModel="default"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={{ current: null }}
        onOpenFilePicker={() => {}}
        onSend={onSend}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )

    // 2a. Exact 16_384 B passes
    await act(async () => {
      useAppStore.setState({ toasts: [], draftsBySession: { [sid]: exactAscii } })
    })
    await act(async () => {
      composerEl.querySelector<HTMLButtonElement>('[data-send-btn]')!.click()
    })
    expect(onSend).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err')).toBe(false)

    // 2b. 16_385 B ASCII disables Send button, shows visible 16 KiB + file attachment inline banner, preserves draft, 0 sends
    onSend.mockClear()
    await act(async () => {
      useAppStore.setState({ toasts: [], draftsBySession: { [sid]: overAscii } })
    })
    const asciiSendBtn = composerEl.querySelector<HTMLButtonElement>('[data-send-btn]')!
    expect(asciiSendBtn.disabled).toBe(true)
    const asciiBanner = composerEl.querySelector<HTMLElement>('[data-slot="composer-over-budget-banner"]')!
    expect(asciiBanner).not.toBeNull()
    expect(asciiBanner.textContent).toContain('16 KiB')
    expect(asciiBanner.textContent?.toLowerCase()).toContain('file attachment')
    await act(async () => {
      asciiSendBtn.click()
    })
    expect(onSend).not.toHaveBeenCalled()
    expect(useAppStore.getState().draftsBySession[sid]).toBe(overAscii)

    // 2c. Multi-byte UTF-8 CJK (5_462 chars = 16_386 B > 16_384 B) disables Send button & shows 16 KiB file-attachment guidance
    onSend.mockClear()
    await act(async () => {
      useAppStore.setState({ toasts: [], draftsBySession: { [sid]: overUtf8Cjk } })
    })
    const cjkSendBtn = composerEl.querySelector<HTMLButtonElement>('[data-send-btn]')!
    expect(cjkSendBtn.disabled).toBe(true)
    const cjkBanner = composerEl.querySelector<HTMLElement>('[data-slot="composer-over-budget-banner"]')!
    expect(cjkBanner).not.toBeNull()
    expect(cjkBanner.textContent).toContain('16 KiB')
    expect(cjkBanner.textContent?.toLowerCase()).toContain('file attachment')
    await act(async () => {
      cjkSendBtn.click()
    })
    expect(onSend).not.toHaveBeenCalled()
    expect(useAppStore.getState().draftsBySession[sid]).toBe(overUtf8Cjk)

    // 3. Friendly hiring & validation_failed formatting
    const hiringCard = parseStructuredChatError({
      code: 'backend_unavailable',
      message: 'No ready LLM engine route available for hiring',
    })
    expect(hiringCard.title).toContain('No ready engine')
    expect(hiringCard.primaryAction?.kind).toBe('open_engines_usage')
    expect(hiringCard.secondaryAction?.kind).toBe('open_providers_settings')
    expect(
      formatProtocolErrorMessage({
        code: 'internal',
        message: 'No ready LLM engine route available for hiring',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).toContain('No ready engine')

    const valCard = parseStructuredChatError({
      code: 'validation_failed',
      message: 'validation_failed',
    })
    expect(valCard.title).not.toBe('validation_failed')
    expect(valCard.reason).toContain('16 KiB')
    expect(valCard.reason).toContain('128 KiB')

    // 4. ChatView file input ingest surfaces localized 128 KiB toast for single & cumulative oversized text files
    await act(async () => {
      useAppStore.setState({ toasts: [] })
    })
    const chatEl = await mountNode(<ChatView />)
    const fileInput = chatEl.querySelector<HTMLInputElement>('[data-composer-file-input]')!
    Object.defineProperty(fileInput, 'files', {
      value: [overText],
      configurable: true,
    })
    await act(async () => {
      fileInput.dispatchEvent(new Event('change', { bubbles: true }))
    })
    expect(
      useAppStore.getState().toasts.some((t) => t.tone === 'err' && t.text.includes('128 KiB')),
    ).toBe(true)

    await act(async () => {
      useAppStore.setState({ toasts: [], richAttachmentsBySession: { [sid]: [] } })
    })
    const partA = new File(['a'.repeat(70 * 1024)], 'part-a.ts', { type: 'text/plain' })
    const partB = new File(['b'.repeat(70 * 1024)], 'part-b.ts', { type: 'text/plain' })
    Object.defineProperty(fileInput, 'files', {
      value: [partA, partB],
      configurable: true,
    })
    await act(async () => {
      fileInput.dispatchEvent(new Event('change', { bubbles: true }))
    })
    const cumToast = useAppStore.getState().toasts.find((t) => t.tone === 'err')
    expect(cumToast?.text).toContain('128 KiB')
    expect(cumToast?.text.toLowerCase()).toContain('cumulative')
  })
})

describe('D77-6 Group 6: NeedsYouView auto-refresh/localization/overflow/workspace badge & Unbind/Detach IDE cleanup', () => {
  it('auto-refreshes NeedsYou on mount, localizes daemon strings, prevents overflow, displays workspace badge, and refreshes after ConfirmRecovery', async () => {
    await setupDemoStore('zh-CN')
    const st0 = useAppStore.getState()
    const ws = st0.boundWorkspaces[0]!
    const sid = st0.activeSessionId!
    const now = Date.now()
    const longTarget = '/Users/andyzheng/very-long-workspace-path/' + 'segment-'.repeat(12) + 'index.html'

    const toolEntry: NeedsYouEntry = {
      item_id: 'ny-tool-1',
      title: 'Tool permission',
      summary: 'External write requires reconciliation',
      severity: 'high',
      workspace_scope_id: ws.scope_id,
      bot_id: st0.bots[0]!.bot_id,
      requires_host_approval_receipt: true,
      rev: 1,
      created_at_ms: now,
      detail: {
        kind: 'tool_approval',
        session_id: sid,
        approval_id: 'appr-1',
        tool_name: 'write_file',
        target: longTarget,
        tier: 'l2',
        requires_host_approval_receipt: true,
      },
    }
    const recoveryEntry: NeedsYouEntry = {
      item_id: 'ny-rec-1',
      title: 'Recovery review',
      summary: 'External write requires reconciliation',
      severity: 'high',
      workspace_scope_id: ws.scope_id,
      bot_id: st0.bots[0]!.bot_id,
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: now,
      detail: {
        kind: 'recovery_checkpoint',
        entry: {
          command_id: 'cmd-1',
          action_id: 'act-1',
          session_id: sid,
          turn_id: 'turn-rec-1',
          attempt_count: 1,
          max_recovery_attempts: 3,
          status: 'review',
          disposition: { kind: 'outcome_unknown_review', reasons: [] },
          has_unknown_external_write: true,
          has_pending_human_approval: false,
          idempotent_safe: false,
          summary: 'External write requires reconciliation',
        },
      },
    }

    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_needs_you') {
        return { op: 'needs_you_list', entries: [toolEntry, recoveryEntry] }
      }
      return origQuery(req)
    })
    const origCmd = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'resolve_needs_you') {
        return {
          op: 'needs_you_resolved',
          receipt: { item_id: req.item_id, host_approval_receipt_id: null, resolved_at_ms: now },
        }
      }
      return origCmd(req)
    })

    try {
      const el = await mountNode(<NeedsYouView />)
      expect(querySpy.mock.calls.some(([q]) => q.op === 'list_needs_you')).toBe(true)

      const toolCard = el.querySelector<HTMLElement>('[data-needs-you-card="ny-tool-1"]')!
      expect(toolCard).not.toBeNull()
      expect(toolCard.className).toContain('min-w-0')
      expect(toolCard.className).toContain('overflow-hidden')
      expect(toolCard.textContent).toContain('工具权限审批')
      expect(toolCard.textContent).not.toContain('Tool permission')
      expect(toolCard.textContent).toContain('外部写入操作结果待人工核对与解锁')
      expect(toolCard.querySelector('[data-needs-you-workspace]')?.textContent).toContain(ws.display_name)
      const targetEl = toolCard.querySelector<HTMLElement>('[data-needs-you-tool-approval="appr-1"]')!
      expect(targetEl.innerHTML).toContain('break-all')

      const recCard = el.querySelector<HTMLElement>('[data-needs-you-card="ny-rec-1"]')!
      expect(recCard.textContent).toContain('中断恢复核查')
      expect(recCard.textContent).not.toContain('Recovery review')

      querySpy.mockClear()
      const confirmBtn = Array.from(recCard.querySelectorAll<HTMLButtonElement>('button')).find((b) =>
        b.textContent?.includes(i18n.t('recovery.confirmResume')),
      )!
      expect(confirmBtn).not.toBeNull()
      await act(async () => {
        confirmBtn.click()
      })
      expect(querySpy.mock.calls.some(([q]) => q.op === 'list_recovery_checkpoints')).toBe(true)
      expect(
        querySpy.mock.calls.some(([q]) => q.op === 'load_session' && q.session_id === sid),
      ).toBe(true)
    } finally {
      querySpy.mockRestore()
      cmdSpy.mockRestore()
    }
  })

  it('clears stale non-virtual IDE tabs/buffers/trees on detachWorkspace & unbindWorkspace while preserving attached/ previews and guarding IdeEditorPane', async () => {
    await setupDemoStore('en')
    const st0 = useAppStore.getState()
    const ws = st0.boundWorkspaces[0]!
    const created = await st0.createNewSession({ kind: 'direct_bot', bot_id: st0.bots[0]!.bot_id }, ws)
    const sid = created!.session_id

    await act(async () => {
      useAppStore.setState({
        workspaceFilesByKey: {
          [`${ws.scope_id}:`]: [
            { rel_path: 'src/app.ts', name: 'app.ts', is_dir: false, size_bytes: 20, git_status: null },
          ],
        },
        workspaceTreeVersionByScope: { [ws.scope_id]: 3 },
        ideOpenTabs: ['src/app.ts', 'attached/notes.md'],
        ideActivePath: 'src/app.ts',
        ideContentByPath: { 'src/app.ts': 'export const x = 1', 'attached/notes.md': '# Notes' },
        ideDraftsByPath: { 'src/app.ts': 'export const x = 2' },
        ideShaByPath: { 'src/app.ts': 'abc123' },
      })
    })

    // 1. detachWorkspace clears non-virtual disk tabs/buffers/trees & keeps attached/ preview
    await act(async () => {
      await useAppStore.getState().detachWorkspace(sid)
    })
    let after = useAppStore.getState()
    expect(after.ideOpenTabs).toEqual(['attached/notes.md'])
    expect(after.ideActivePath).toBe('attached/notes.md')
    expect(after.ideContentByPath['src/app.ts']).toBeUndefined()
    expect(after.ideContentByPath['attached/notes.md']).toBe('# Notes')
    expect(after.ideDraftsByPath['src/app.ts']).toBeUndefined()
    expect(after.workspaceFilesByKey[`${ws.scope_id}:`]).toBeUndefined()
    expect(after.workspaceTreeVersionByScope[ws.scope_id]).toBeUndefined()

    // 2. IdeEditorPane defense-in-depth guard: never renders stale disk tab/content when !scopeId
    await act(async () => {
      useAppStore.setState({
        ideOpenTabs: ['stale/disk.ts', 'attached/notes.md'],
        ideActivePath: 'stale/disk.ts',
        ideContentByPath: { 'stale/disk.ts': 'SECRET_STALE_DISK_CONTENT', 'attached/notes.md': '# Notes' },
      })
    })
    const ideEl = await mountNode(<IdeEditorPane />)
    expect(ideEl.querySelector('[data-ide-tab="stale/disk.ts"]')).toBeNull()
    expect(ideEl.querySelector('[data-ide-tab="attached/notes.md"]')).not.toBeNull()
    expect(ideEl.textContent).not.toContain('SECRET_STALE_DISK_CONTENT')

    // 3. unbindWorkspace clears stale non-virtual IDE state for bound sessions
    await act(async () => {
      await useAppStore.getState().bindWorkspace(sid, ws)
      useAppStore.setState({
        workspaceFilesByKey: {
          [`${ws.scope_id}:`]: [
            { rel_path: 'README.md', name: 'README.md', is_dir: false, size_bytes: 10, git_status: null },
          ],
        },
        ideOpenTabs: ['README.md', 'attached/notes.md'],
        ideActivePath: 'README.md',
        ideContentByPath: { 'README.md': '# Repo', 'attached/notes.md': '# Notes' },
      })
    })
    await act(async () => {
      await useAppStore.getState().unbindWorkspace(ws.scope_id)
    })
    after = useAppStore.getState()
    expect(after.ideOpenTabs).toEqual(['attached/notes.md'])
    expect(after.ideActivePath).toBe('attached/notes.md')
    expect(after.ideContentByPath['README.md']).toBeUndefined()
    expect(after.workspaceFilesByKey[`${ws.scope_id}:`]).toBeUndefined()
  })
})

describe('D77-6 Group 7 (v1.1): EnginesToolbarAndUpdates check-updates receipt, GeneralSettingsTab read-only D59 security card & copy hygiene', () => {
  it('emits toastOk + HH:mm timestamp on Check Updates (0 updates & >0 updates) and skips on error', async () => {
    await setupDemoStore('en')
    const backends = useAppStore.getState().backends
    await act(async () => {
      useAppStore.setState({ enginesActiveTab: 'engines', toasts: [] })
    })

    const origQuery = demo.query.bind(demo)
    const now = Date.now()
    const makeUpdateInfo = (
      status: BackendUpdateInfo['status'],
      latestVersion: string,
    ): BackendUpdateInfo => ({
      backend_id: 'codex',
      installed_version: '1.0.0',
      latest_version: latestVersion,
      channel: 'stable',
      install_path_kind: 'npm',
      status,
      release_summary_lines: [],
      checked_at_ms: now,
    })
    let mockUpdates: BackendUpdateInfo[] | 'error' = [makeUpdateInfo('up_to_date', '1.0.0')]
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'check_backend_update') {
        if (mockUpdates === 'error') {
          throw new ProtocolErrorException({
            code: 'backend_unavailable',
            message: 'Offline',
            retryable: true,
            recovery_action: { kind: 'none' },
          })
        }
        return { op: 'backend_update_list', updates: mockUpdates }
      }
      return origQuery(req)
    })

    try {
      const el = await mountNode(
        <EnginesToolbarAndUpdates backends={backends} searchQuery="" onSearchChange={() => {}} />,
      )
      const checkBtn = el.querySelector<HTMLButtonElement>('[data-check-backend-updates-btn]')!
      expect(el.querySelector('[data-backend-updates-last-checked]')).toBeNull()

      // 1. Failure does NOT show success toast or set timestamp
      mockUpdates = 'error'
      await act(async () => {
        checkBtn.click()
      })
      expect(el.querySelector('[data-backend-updates-last-checked]')).toBeNull()
      expect(useAppStore.getState().toasts.some((t) => t.tone === 'ok')).toBe(false)

      // 2. 0 updates available -> toastOk(allUpToDateToast) + HH:mm timestamp
      await act(async () => {
        useAppStore.setState({ toasts: [] })
      })
      mockUpdates = [makeUpdateInfo('up_to_date', '1.0.0')]
      await act(async () => {
        checkBtn.click()
      })
      expect(useAppStore.getState().toasts.some((t) => t.tone === 'ok' && t.text.includes('up to date'))).toBe(true)
      const tsEl = el.querySelector<HTMLElement>('[data-backend-updates-last-checked]')!
      expect(tsEl).not.toBeNull()
      expect(tsEl.textContent).toMatch(/\d{2}:\d{2}/)

      // 3. >0 updates available -> toastOk(cliUpdatesAvailable)
      await act(async () => {
        useAppStore.setState({ toasts: [] })
      })
      mockUpdates = [makeUpdateInfo('update_available', '1.2.0')]
      await act(async () => {
        checkBtn.click()
      })
      expect(
        useAppStore.getState().toasts.some((t) => t.tone === 'ok' && t.text.includes('1 engine update')),
      ).toBe(true)
    } finally {
      querySpy.mockRestore()
    }
  })

  it('renders honest read-only D59 Execution Security Mode card in GeneralSettingsTab with zero interactive toggles, zero updateAppSettings calls, and zero D59 forbidden terms across all 7 locales', async () => {
    await setupDemoStore('zh-CN')
    const cmdSpy = vi.spyOn(demo, 'command')
    try {
      const zhEl = await mountNode(<GeneralSettingsTab />)
      const zhSection = zhEl.querySelector<HTMLElement>('[data-slot="native-execution-mode-section"]')!
      expect(zhSection).not.toBeNull()
      expect(zhSection.getAttribute('data-execution-mode-readonly')).toBe('true')
      expect(zhSection.getAttribute('data-active-mode')).toBe('tier2_local_login_direct')
      expect(zhSection.textContent).toContain('本机登录直连（Tier 2）')
      expect(zhSection.textContent).toContain('真实')
      expect(zhSection.textContent).toContain('私密临时工作目录')
      expect(zhSection.textContent).toContain('当前工作文件夹')
      expect(zhSection.textContent).not.toMatch(/\b(0700|cwd|HOME)\b/)
      expect(zhSection.textContent).toContain('模型服务商')
      expect(zhSection.querySelector('[data-native-exec-unbound-isolation]')).not.toBeNull()
      expect(
        zhSection.querySelectorAll('button, input, [role="radio"], [role="radiogroup"], [role="switch"]'),
      ).toHaveLength(0)

      // Clicking anywhere in the status card must trigger ZERO update_app_settings commands
      await act(async () => {
        zhSection.click()
        zhSection.querySelector<HTMLElement>('[data-execution-mode-active-badge]')?.click()
        zhSection.querySelector<HTMLElement>('[data-execution-mode-lock-badge]')?.click()
      })
      expect(
        cmdSpy.mock.calls.some(([req]) => req.op === 'update_app_settings'),
      ).toBe(false)

      // English rendering check
      await act(async () => {
        await i18n.changeLanguage('en')
      })
      const enEl = await mountNode(<GeneralSettingsTab />)
      const enSection = enEl.querySelector<HTMLElement>('[data-slot="native-execution-mode-section"]')!
      expect(enSection.getAttribute('data-execution-mode-readonly')).toBe('true')
      expect(enSection.getAttribute('data-active-mode')).toBe('tier2_local_login_direct')
      expect(enSection.textContent).toContain('Local Login Direct (Tier 2)')
      expect(enSection.textContent).toContain('unmodified official binaries')
      expect(enSection.textContent).toContain('real local account')
      expect(enSection.textContent).toContain('temporary workspace')
      expect(enSection.textContent).toContain('working folder')
      expect(enSection.textContent).not.toMatch(/\b(0700|cwd|HOME)\b/)
      expect(enSection.textContent).toContain('Model Providers')
      expect(enSection.querySelector('[data-native-exec-unbound-isolation]')).not.toBeNull()
      expect(
        enSection.querySelectorAll('button, input, [role="radio"], [role="radiogroup"], [role="switch"]'),
      ).toHaveLength(0)

      // Strict D59 forbidden-word guard across ALL 7 locales (including negations)
      const FORBIDDEN_RE =
        /relay|中继|中转|中轉|リレー|relais|retransm|proxy|代理|\bACP\b|token[\s_-]*extract|提取.*token|令牌提取/i
      expect(FORBIDDEN_RE.test(zhSection.textContent ?? '')).toBe(false)
      expect(FORBIDDEN_RE.test(enSection.textContent ?? '')).toBe(false)

      const locales = {
        en: enLocale,
        'zh-CN': zhCnLocale,
        'zh-TW': zhTwLocale,
        ja: jaLocale,
        es: esLocale,
        fr: frLocale,
        pt: ptLocale,
      }
      const d77Keys: Array<[string, string]> = [
        ['group', 'perBotRoutesCapsule_zero'],
        ['group', 'perBotRoutesCapsule_one'],
        ['group', 'perBotRoutesCapsule_other'],
        ['group', 'memberRoutesTitle'],
        ['group', 'manageGroupRoutes'],
        ['chat', 'messageTooLargeNotice'],
        ['attachments', 'textFileTooLargeNotice'],
        ['attachments', 'textFilesCumulativeTooLargeNotice'],
        ['errors', 'validationFailedHint'],
        ['errors', 'noReadyHiringEngineTitle'],
        ['errors', 'noReadyHiringEngineDesc'],
        ['needsYou', 'toolPermissionTitle'],
        ['needsYou', 'recoveryReviewTitle'],
        ['needsYou', 'externalWriteReconciliationSummary'],
        ['updates', 'allUpToDateToast'],
        ['updates', 'checkedAtShort'],
        ['settings', 'nativeExecModeTitle'],
        ['settings', 'nativeExecModeSubtitle'],
        ['settings', 'nativeExecModeLockedBadge'],
        ['settings', 'nativeExecModeDirectTitle'],
        ['settings', 'nativeExecModeDirectDesc'],
        ['settings', 'nativeExecModeUnboundIsolationNote'],
        ['settings', 'nativeExecModeApiGuide'],
        ['chat', 'unboundIsolationNotice'],
        ['engines', 'complianceNoticeGeminiCli'],
        ['engines', 'complianceNoticeOpenCode'],
        ['p2c', 'epochStickyNotice'],
        ['p2c', 'switchModalSubtitle'],
        ['p2c', 'manualSwitchOnlyNotice'],
      ]
      const nonCjkLocales = new Set(['en', 'es', 'fr', 'pt'])
      const CJK_RE = /[\u3040-\u30ff\u3400-\u9fff\uf900-\ufaff]/
      for (const [locName, loc] of Object.entries(locales)) {
        const dict = loc as unknown as Record<string, Record<string, string>>
        // Obsolete Tier-1 sandbox keys must be cleanly removed
        expect(dict.settings.nativeExecModeSandboxTitle).toBeUndefined()
        expect(dict.settings.nativeExecModeSandboxDesc).toBeUndefined()
        for (const [sec, key] of d77Keys) {
          const val = dict[sec][key]
          expect(val, `${locName}:${sec}.${key} exists`).toBeTruthy()
          expect(FORBIDDEN_RE.test(val), `${locName}:${sec}.${key} forbidden D59 term: "${val}"`).toBe(false)
          if (nonCjkLocales.has(locName)) {
            expect(CJK_RE.test(val), `${locName}:${sec}.${key} CJK leak: "${val}"`).toBe(false)
          }
        }
      }
    } finally {
      cmdSpy.mockRestore()
    }
  })
})

describe('D77 R1 BLOCK & Non-Blocking Regressions (B1–B3, N1–N2)', () => {
  it('B1: clears unknown_side_effect_in_flight from sessionErrors after ConfirmRecovery via NeedsYouView and resolveRecoveryCheckpoint so subsequent errors are not blocked', async () => {
    await setupDemoStore('en')
    const st0 = useAppStore.getState()
    const sid = st0.activeSessionId!
    const ws = st0.boundWorkspaces[0]!
    const now = Date.now()
    const makeRecoveryEntry = (itemId: string, cmdId: string, actId: string): NeedsYouEntry => ({
      item_id: itemId,
      title: 'Recovery review',
      summary: 'External write requires reconciliation',
      severity: 'high',
      workspace_scope_id: ws.scope_id,
      bot_id: st0.bots[0]!.bot_id,
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: now,
      detail: {
        kind: 'recovery_checkpoint',
        entry: {
          command_id: cmdId,
          action_id: actId,
          session_id: sid,
          turn_id: 'turn-b1-unknown',
          attempt_count: 1,
          max_recovery_attempts: 3,
          status: 'review',
          disposition: { kind: 'outcome_unknown_review', reasons: [] },
          has_unknown_external_write: true,
          has_pending_human_approval: false,
          idempotent_safe: false,
          summary: 'External write requires reconciliation',
        },
      },
    })

    const nyEntry = makeRecoveryEntry('ny-b1-1', 'cmd-b1-1', 'act-b1-1')
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_needs_you') return { op: 'needs_you_list', entries: [nyEntry] }
      return origQuery(req)
    })
    const origCmd = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'resolve_needs_you') {
        return {
          op: 'needs_you_resolved',
          receipt: { item_id: req.item_id, host_approval_receipt_id: null, resolved_at_ms: now },
        }
      }
      if (req.op === 'resolve_recovery_checkpoint') {
        return {
          op: 'recovery_checkpoint_resolved',
          entry: nyEntry.detail.kind === 'recovery_checkpoint' ? nyEntry.detail.entry : (undefined as never),
          applied_decision: req.decision,
        }
      }
      return origCmd(req)
    })

    try {
      // 1. Pre-populate unknown_side_effect_in_flight and resolve via NeedsYouView
      await act(async () => {
        useAppStore.setState({
          sessionErrors: {
            [sid]: {
              session_id: sid,
              turn_id: 'turn-b1-unknown',
              error: {
                code: 'unknown_side_effect_in_flight',
                message: 'Write unconfirmed',
                retryable: false,
                recovery_action: {
                  kind: 'inspect_unknown_side_effect',
                  session_id: sid,
                  turn_id: 'turn-b1-unknown',
                },
              },
            },
          },
        })
      })
      const el = await mountNode(<NeedsYouView />)
      const confirmBtn = Array.from(
        el.querySelectorAll<HTMLButtonElement>('[data-needs-you-card="ny-b1-1"] button'),
      ).find((b) => b.textContent?.includes(i18n.t('recovery.confirmResume')))!
      await act(async () => {
        confirmBtn.click()
      })
      expect(useAppStore.getState().sessionErrors[sid]).toBeUndefined()

      // Subsequent send error is recorded normally (NOT blocked by stale preserveUnknownError)
      cmdSpy.mockRejectedValueOnce(
        new ProtocolErrorException({
          code: 'rate_limited',
          message: 'Too many requests',
          retryable: true,
          recovery_action: { kind: 'none' },
        }),
      )
      await act(async () => {
        await useAppStore.getState().sendMessage(sid, 'Follow-up after unlock')
      })
      expect(useAppStore.getState().sessionErrors[sid]?.error.code).toBe('rate_limited')

      // 2. Also verify resolveRecoveryCheckpoint clears unknown_side_effect_in_flight (demo & tauri paths)
      await act(async () => {
        useAppStore.setState({
          sessionErrors: {
            [sid]: {
              session_id: sid,
              turn_id: 'turn-b1-unknown',
              error: {
                code: 'unknown_side_effect_in_flight',
                message: 'Write unconfirmed',
                retryable: false,
                recovery_action: { kind: 'none' },
              },
            },
          },
        })
      })
      await act(async () => {
        const ok = await useAppStore
          .getState()
          .resolveRecoveryCheckpoint('cmd-b1-1', 'act-b1-1', 'confirm_resume')
        expect(ok).toBe(true)
      })
      expect(useAppStore.getState().sessionErrors[sid]).toBeUndefined()
    } finally {
      querySpy.mockRestore()
      cmdSpy.mockRestore()
    }
  })

  it('B2: isolates session-level overrideBackendBySession out of heterogeneous group chats (capsule, handleBackendSelect, and wire send_message)', async () => {
    await setupDemoStore('en')
    const codexBackend = makeBackend({
      backend_id: 'codex',
      display_name: 'Codex',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
      available_models: ['gpt-6.3-astra'],
      model_descriptors: [
        {
          id: 'gpt-6.3-astra',
          display_name: 'GPT-6.3-Astra',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high'], default_value: 'medium' },
        },
      ],
    })
    const agyBackend = makeBackend({
      backend_id: 'agy',
      display_name: 'Agy',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
      available_models: ['gemini-4-neon'],
      model_descriptors: [
        {
          id: 'gemini-4-neon',
          display_name: 'Gemini Neon',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high'], default_value: 'high' },
        },
      ],
    })

    const st0 = useAppStore.getState()
    const now = Date.now()
    const chainA: FallbackChain = {
      chain_id: 'chain-b2-a',
      name: 'Codex A',
      shared: false,
      slots: [
        {
          backend_id: 'codex',
          model_id: 'gpt-6.3-astra',
          effort: 'low',
          permission_profile: null,
          health: { kind: 'ready' },
        },
      ],
      updated_at_ms: now,
    }
    const chainB: FallbackChain = {
      chain_id: 'chain-b2-b',
      name: 'Agy B',
      shared: false,
      slots: [
        {
          backend_id: 'agy',
          model_id: 'gemini-4-neon',
          effort: 'high',
          permission_profile: null,
          health: { kind: 'ready' },
        },
      ],
      updated_at_ms: now,
    }
    const botA: Bot = {
      ...st0.bots[0]!,
      bot_id: 'bot-b2-a',
      display_name: 'BotA',
      fallback_chain_id: chainA.chain_id,
    }
    const botB: Bot = {
      ...st0.bots[1]!,
      bot_id: 'bot-b2-b',
      display_name: 'BotB',
      fallback_chain_id: chainB.chain_id,
    }
    const grp: Group = {
      group_id: 'grp-b2-iso',
      display_name: 'Group B2',
      color_token: 'c2',
      member_bot_ids: [botA.bot_id, botB.bot_id],
      policy: { routing_mode: { kind: 'smart_route', max_active_bots: 2 }, max_bot_hops: 3 },
      created_at_ms: now,
      updated_at_ms: now,
    }
    const sid = 'sess-b2-group'
    const baseSnap = st0.snapshots[st0.activeSessionId!]!

    await act(async () => {
      useAppStore.setState({
        backends: [codexBackend, agyBackend],
        bots: [botA, botB],
        fallbackChains: [chainA, chainB],
        groups: [grp],
        activeSessionId: sid,
        sessions: [
          {
            ...baseSnap.summary,
            session_id: sid,
            target: { kind: 'group_chat', group_id: grp.group_id },
            workspace: { kind: 'unbound' },
          },
        ],
        snapshots: {
          [sid]: {
            ...baseSnap,
            summary: {
              ...baseSnap.summary,
              session_id: sid,
              target: { kind: 'group_chat', group_id: grp.group_id },
              workspace: { kind: 'unbound' },
            },
            entries: [],
          },
        },
        // Pre-seed stale session-level override pointing to Codex
        overrideBackendBySession: { [sid]: { backend_id: 'codex', model_id: 'gpt-6.3-astra' } },
        groupReplyTargetBySession: { [sid]: { mode: 'bot', botId: botB.bot_id } },
      })
    })

    const chatEl = await mountNode(<ChatView />)
    // 1. Focused BotB capsule must show Agy / Gemini Neon (NOT polluted by session-level Codex override)
    expect(chatEl.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('Gemini Neon')

    // 2. Wire send_message in group session sends override_backend_id: null, override_model_id: null
    const sentFrames: Array<Record<string, unknown>> = []
    const origCmd = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'send_message') {
        sentFrames.push(req as unknown as Record<string, unknown>)
        return { op: 'message_accepted', session_id: sid, user_entry_seq: 1, dispatched_turn_ids: [] }
      }
      return origCmd(req)
    })

    try {
      await act(async () => {
        await useAppStore.getState().sendMessage(sid, 'Ping BotB', [botB.bot_id])
      })
      expect(sentFrames).toHaveLength(1)
      expect(sentFrames[0].override_backend_id).toBeNull()
      expect(sentFrames[0].override_model_id).toBeNull()

      // 3. In non-Tauri mode, switching focused BotA's model via handleBackendSelect does NOT write overrideBackendBySession[sid] or pollute BotB
      await act(async () => {
        useAppStore.setState({
          overrideBackendBySession: {},
          groupReplyTargetBySession: { [sid]: { mode: 'bot', botId: botA.bot_id } },
        })
      })
      await act(async () => {
        chatEl.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
      })
      const portal = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
      await act(async () => {
        portal.querySelector<HTMLButtonElement>('[data-cascader-agent="agy"]')!.click()
      })
      await act(async () => {
        portal.querySelector<HTMLButtonElement>('[data-cascader-effort="low"]')!.click()
      })
      expect(useAppStore.getState().overrideBackendBySession[sid]).toBeUndefined()

      // Switch focus back to BotB -> still unpolluted Agy / Gemini Neon / High
      await act(async () => {
        useAppStore.getState().setGroupReplyTarget(sid, { mode: 'bot', botId: botB.bot_id })
      })
      expect(chatEl.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('Gemini Neon')
      expect(chatEl.querySelector('[data-cascader-trigger-effort]')?.textContent).toContain('High')
    } finally {
      cmdSpy.mockRestore()
    }
  })

  it('B3: prevents ghost dispatch when user deletes a popover-selected @BotName before sending', async () => {
    await setupDemoStore('zh-CN')
    const st0 = useAppStore.getState()
    const baseBot = st0.bots[0]!
    const now = Date.now()
    const feBot: Bot = { ...baseBot, bot_id: 'bot-fe-qa', display_name: '前端设计师-QA' }
    const revBot: Bot = { ...baseBot, bot_id: 'bot-rev-qa', display_name: '全栈审查师-QA' }
    const grp: Group = {
      group_id: 'grp-b3-ghost',
      display_name: 'Ghost Test Squad',
      color_token: 'c2',
      member_bot_ids: [feBot.bot_id, revBot.bot_id],
      policy: { routing_mode: { kind: 'mention_only' }, max_bot_hops: 3 },
      created_at_ms: now,
      updated_at_ms: now,
    }
    const sid = 'sess-b3-ghost'
    const onSend = vi.fn(async () => {})
    await act(async () => {
      useAppStore.setState({ bots: [feBot, revBot], groups: [grp], draftsBySession: { [sid]: '' } })
    })

    const el = await mountNode(
      <ChatComposer
        sessionId={sid}
        mac={false}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={grp}
        activeGroupMembers={[feBot, revBot]}
        focusedGroupBot={null}
        activeBackend={st0.backends[0] ?? null}
        activeModel="default"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={{ current: null }}
        onOpenFilePicker={() => {}}
        onSend={onSend}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )
    const textarea = el.querySelector<HTMLTextAreaElement>('[data-composer-input]')!

    // Pick bot-fe-qa via @ popover
    await act(async () => {
      setTextareaValue(textarea, '@')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-mention-option="bot-fe-qa"]')!.click()
    })
    expect(textarea.value).toContain('@前端设计师-QA')

    // User deletes @前端设计师-QA and replaces with @全栈审查师-QA 请审核
    await act(async () => {
      setTextareaValue(textarea, '@全栈审查师-QA 请审核')
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-send-btn]')!.click()
    })
    expect(onSend).toHaveBeenCalledTimes(1)
    expect(onSend).toHaveBeenLastCalledWith(undefined, ['bot-rev-qa'])
  })

  it('N1 (v1.1): enforces exact 128 KiB cumulative cap across multiple non-PDF text/code attachments (<= 128 KiB passes; 70 KiB + 70 KiB blocked in-batch and against existing)', async () => {
    // Cumulative == 128 KiB (64 KiB + 64 KiB = 131_072 B) passes cleanly
    const halfA = new File(['a'.repeat(64 * 1024)], 'half-a.ts', { type: 'text/plain' })
    const halfB = new File(['b'.repeat(64 * 1024)], 'half-b.ts', { type: 'text/plain' })
    const exactRes = await processIncomingAttachments(
      [
        { kind: 'file', file: halfA },
        { kind: 'file', file: halfB },
      ],
      [],
      'files',
      'truncated',
    )
    expect(exactRes.accepted.map((a) => a.fileName)).toEqual(['half-a.ts', 'half-b.ts'])
    expect(exactRes.skipped).toHaveLength(0)

    // Cumulative > 128 KiB (70 KiB + 70 KiB = 140 KiB) blocks second file in-batch
    const f1 = new File(['a'.repeat(70 * 1024)], 'part1.ts', { type: 'text/plain' })
    const f2 = new File(['b'.repeat(70 * 1024)], 'part2.ts', { type: 'text/plain' })

    const batchRes = await processIncomingAttachments(
      [
        { kind: 'file', file: f1 },
        { kind: 'file', file: f2 },
      ],
      [],
      'files',
      'truncated',
    )
    expect(batchRes.accepted.map((a) => a.fileName)).toEqual(['part1.ts'])
    expect(batchRes.skipped).toHaveLength(1)
    expect(batchRes.skipped[0]).toMatchObject({
      name: 'part2.ts',
      reason: 'text_file_too_large',
      sizeBytes: 140 * 1024,
      maxBytes: MAX_TEXT_DOCUMENT_BYTES,
      cumulative: true,
    })

    // Adding a second 70 KiB text file against existing 70 KiB text attachment is also skipped
    const f3 = new File(['c'.repeat(70 * 1024)], 'part3.md', { type: 'text/markdown' })
    const existingRes = await processIncomingAttachments(
      [{ kind: 'file', file: f3 }],
      batchRes.accepted,
      'files',
      'truncated',
    )
    expect(existingRes.accepted).toHaveLength(0)
    expect(existingRes.skipped[0]).toMatchObject({
      name: 'part3.md',
      reason: 'text_file_too_large',
      sizeBytes: 140 * 1024,
      maxBytes: MAX_TEXT_DOCUMENT_BYTES,
      cumulative: true,
    })
  })

  it('N2: suppresses duplicate unknown_side_effect_in_flight system_notice in multi-bot waves where another bot completed an assistant_message', async () => {
    await setupDemoStore('en')
    const st0 = useAppStore.getState()
    const sid = st0.activeSessionId!
    const botA = st0.bots[0]!
    const botB = st0.bots[1] ?? st0.bots[0]!
    const baseSnap = st0.snapshots[sid]!
    const now = Date.now()

    await act(async () => {
      useAppStore.setState({
        snapshots: {
          ...st0.snapshots,
          [sid]: {
            ...baseSnap,
            entries: [
              {
                seq: 1,
                session_id: sid,
                timestamp_ms: now - 4000,
                kind: { kind: 'user_message', text: 'Two-bot wave', attachments: [], mentions: [] },
              },
              {
                seq: 2,
                session_id: sid,
                timestamp_ms: now - 3000,
                kind: {
                  kind: 'assistant_message',
                  turn_id: 'turn-bot-a-done',
                  attempt_epoch: 1,
                  bot_id: botA.bot_id,
                  backend_id: 'codex',
                  model_id: 'gpt-6.3-astra',
                  text: 'Bot A completed cleanly.',
                  tool_receipts: [],
                },
              },
              {
                seq: 3,
                session_id: sid,
                timestamp_ms: now - 2000,
                kind: {
                  kind: 'system_notice',
                  code: 'unknown_side_effect_in_flight',
                  message: `[${botB.display_name}] External write could not be confirmed.`,
                  severity: 'alert',
                },
              },
            ],
          },
        },
        recoveryQueue: null,
        sessionErrors: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-bot-b-unknown',
            bot_id: botB.bot_id,
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'External write could not be confirmed.',
              retryable: false,
              recovery_action: {
                kind: 'inspect_unknown_side_effect',
                session_id: sid,
                turn_id: 'turn-bot-b-unknown',
              },
            },
          },
        },
      })
    })

    const el = await mountNode(<ChatView />)
    expect(el.querySelectorAll('[data-structured-error-card="true"]')).toHaveLength(1)
    expect(el.querySelector('[data-entry-seq="3"]')).toBeNull()
    expect(el.querySelector('[data-slot="session-inline-error"] [data-inspect-unknown-btn]')).not.toBeNull()
  })

  it('R2-B1 (G4 partial failure): preserves timeline [BotB] policy_hard_refusal red card when BotA completed an assistant_message', async () => {
    await setupDemoStore('en')
    const st0 = useAppStore.getState()
    const sid = st0.activeSessionId!
    const botA = st0.bots[0]!
    const botB = st0.bots[1] ?? st0.bots[0]!
    const baseSnap = st0.snapshots[sid]!
    const now = Date.now()

    await act(async () => {
      useAppStore.setState({
        snapshots: {
          ...st0.snapshots,
          [sid]: {
            ...baseSnap,
            entries: [
              {
                seq: 1,
                session_id: sid,
                timestamp_ms: now - 4000,
                kind: { kind: 'user_message', text: 'Two-bot partial failure', attachments: [], mentions: [] },
              },
              {
                seq: 2,
                session_id: sid,
                timestamp_ms: now - 3000,
                kind: {
                  kind: 'assistant_message',
                  turn_id: 'turn-A',
                  attempt_epoch: 1,
                  bot_id: botA.bot_id,
                  backend_id: 'codex',
                  model_id: 'gpt-6.3-astra',
                  text: 'Bot A answered successfully.',
                  tool_receipts: [],
                },
              },
              {
                seq: 3,
                session_id: sid,
                timestamp_ms: now - 2000,
                kind: {
                  kind: 'system_notice',
                  code: 'policy_hard_refusal',
                  message: `[${botB.display_name}] The current permissions do not allow this operation.`,
                  severity: 'alert',
                },
              },
            ],
          },
        },
        sessionErrors: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-B',
            bot_id: botB.bot_id,
            error: {
              code: 'policy_hard_refusal',
              message: 'The current permissions do not allow this operation.',
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          },
        },
      })
    })

    const el = await mountNode(<ChatView />)
    expect(el.querySelectorAll('[data-structured-error-card="true"]')).toHaveLength(1)
    expect(el.querySelector('[data-entry-seq="3"] [data-structured-error-bot]')?.textContent).toBe(
      botB.display_name,
    )
    expect(el.querySelector('[data-slot="session-inline-error"]')).toBeNull()
  })
})
