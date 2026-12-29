// V481-LISTBOTS-UI Regression Suite (INV-V48-SEC1-01..03, INV-V48-SEC1-07..08, INV-V48-SEC2-03..04, INV-V48-SEC3-06..08, INV-V48-SEC4-05..07, INV-V48-SEC6-04)
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import {
  assertValidDiffAnnotation,
  type ActiveRunEntry,
  type AgentBackendStatus,
  type AskWizardView,
  type AssemblyDraft,
  type Bot,
  type BrowserStatusEvent,
  type CommandRequest,
  type CommandResponse,
  type Group,
  type NeedsYouEntry,
  type ProtocolError,
  type QueryRequest,
  type QueryResponse,
  type SoulPolishResult,
  type StreamTopic,
  type TimelineEntry,
  type ToolReceiptSummary,
  type TurnDiffSnapshot,
  type UnifiedThreadRow,
} from '@hexagon/protocol-ts'
import { App } from '@/App'
import { BotIdentitySoulTab } from '@/components/bots/BotIdentitySoulTab'
import { ComposeAssembleBar } from '@/components/bots/ComposeAssembleBar'
import { ChatMessageList } from '@/components/chat/ChatMessageList'
import { AppShell } from '@/components/shell/AppShell'
import { RightWorkbench } from '@/components/shell/RightWorkbench'
import { ChatView } from '@/components/views/ChatView'
import { DiffWorkbenchPane } from '@/components/views/DiffWorkbenchPane'
import { NeedsYouView } from '@/components/views/NeedsYouView'
import { UnifiedThreadsView } from '@/components/views/UnifiedThreadsView'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DEFAULT_BROWSER_VIEWPORT } from '@/lib/browserViewport'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { validateDiffAnnotationRef } from '@/stores/workbenchSlice'
import { DemoTransport, ProtocolErrorException } from '@/transport'
import { useAppStore } from '@/store'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

let root: Root | null = null
let host: HTMLElement | null = null

function makeInvalidFrameError(): ProtocolErrorException {
  return new ProtocolErrorException({
    code: 'invalid_frame',
    message: 'frame length exceeds MAX_FRAME (65536 bytes)',
    retryable: false,
    recovery_action: { kind: 'none' },
  })
}

function createDeferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

async function setupDemoStore() {
  await i18n.changeLanguage('en')
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  return demo
}

function makePolishPreview(botId: string, baseSoulRev: number): SoulPolishResult {
  return {
    bot_id: botId,
    base_soul_rev: baseSoulRev,
    proposed_markdown: '# Polished Soul',
    diff_preview: '+ # Polished Soul',
    estimated_tokens_before: 12,
    estimated_tokens_after: 10,
  }
}

function makeComposeDraft(draftId: string): AssemblyDraft {
  return {
    draft_id: draftId,
    kind: 'group',
    bots: [
      {
        temp_id: 'tmp-bot-a',
        display_name: 'Tianheng Architect',
        color_token: 'c2',
        soul_markdown: '# Tianheng Architect\nDirect receipt merge verification.',
        recommended_slots: [
          {
            backend_id: 'backend-codex',
            model_id: 'gpt-5-codex',
            effort: 'medium',
            permission_profile: null,
            health: { kind: 'ready' },
          },
        ],
        tool_permissions: { kind: 'standard_workspace' },
      },
      {
        temp_id: 'tmp-bot-b',
        display_name: 'Tiansuan Reviewer',
        color_token: 'c4',
        soul_markdown: '# Tiansuan Reviewer\nVerifies catalog frame budgets.',
        recommended_slots: [
          {
            backend_id: 'backend-codex',
            model_id: 'gpt-5-codex',
            effort: 'medium',
            permission_profile: null,
            health: { kind: 'ready' },
          },
        ],
        tool_permissions: { kind: 'standard_workspace' },
      },
    ],
    group: {
      display_name: 'V481 Cure Squad',
      color_token: 'c3',
      policy: {
        routing_mode: { kind: 'smart_route', max_active_bots: 2 },
        max_bot_hops: 3,
      },
      member_temp_ids: ['tmp-bot-a', 'tmp-bot-b'],
    },
    rationale: 'Verify confirmComposeDraft resilience under oversized catalog.',
    ready_backend_count: 1,
    complete: true,
  }
}

function setNativeInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string) {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  document.body.innerHTML = ''
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    connectionError: null,
    hostAlert: null,
    soulPolishPreview: null,
    composeDraft: null,
    composeDraftId: null,
    composeLoading: false,
    composeCancelling: false,
    composeCancelled: false,
    composeError: null,
    overrideBackendBySession: {},
    selectedBotId: null,
    selectedGroupId: null,
    activeRuns: [],
    needsYouEntries: [],
    highlightedNeedsYouId: null,
    unifiedThreadsOpen: false,
    unifiedThreads: [],
    unifiedThreadsLoadedFilterKey: null,
    unifiedThreadsFilter: { statusFacet: null, workspaceScopeId: null, backendId: null },
    sidecarOpen: false,
    workbenchTabs: [{ id: 'wb-browser', kind: 'browser' }],
    activeWorkbenchTabId: 'wb-browser',
    turnDiffBySession: {},
    pendingDiffAnnotationsBySession: {},
    liveTurns: {},
    liveTurnsBySession: {},
  })
  useAppStore.getState().resetAskCollabState()
  useAppStore.getState().resetWorkbenchTransient()
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('V481-LISTBOTS-UI: Direct receipt consumption & refresh resilience', () => {
  it('INV-V48-SEC1-01: saveBotIdentityAndSoul (upsert_bot) consumes BotSaved directly with 0 list_bots calls even when list_bots rejects invalid_frame', async () => {
    const demo = await setupDemoStore()
    const created = await useAppStore.getState().createManualBot('Temp Role 48')
    expect(created).not.toBeNull()
    const bot = created!
    expect(bot.soul.soul_rev).toBe(1)

    const sessionForBot = useAppStore.getState().sessions[0]
    expect(sessionForBot).toBeDefined()

    useAppStore.setState({
      soulPolishPreview: makePolishPreview(bot.bot_id, bot.soul.soul_rev),
      overrideBackendBySession: {
        [sessionForBot.session_id]: { backend_id: 'backend-invalid-removed', model_id: 'model-invalid' },
      },
      toasts: [],
    })

    let listBotsCalls = 0
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_bots') {
        listBotsCalls += 1
        return Promise.reject(makeInvalidFrameError())
      }
      return origQuery(req)
    })

    const origCommand = demo.command.bind(demo)
    const sentOps: string[] = []
    vi.spyOn(demo, 'command').mockImplementation((req: CommandRequest): Promise<CommandResponse> => {
      sentOps.push(req.op)
      return origCommand(req)
    })

    const ok = await useAppStore
      .getState()
      .saveBotIdentityAndSoul(bot.bot_id, 'Tianheng 48', '# Tianheng 48\nStrict first-principles soul.')

    expect(ok).toBe(true)
    expect(sentOps).toEqual(['upsert_bot'])
    expect(listBotsCalls).toBe(0)

    const state = useAppStore.getState()
    const updated = state.bots.find((b) => b.bot_id === bot.bot_id)
    expect(updated).toBeDefined()
    expect(updated?.display_name).toBe('Tianheng 48')
    expect(updated?.soul.markdown).toBe('# Tianheng 48\nStrict first-principles soul.')
    expect(updated?.soul.soul_rev).toBe(2)
    expect(state.soulPolishPreview).toBeNull()
    expect(state.overrideBackendBySession[sessionForBot.session_id]).toBeUndefined()
    expect(state.toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    // Also verify BotIdentitySoulTab reflects rev upgrade and clears unsaved badge with 0 list_bots calls.
    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)

    const renderTab = async () => {
      const currentBot = useAppStore.getState().bots.find((b) => b.bot_id === bot.bot_id)!
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <BotIdentitySoulTab bot={currentBot} />
          </TooltipProvider>,
        )
      })
    }

    await renderTab()
    const nameInput = host.querySelector<HTMLInputElement>('input')!
    expect(nameInput.value).toBe('Tianheng 48')

    await act(async () => {
      setNativeInputValue(nameInput, 'Tiansuan 48')
    })
    expect(host.textContent).toContain(i18n.t('common.unsaved'))

    const saveBtn = Array.from(host.querySelectorAll<HTMLButtonElement>('button')).find(
      (btn) => btn.textContent?.trim() === i18n.t('bots.saveSoul'),
    )!
    expect(saveBtn.getAttribute('aria-disabled')).toBeNull()

    await act(async () => {
      saveBtn.click()
      await Promise.resolve()
    })
    await renderTab()

    expect(listBotsCalls).toBe(0)
    const afterUiSave = useAppStore.getState().bots.find((b) => b.bot_id === bot.bot_id)!
    expect(afterUiSave.display_name).toBe('Tiansuan 48')
    expect(afterUiSave.soul.soul_rev).toBe(3)
    expect(host.textContent).not.toContain(i18n.t('common.unsaved'))
  })

  it('INV-V48-SEC1-01b: saveBotIdentityAndSoul appends BotSaved receipt if bot was absent from local list', async () => {
    const demo = await setupDemoStore()
    const created = await useAppStore.getState().createManualBot('Append Check Bot')
    const bot = created!

    const deferred = createDeferred<CommandResponse>()
    const origCommand = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest) => {
      if (req.op === 'upsert_bot') {
        const realRes = await origCommand(req)
        deferred.resolve(realRes)
        return deferred.promise
      }
      return origCommand(req)
    })

    // Remove the bot locally right after starting save (same client) to verify append-if-absent path.
    const savePromise = useAppStore
      .getState()
      .saveBotIdentityAndSoul(bot.bot_id, 'Append Check Bot Renamed', '# Restored')
    useAppStore.setState((s) => ({ bots: s.bots.filter((b) => b.bot_id !== bot.bot_id) }))

    const ok = await savePromise
    expect(ok).toBe(true)
    const restored = useAppStore.getState().bots.filter((b) => b.bot_id === bot.bot_id)
    expect(restored).toHaveLength(1)
    expect(restored[0].display_name).toBe('Append Check Bot Renamed')
    expect(restored[0].soul.soul_rev).toBe(2)
  })

  it('INV-V48-SEC1-02: saveBotIdentityAndSoul (update_bot_soul) consumes BotSoulUpdated directly with 0 list_bots calls even when list_bots rejects invalid_frame', async () => {
    const demo = await setupDemoStore()
    const created = await useAppStore.getState().createManualBot('Soul Only Bot')
    expect(created).not.toBeNull()
    const bot = created!
    const prevUpdatedAt = bot.updated_at_ms

    useAppStore.setState({
      soulPolishPreview: makePolishPreview(bot.bot_id, bot.soul.soul_rev),
      toasts: [],
    })

    let listBotsCalls = 0
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_bots') {
        listBotsCalls += 1
        return Promise.reject(makeInvalidFrameError())
      }
      return origQuery(req)
    })

    const sentOps: string[] = []
    const expectedTimestamp = prevUpdatedAt + 5_000
    const origCommand = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      sentOps.push(req.op)
      const res = await origCommand(req)
      if (res.op === 'bot_soul_updated') {
        return {
          ...res,
          soul: {
            ...res.soul,
            updated_at_ms: expectedTimestamp,
          },
        }
      }
      return res
    })

    const ok = await useAppStore
      .getState()
      .saveBotIdentityAndSoul(bot.bot_id, bot.display_name, '# Updated Soul Only\nNo rename needed.')

    expect(ok).toBe(true)
    expect(sentOps).toEqual(['update_bot_soul'])
    expect(listBotsCalls).toBe(0)

    const state = useAppStore.getState()
    const updated = state.bots.find((b) => b.bot_id === bot.bot_id)
    expect(updated).toBeDefined()
    expect(updated?.display_name).toBe('Soul Only Bot')
    expect(updated?.soul.markdown).toBe('# Updated Soul Only\nNo rename needed.')
    expect(updated?.soul.soul_rev).toBe(2)
    expect(updated?.soul.updated_at_ms).toBe(expectedTimestamp)
    expect(updated?.updated_at_ms).toBe(expectedTimestamp)
    expect(state.soulPolishPreview).toBeNull()
    expect(state.toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
  })

  it('INV-V48-SEC1-03: client-switch generation guard prevents stale in-flight saveBotIdentityAndSoul and confirmComposeDraft from mutating new client state', async () => {
    // Part A: saveBotIdentityAndSoul (both upsert_bot and update_bot_soul)
    const clientA = await setupDemoStore()
    const botA = (await useAppStore.getState().createManualBot('ClientA Bot'))!

    const deferredUpsert = createDeferred<CommandResponse>()
    vi.spyOn(clientA, 'command').mockImplementation((req: CommandRequest) => {
      if (req.op === 'upsert_bot') return deferredUpsert.promise
      return Promise.reject(new Error(`unexpected command ${req.op}`))
    })

    const upsertPromise = useAppStore
      .getState()
      .saveBotIdentityAndSoul(botA.bot_id, 'ClientA Renamed', '# Stale Upsert')

    const clientB = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(clientB)
    await useAppStore.getState().bootstrap()
    const clientBPreview = makePolishPreview(useAppStore.getState().bots[0].bot_id, 1)
    useAppStore.setState({ soulPolishPreview: clientBPreview })
    const clientBBotIdsBefore = useAppStore.getState().bots.map((b) => b.bot_id)

    const staleSavedBot: Bot = {
      ...botA,
      display_name: 'ClientA Renamed',
      soul: { ...botA.soul, markdown: '# Stale Upsert', soul_rev: 2, updated_at_ms: botA.updated_at_ms + 100 },
      updated_at_ms: botA.updated_at_ms + 100,
    }
    deferredUpsert.resolve({ op: 'bot_saved', bot: staleSavedBot })

    expect(await upsertPromise).toBe(false)
    expect(useAppStore.getState().bots.map((b) => b.bot_id)).toEqual(clientBBotIdsBefore)
    expect(useAppStore.getState().bots.find((b) => b.bot_id === botA.bot_id)).toBeUndefined()
    expect(useAppStore.getState().soulPolishPreview).toEqual(clientBPreview)

    // Part B: saveBotIdentityAndSoul (update_bot_soul)
    const botB = (await useAppStore.getState().createManualBot('ClientB Soul Bot'))!
    const deferredSoul = createDeferred<CommandResponse>()
    vi.spyOn(clientB, 'command').mockImplementation((req: CommandRequest) => {
      if (req.op === 'update_bot_soul') return deferredSoul.promise
      return Promise.reject(new Error(`unexpected command ${req.op}`))
    })

    const soulPromise = useAppStore
      .getState()
      .saveBotIdentityAndSoul(botB.bot_id, botB.display_name, '# Stale Soul')

    const clientC = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(clientC)
    await useAppStore.getState().bootstrap()
    const clientCPreview = makePolishPreview(useAppStore.getState().bots[0].bot_id, 1)
    useAppStore.setState({ soulPolishPreview: clientCPreview })
    const clientCBotsSnapshot = useAppStore.getState().bots.map((b) => ({
      id: b.bot_id,
      rev: b.soul.soul_rev,
    }))

    deferredSoul.resolve({
      op: 'bot_soul_updated',
      bot_id: botB.bot_id,
      soul: { ...botB.soul, markdown: '# Stale Soul', soul_rev: 2, updated_at_ms: botB.updated_at_ms + 200 },
    })

    expect(await soulPromise).toBe(false)
    expect(useAppStore.getState().bots.map((b) => ({ id: b.bot_id, rev: b.soul.soul_rev }))).toEqual(
      clientCBotsSnapshot,
    )
    expect(useAppStore.getState().soulPolishPreview).toEqual(clientCPreview)

    // Part C: confirmComposeDraft in-flight during command AND during optional follow-up refresh
    const draft = makeComposeDraft('draft-guard-1')
    useAppStore.setState({ composeDraft: draft, composeDraftId: draft.draft_id })

    const deferredConfirm = createDeferred<CommandResponse>()
    vi.spyOn(clientC, 'command').mockImplementation((req: CommandRequest) => {
      if (req.op === 'confirm_compose_draft') return deferredConfirm.promise
      return Promise.reject(new Error(`unexpected command ${req.op}`))
    })

    const confirmPromise = useAppStore.getState().confirmComposeDraft(false)

    const clientD = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(clientD)
    await useAppStore.getState().bootstrap()
    const clientDBotIds = useAppStore.getState().bots.map((b) => b.bot_id)
    const clientDGroupIds = useAppStore.getState().groups.map((g) => g.group_id)

    const staleCreatedBot: Bot = {
      ...botA,
      bot_id: 'bot-stale-compose',
      display_name: 'Stale Compose Bot',
    }
    const staleCreatedGroup: Group = {
      group_id: 'group-stale-compose',
      display_name: 'Stale Compose Group',
      color_token: 'c1',
      member_bot_ids: [staleCreatedBot.bot_id],
      policy: { routing_mode: { kind: 'mention_only' }, max_bot_hops: 2 },
      created_at_ms: 1000,
      updated_at_ms: 1000,
    }
    deferredConfirm.resolve({
      op: 'compose_draft_confirmed',
      created_bots: [staleCreatedBot],
      created_group: staleCreatedGroup,
      started_session: null,
    })

    await confirmPromise
    expect(useAppStore.getState().bots.map((b) => b.bot_id)).toEqual(clientDBotIds)
    expect(useAppStore.getState().groups.map((g) => g.group_id)).toEqual(clientDGroupIds)
    expect(useAppStore.getState().selectedGroupId).toBeNull()

    // Part D: confirmComposeDraft client switch while optional list_bots refresh is in flight
    const draft2 = makeComposeDraft('draft-guard-2')
    useAppStore.setState({ composeDraft: draft2, composeDraftId: draft2.draft_id })
    const deferredListBots = createDeferred<QueryResponse>()
    const origClientDQuery = clientD.query.bind(clientD)
    vi.spyOn(clientD, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'list_bots') return deferredListBots.promise
      return origClientDQuery(req)
    })

    const confirmRefreshPromise = useAppStore.getState().confirmComposeDraft(false)
    // Wait until confirm_compose_draft finishes and enters the optional refresh await.
    await vi.waitFor(() => {
      expect(useAppStore.getState().composeDraft).toBeNull()
    })

    const clientE = new DemoTransport({ streamDelayMs: 0 })
    await useAppStore.getState().setClient(clientE)
    await useAppStore.getState().bootstrap()
    const clientEBotIds = useAppStore.getState().bots.map((b) => b.bot_id)
    const clientEGroupIds = useAppStore.getState().groups.map((g) => g.group_id)

    deferredListBots.resolve({ op: 'bot_list', bots: [staleCreatedBot] })
    await confirmRefreshPromise

    expect(useAppStore.getState().bots.map((b) => b.bot_id)).toEqual(clientEBotIds)
    expect(useAppStore.getState().groups.map((g) => g.group_id)).toEqual(clientEGroupIds)
    expect(useAppStore.getState().selectedGroupId).toBeNull()
  })

  it('confirmComposeDraft merges created_bots and created_group cleanly even when list_bots and list_groups fail with invalid_frame', async () => {
    const demo = await setupDemoStore()
    const draft = makeComposeDraft('draft-resilience-1')
    const initialBotIds = new Set(useAppStore.getState().bots.map((b) => b.bot_id))
    const initialGroupIds = new Set(useAppStore.getState().groups.map((g) => g.group_id))

    useAppStore.setState({
      composeDraft: draft,
      composeDraftId: draft.draft_id,
      composeLoading: false,
      composeError: null,
    })

    const rejectedOps: string[] = []
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest): Promise<QueryResponse> => {
      if (
        req.op === 'list_bots' ||
        req.op === 'list_groups' ||
        req.op === 'list_fallback_chains' ||
        req.op === 'list_sessions'
      ) {
        rejectedOps.push(req.op)
        return Promise.reject(makeInvalidFrameError())
      }
      return origQuery(req)
    })

    await useAppStore.getState().confirmComposeDraft(false)

    expect(rejectedOps).toEqual(
      expect.arrayContaining(['list_bots', 'list_groups', 'list_fallback_chains', 'list_sessions']),
    )

    const state = useAppStore.getState()
    expect(state.composeError).toBeNull()
    expect(state.composeDraft).toBeNull()
    expect(state.composeDraftId).toBeNull()
    expect(state.composeLoading).toBe(false)

    const newBots = state.bots.filter((b) => !initialBotIds.has(b.bot_id))
    expect(newBots.map((b) => b.display_name)).toEqual(['Tianheng Architect', 'Tiansuan Reviewer'])
    // Deduplication check: all bot_ids are unique
    expect(new Set(state.bots.map((b) => b.bot_id)).size).toBe(state.bots.length)

    const newGroups = state.groups.filter((g) => !initialGroupIds.has(g.group_id))
    expect(newGroups).toHaveLength(1)
    expect(newGroups[0].display_name).toBe('V481 Cure Squad')
    expect(new Set(state.groups.map((g) => g.group_id)).size).toBe(state.groups.length)
    expect(state.selectedGroupId).toBe(newGroups[0].group_id)
    expect(state.selectedBotId).toBeNull()
  })

  it('INV-V48-SEC1-07: bootstrap keeps connected=true when individual list/usage queries fail with invalid_frame, and fails closed when protocol_info fails', async () => {
    await i18n.changeLanguage('en')
    const demo = new DemoTransport({ streamDelayMs: 0 })
    const origQuery = demo.query.bind(demo)
    const failingOps = new Set<QueryRequest['op']>(['list_bots', 'list_sessions', 'get_usage_report'])
    const failedHits: string[] = []
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest): Promise<QueryResponse> => {
      if (failingOps.has(req.op)) {
        failedHits.push(req.op)
        return Promise.reject(makeInvalidFrameError())
      }
      return origQuery(req)
    })
    const origCmd = demo.command.bind(demo)
    let createSessionCalls = 0
    vi.spyOn(demo, 'command').mockImplementation((req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'create_session') createSessionCalls += 1
      return origCmd(req)
    })

    await useAppStore.getState().setClient(demo)
    useAppStore.setState({ toasts: [] })
    await useAppStore.getState().bootstrap()

    const stateAfterPartial = useAppStore.getState()
    expect(failedHits).toEqual(expect.arrayContaining(['list_bots', 'list_sessions', 'get_usage_report']))
    expect(stateAfterPartial.connected).toBe(true)
    expect(stateAfterPartial.bootstrapping).toBe(false)
    expect(stateAfterPartial.connectionError).toBeNull()
    expect(stateAfterPartial.bots).toEqual([])
    expect(stateAfterPartial.sessions).toEqual([])
    expect(stateAfterPartial.usageReport).toBeNull()
    // Remaining queries still hydrated cleanly.
    expect(stateAfterPartial.groups.length).toBeGreaterThan(0)
    expect(stateAfterPartial.fallbackChains.length).toBeGreaterThan(0)
    expect(stateAfterPartial.backends.length).toBeGreaterThan(0)
    // Non-blocking warning toast surfaced; no spurious create_session when list_sessions failed.
    expect(stateAfterPartial.toasts.some((t) => t.tone === 'err' && t.code === 'invalid_frame')).toBe(true)
    expect(createSessionCalls).toBe(0)

    // Verify remaining 3 P0 queries (list_groups, list_fallback_chains, list_backends) also degrade gracefully.
    const demo2 = new DemoTransport({ streamDelayMs: 0 })
    const origQuery2 = demo2.query.bind(demo2)
    const failingOps2 = new Set<QueryRequest['op']>(['list_groups', 'list_fallback_chains', 'list_backends'])
    vi.spyOn(demo2, 'query').mockImplementation((req: QueryRequest): Promise<QueryResponse> => {
      if (failingOps2.has(req.op)) return Promise.reject(makeInvalidFrameError())
      return origQuery2(req)
    })
    await useAppStore.getState().setClient(demo2)
    useAppStore.setState({ toasts: [] })
    await useAppStore.getState().bootstrap()
    const stateAfterPartial2 = useAppStore.getState()
    expect(stateAfterPartial2.connected).toBe(true)
    expect(stateAfterPartial2.bots.length).toBeGreaterThan(0)
    expect(stateAfterPartial2.sessions.length).toBeGreaterThan(0)
    expect(stateAfterPartial2.groups).toEqual([])
    expect(stateAfterPartial2.fallbackChains).toEqual([])
    expect(stateAfterPartial2.backends).toEqual([])
    expect(stateAfterPartial2.toasts.some((t) => t.tone === 'err' && t.code === 'invalid_frame')).toBe(true)

    // protocol_info remains the sole connectivity gate: failing it sets connected=false.
    const demo3 = new DemoTransport({ streamDelayMs: 0 })
    const origQuery3 = demo3.query.bind(demo3)
    vi.spyOn(demo3, 'query').mockImplementation((req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'protocol_info') return Promise.reject(makeInvalidFrameError())
      return origQuery3(req)
    })
    await useAppStore.getState().setClient(demo3)
    await useAppStore.getState().bootstrap()
    const stateAfterProtoFail = useAppStore.getState()
    expect(stateAfterProtoFail.connected).toBe(false)
    expect(stateAfterProtoFail.bootstrapping).toBe(false)
    expect(stateAfterProtoFail.connectionError?.code).toBe('invalid_frame')
  })

  it('INV-V48-SEC1-08: bootstrap survives list_bots + list_sessions + subscribe(cua_global_status/usage_micro_card/backend_status) bare InvalidFrame without TypeError/orphan session/null subRegistry, and App never renders raw InvalidFrame', async () => {
    await i18n.changeLanguage('zh-CN')
    const bareInvalidFrame = (): ProtocolErrorException =>
      new ProtocolErrorException({
        code: 'invalid_frame',
        message: 'InvalidFrame',
        details: null,
        retryable: false,
        recovery_action: { kind: 'none' },
      })

    // Part A: list_bots + list_sessions + subscribe(cua_global_status) reject with bare InvalidFrame.
    const demo = new DemoTransport({ streamDelayMs: 0 })
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_bots' || req.op === 'list_sessions') {
        return Promise.reject(bareInvalidFrame())
      }
      return origQuery(req)
    })

    const origSubscribe = demo.subscribe.bind(demo)
    const unsubscribedTopics: string[] = []
    const rejectedTopics: string[] = []
    vi.spyOn(demo, 'subscribe').mockImplementation(async (topic: StreamTopic, handlers, opts) => {
      if (topic.kind === 'cua_global_status') {
        rejectedTopics.push(topic.kind)
        return Promise.reject(bareInvalidFrame())
      }
      const handle = await origSubscribe(topic, handlers, opts)
      return {
        ...handle,
        unsubscribe: async () => {
          unsubscribedTopics.push(topic.kind)
          await handle.unsubscribe()
        },
      }
    })

    const origCommand = demo.command.bind(demo)
    let createSessionCalls = 0
    vi.spyOn(demo, 'command').mockImplementation((req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'create_session') createSessionCalls += 1
      return origCommand(req)
    })

    await useAppStore.getState().setClient(demo)
    useAppStore.setState({ toasts: [] })
    await expect(useAppStore.getState().bootstrap()).resolves.toBeUndefined()

    const stateAfterA = useAppStore.getState()
    expect(rejectedTopics).toEqual(['cua_global_status'])
    expect(stateAfterA.connected).toBe(true)
    expect(stateAfterA.bootstrapping).toBe(false)
    expect(stateAfterA.connectionError).toBeNull()
    expect(createSessionCalls).toBe(0)
    expect(stateAfterA.bots).toEqual([])
    expect(stateAfterA.sessions).toEqual([])
    // Healthy queries still hydrate normally.
    expect(stateAfterA.groups.length).toBeGreaterThan(0)
    expect(stateAfterA.fallbackChains.length).toBeGreaterThan(0)
    expect(stateAfterA.backends.length).toBeGreaterThan(0)
    expect(stateAfterA.usageReport).not.toBeNull()
    // Non-blocking error toast surfaced with localized copy (zero raw "InvalidFrame").
    const invalidFrameToast = stateAfterA.toasts.find((t) => t.tone === 'err' && t.code === 'invalid_frame')
    expect(invalidFrameToast).toBeDefined()
    expect(invalidFrameToast?.text).toBe(zhCnLocale.errors.invalidFrame)
    expect(invalidFrameToast?.text).not.toContain('InvalidFrame')

    // Cleanup/dispose runs cleanly without touching any null subscription handle.
    await expect(useAppStore.getState().disposeTransport()).resolves.toBeUndefined()
    expect(unsubscribedTopics).toEqual(expect.arrayContaining(['usage_micro_card', 'backend_status']))
    expect(unsubscribedTopics).not.toContain('cua_global_status')

    // Part B: usage_micro_card + backend_status subscriptions rejecting also degrade gracefully.
    const demo2 = new DemoTransport({ streamDelayMs: 0 })
    const origSub2 = demo2.subscribe.bind(demo2)
    const unsub2: string[] = []
    vi.spyOn(demo2, 'subscribe').mockImplementation(async (topic: StreamTopic, handlers, opts) => {
      if (topic.kind === 'usage_micro_card' || topic.kind === 'backend_status') {
        return Promise.reject(bareInvalidFrame())
      }
      const handle = await origSub2(topic, handlers, opts)
      return {
        ...handle,
        unsubscribe: async () => {
          unsub2.push(topic.kind)
          await handle.unsubscribe()
        },
      }
    })
    await useAppStore.getState().setClient(demo2)
    useAppStore.setState({ toasts: [] })
    await expect(useAppStore.getState().bootstrap()).resolves.toBeUndefined()
    expect(useAppStore.getState().connected).toBe(true)
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err' && t.code === 'invalid_frame')).toBe(true)
    await expect(useAppStore.getState().disposeTransport()).resolves.toBeUndefined()
    expect(unsub2).toContain('cua_global_status')

    // Part C: App renders localized human-readable copy for both connectionError and hostAlert with ZERO raw "InvalidFrame".
    await setupDemoStore()
    await i18n.changeLanguage('zh-CN')
    const bareErr: ProtocolError = {
      code: 'invalid_frame',
      message: 'InvalidFrame',
      details: null,
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    useAppStore.setState({
      activeView: 'chat',
      connectionError: bareErr,
      hostAlert: { error: bareErr, requestId: 'host_req_sec1c' },
    })

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <App autoBootstrap={false} macOverride={true} />
        </TooltipProvider>,
      )
    })
    await flushUiTicks()

    const liveRegionZh = host.querySelector<HTMLElement>('[data-host-alert-live]')!
    expect(liveRegionZh).not.toBeNull()
    expect(liveRegionZh.textContent).toBe(zhCnLocale.errors.invalidFrame)

    const hostAlertElZh = host.querySelector<HTMLElement>('[data-slot="host-alert"]')!
    expect(hostAlertElZh).not.toBeNull()
    expect(hostAlertElZh.textContent).toContain(zhCnLocale.errors.invalidFrame)

    const connErrElZh = host.querySelector<HTMLElement>('[data-slot="inline-error"]')!
    expect(connErrElZh).not.toBeNull()
    expect(connErrElZh.textContent).toContain(zhCnLocale.errors.invalidFrame)

    expect(host.textContent).not.toContain('InvalidFrame')

    // Verify English locale parity as well.
    await act(async () => {
      await i18n.changeLanguage('en')
    })
    await flushUiTicks()

    expect(host.querySelector<HTMLElement>('[data-host-alert-live]')!.textContent).toBe(enLocale.errors.invalidFrame)
    expect(host.querySelector<HTMLElement>('[data-slot="host-alert"]')!.textContent).toContain(
      enLocale.errors.invalidFrame,
    )
    expect(host.querySelector<HTMLElement>('[data-slot="inline-error"]')!.textContent).toContain(
      enLocale.errors.invalidFrame,
    )
    expect(host.textContent).not.toContain('InvalidFrame')
  })

  it('INV-V48-SEC2-03: ComposeAssembleBar localizes bare ValidationFailed, all 11 compose.rs validation strings, and offline rationale across 7 locales while preserving Conflict/SecretRedaction/ExecVerifyError', async () => {
    await setupDemoStore()
    await i18n.changeLanguage('zh-CN')

    const bareValidationErr: ProtocolError = {
      code: 'validation_failed',
      message: 'ValidationFailed',
      details: null,
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    const offlineDraft: AssemblyDraft = {
      ...makeComposeDraft('draft-sec2-03'),
      rationale: 'Offline template · no model connected',
    }
    useAppStore.setState({ composeError: bareValidationErr, composeDraft: offlineDraft })

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    const renderBar = async () => {
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <ComposeAssembleBar />
          </TooltipProvider>,
        )
      })
    }

    await renderBar()
    const errBox = host.querySelector<HTMLElement>('[data-slot="compose-error"]')!
    expect(errBox).not.toBeNull()
    expect(errBox.textContent).toContain(zhCnLocale.errors.validationFailed)
    expect(errBox.textContent).not.toContain('ValidationFailed')

    const rationaleEl = host.querySelector<HTMLElement>('[data-compose-rationale]')!
    expect(rationaleEl.textContent).toBe(zhCnLocale.bots.composeOfflineTemplateRationale)
    expect(rationaleEl.textContent).not.toContain('Offline template')

    // All 11 verbatim backend compose.rs validation_failed strings map cleanly to localized non-English zh-CN copy.
    const verbatimCases: ReadonlyArray<readonly [string, keyof typeof zhCnLocale.errors]> = [
      ['Draft ID mismatch', 'composeDraftIdMismatch'],
      ['Draft is incomplete', 'composeDraftIncomplete'],
      ['Draft kind and group do not match', 'composeDraftKindGroupMismatch'],
      ['Draft must contain 1 to 16 bots', 'composeBotCountOutOfRange'],
      ['Bot draft must contain exactly one bot', 'composeSingleBotExpected'],
      ['Missing temporary bot ID', 'composeMissingTempBotId'],
      ['Duplicate temporary bot ID', 'composeDuplicateTempBotId'],
      ['Group members must match draft bots', 'composeGroupMembersMismatch'],
      ['Lead bot must be a group member', 'composeLeadBotNotMember'],
      ['Missing fallback slots', 'composeMissingFallbackSlots'],
      ['Invalid fallback slots', 'composeInvalidFallbackSlots'],
    ]

    for (const [verbatimMsg, key] of verbatimCases) {
      const formatted = formatProtocolErrorMessage({
        code: 'validation_failed',
        message: verbatimMsg,
        details: null,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
      expect(formatted).toBe(zhCnLocale.errors[key])
      expect(formatted).not.toBe(verbatimMsg)
      expect(CJK_RE.test(formatted)).toBe(true)

      // Tolerates optional trailing period / surrounding whitespace.
      const formattedPunct = formatProtocolErrorMessage({
        code: 'validation_failed',
        message: `  ${verbatimMsg}.  `,
        details: null,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
      expect(formattedPunct).toBe(zhCnLocale.errors[key])
    }

    // 7-locale parity, 0 FORBIDDEN_RE hits, and 0 Latin CJK leaks across all 12 new keys.
    const locales = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    } as const
    const latinLocales = new Set(['en', 'es', 'fr', 'pt'])
    for (const [lang, loc] of Object.entries(locales)) {
      const rationaleVal = loc.bots.composeOfflineTemplateRationale
      expect(rationaleVal.trim().length, `${lang}.bots.composeOfflineTemplateRationale`).toBeGreaterThan(0)
      expect(FORBIDDEN_RE.test(rationaleVal), `${lang}.bots.composeOfflineTemplateRationale FORBIDDEN_RE`).toBe(false)
      if (latinLocales.has(lang)) {
        expect(CJK_RE.test(rationaleVal), `${lang}.bots.composeOfflineTemplateRationale Latin CJK`).toBe(false)
      }
      for (const [, errKey] of verbatimCases) {
        const val = loc.errors[errKey]
        expect(val.trim().length, `${lang}.errors.${errKey}`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(val), `${lang}.errors.${errKey} FORBIDDEN_RE`).toBe(false)
        if (latinLocales.has(lang)) {
          expect(CJK_RE.test(val), `${lang}.errors.${errKey} Latin CJK`).toBe(false)
        }
      }
    }

    // Preserve existing Conflict, SecretRedactionBlocked, and ExecVerifyError routing untouched.
    expect(
      formatProtocolErrorMessage({
        code: 'conflict',
        message: 'Conflict',
        details: null,
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).toBe(zhCnLocale.errors.conflict)
    expect(
      formatProtocolErrorMessage({
        code: 'secret_redaction_blocked',
        message: 'SecretRedactionBlocked',
        details: null,
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).toBe(zhCnLocale.errors.secretRedactionBlocked)
    expect(
      formatProtocolErrorMessage({
        code: 'validation_failed',
        message: 'executable file does not exist: /usr/local/bin/missing-cli',
        details: null,
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    ).toBe(zhCnLocale.tier0Manifest.errors.execNotFound)
  })

  it('INV-V48-SEC2-04: confirmComposeDraft clears stale composeError on retry start and confirm success, and ComposeAssembleBar disables add-member at 16 bots', async () => {
    const demo = await setupDemoStore()
    const draft = makeComposeDraft('draft-sec2-04')
    const staleErr: ProtocolError = {
      code: 'validation_failed',
      message: 'Draft is incomplete',
      details: null,
      retryable: false,
      recovery_action: { kind: 'none' },
    }
    useAppStore.setState({
      composeDraft: draft,
      composeDraftId: draft.draft_id,
      composeError: staleErr,
    })

    const deferredConfirm = createDeferred<CommandResponse>()
    const origCommand = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest) => {
      if (req.op === 'confirm_compose_draft') {
        const res = await origCommand(req)
        // Return deferred so we can observe composeError === null BEFORE the RPC resolves.
        void deferredConfirm.promise
        return deferredConfirm.promise.then(() => res)
      }
      return origCommand(req)
    })

    const confirmPromise = useAppStore.getState().confirmComposeDraft(false)
    // Stale composeError must be cleared immediately on retry start (while RPC is still in-flight).
    expect(useAppStore.getState().composeError).toBeNull()

    deferredConfirm.resolve({ op: 'compose_draft_confirmed', created_bots: [], created_group: null, started_session: null })
    await confirmPromise
    expect(useAppStore.getState().composeError).toBeNull()
    expect(useAppStore.getState().composeDraft).toBeNull()

    // 16-member hard cap disables [data-compose-add-member] in ComposeAssembleBar.
    const makeFifteenMemberDraft = (): AssemblyDraft => {
      const base = makeComposeDraft('draft-cap-16')
      const template = base.bots[0]
      const bots = Array.from({ length: 15 }, (_, idx) => ({
        ...template,
        temp_id: `tmp-bot-${idx + 1}`,
        display_name: `Specialist ${idx + 1}`,
      }))
      return {
        ...base,
        bots,
        group: {
          ...base.group!,
          member_temp_ids: bots.map((b) => b.temp_id),
        },
      }
    }

    useAppStore.setState({ composeDraft: makeFifteenMemberDraft(), composeError: null })
    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    const renderBar = async () => {
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <ComposeAssembleBar />
          </TooltipProvider>,
        )
      })
    }

    await renderBar()
    const addBtnBefore = host.querySelector<HTMLButtonElement>('[data-compose-add-member]')!
    expect(addBtnBefore).not.toBeNull()
    expect(addBtnBefore.getAttribute('aria-disabled')).toBeNull()

    await act(async () => {
      addBtnBefore.click()
    })
    await renderBar()

    expect(useAppStore.getState().composeDraft?.bots).toHaveLength(16)
    const addBtnAtCap = host.querySelector<HTMLButtonElement>('[data-compose-add-member]')!
    expect(addBtnAtCap.getAttribute('aria-disabled')).toBe('true')

    // Clicking disabled button at 16 members must remain inert and never add a 17th member.
    await act(async () => {
      addBtnAtCap.click()
    })
    expect(useAppStore.getState().composeDraft?.bots).toHaveLength(16)
  })
})

function makeSec3Wizard(overrides: Partial<AskWizardView> & { wizard_id: string; session_id: string; turn_id: string }): AskWizardView {
  const now = Date.now()
  return {
    bot_id: 'bot-architect',
    state: 'pending',
    questions: [
      {
        question_id: 'q-1',
        header: 'Execution Strategy',
        prompt: 'Choose the rollout path.',
        multi_select: false,
        allow_custom_text: true,
        options: [
          { option_id: 'opt-a', label: 'Canary rollout', description: 'Gradual traffic shift', recommended: true },
          { option_id: 'opt-b', label: 'Immediate rollout', description: 'All traffic at once', recommended: false },
        ],
      },
    ],
    draft_answers: [],
    created_at_ms: now,
    expires_at_ms: now + 300_000,
    updated_at_ms: now,
    needs_you_item_id: null,
    ...overrides,
  }
}

async function flushUiTicks(rounds = 4) {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

describe('V481-LISTBOTS-UI §3 (U1–U3): Cross-session NeedsYou wizards, turn_failed retention + in-place expired submit, and Threads UUID/Enter', () => {
  it('INV-V48-SEC3-06: NeedsYouView surfaces active pending/drafted & expired wizards beyond 100-session cap via activeRuns & entries, bidirectionally deduplicates against visibleEntries, updates AppShell badge, and jumps back to session', async () => {
    const demo = await setupDemoStore()
    const bgRunSessionId = 'sess-beyond-100-active-run'
    const bgEntrySessionId = 'sess-beyond-100-needs-you'

    // Confirm neither background session is in the paginated sessions list (simulating >100-session cap)
    expect(useAppStore.getState().sessions.some((s) => s.session_id === bgRunSessionId)).toBe(false)
    expect(useAppStore.getState().sessions.some((s) => s.session_id === bgEntrySessionId)).toBe(false)

    const activePendingWiz = makeSec3Wizard({
      wizard_id: '01950000-0000-7000-8000-000000000301',
      session_id: bgRunSessionId,
      turn_id: 'turn-bg-run',
      state: 'pending',
      needs_you_item_id: 'ny-dup-by-item-id',
      updated_at_ms: 3000,
    })
    const activeDraftedWiz = makeSec3Wizard({
      wizard_id: '01950000-0000-7000-8000-000000000302',
      session_id: bgEntrySessionId,
      turn_id: 'turn-bg-entry',
      state: 'drafted',
      needs_you_item_id: null,
      updated_at_ms: 2500,
    })
    const expiredWiz = makeSec3Wizard({
      wizard_id: '01950000-0000-7000-8000-000000000303',
      session_id: bgEntrySessionId,
      turn_id: 'turn-bg-expired',
      state: 'expired_to_needs_you',
      needs_you_item_id: 'ny-dup-expired',
      updated_at_ms: 2000,
    })

    const activeRunEntry: ActiveRunEntry = {
      session_id: bgRunSessionId,
      turn_id: 'turn-bg-run',
      bot_id: 'bot-architect',
      session_title: 'Background Run >100',
      phase: 'waiting_approval',
      started_at_ms: 1000,
      updated_at_ms: 3000,
    }
    const nyDupByItemId: NeedsYouEntry = {
      item_id: 'ny-dup-by-item-id',
      title: 'Bot question',
      summary: 'Duplicate keyed by needs_you_item_id',
      severity: 'medium',
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: 3000,
      detail: {
        kind: 'bot_question',
        session_id: bgRunSessionId,
        turn_id: 'turn-bg-run',
        bot_id: 'bot-architect',
        question: 'Choose the rollout path.',
        allow_multiple: false,
        options: [{ option_id: 'opt-a', label: 'Canary rollout', description: '', recommended: true }],
      },
    }
    const nyDupByWizardId: NeedsYouEntry = {
      item_id: activeDraftedWiz.wizard_id,
      title: 'Bot question',
      summary: 'Duplicate keyed by wizard_id',
      severity: 'medium',
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: 2500,
      detail: {
        kind: 'bot_question',
        session_id: bgEntrySessionId,
        turn_id: 'turn-bg-entry',
        bot_id: 'bot-architect',
        question: 'Choose the rollout path.',
        allow_multiple: false,
        options: [{ option_id: 'opt-a', label: 'Canary rollout', description: '', recommended: true }],
      },
    }
    const nyDupExpired: NeedsYouEntry = {
      item_id: 'ny-dup-expired',
      title: 'Bot question',
      summary: 'Duplicate expired wizard mirror',
      severity: 'medium',
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: 2000,
      detail: {
        kind: 'bot_question',
        session_id: bgEntrySessionId,
        turn_id: 'turn-bg-expired',
        bot_id: 'bot-architect',
        question: 'Choose the rollout path.',
        allow_multiple: false,
        options: [{ option_id: 'opt-a', label: 'Canary rollout', description: '', recommended: true }],
      },
    }
    const nyUnrelated: NeedsYouEntry = {
      item_id: 'ny-unrelated-standalone',
      title: 'Review workspace selection',
      summary: 'This bot has no default workspace.',
      severity: 'info',
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: 1500,
      detail: {
        kind: 'look_around_suggestion',
        suggestion: {
          suggestion_id: 'sug-1',
          bot_id: 'bot-architect',
          title: 'Review workspace selection',
          evidence_summary: 'This bot has no default workspace.',
          status: 'pending',
          created_at_ms: 1500,
        },
      },
    }

    const queriedWizardSessions: string[] = []
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_needs_you') {
        return {
          op: 'needs_you_list',
          entries: [nyDupByItemId, nyDupByWizardId, nyDupExpired, nyUnrelated],
        }
      }
      if (req.op === 'list_ask_wizards') {
        queriedWizardSessions.push(req.session_id)
        if (req.session_id === bgRunSessionId) {
          return { op: 'ask_wizard_list', session_id: req.session_id, wizards: [activePendingWiz] }
        }
        if (req.session_id === bgEntrySessionId) {
          return {
            op: 'ask_wizard_list',
            session_id: req.session_id,
            wizards: [activeDraftedWiz, expiredWiz],
          }
        }
        return { op: 'ask_wizard_list', session_id: req.session_id, wizards: [] }
      }
      if (req.op === 'list_question_bubbles') {
        return { op: 'question_bubble_list', parent_session_id: req.parent_session_id, bubbles: [] }
      }
      return origQuery(req)
    })

    const origSelectSession = useAppStore.getState().selectSession
    const selectSpy = vi.fn<typeof origSelectSession>(async () => {})
    useAppStore.setState({
      activeView: 'needs-you',
      activeRuns: [activeRunEntry],
      needsYouEntries: [nyDupByItemId, nyDupByWizardId, nyDupExpired, nyUnrelated],
      selectSession: selectSpy,
    })

    try {
      host = document.createElement('div')
      document.body.appendChild(host)
      root = createRoot(host)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <AppShell>
              <NeedsYouView />
            </AppShell>
          </TooltipProvider>,
        )
      })
      await flushUiTicks()

      // Broke past 100-session cap via both activeRuns and needsYouEntries
      expect(queriedWizardSessions).toContain(bgRunSessionId)
      expect(queriedWizardSessions).toContain(bgEntrySessionId)

      // Active wizards (pending + drafted) AND expired wizards both render
      const activeSection = host.querySelector('[data-slot="needs-you-active-wizards"]')
      expect(activeSection).not.toBeNull()
      expect(activeSection?.querySelector(`[data-wizard-id="${activePendingWiz.wizard_id}"]`)).not.toBeNull()
      expect(activeSection?.querySelector(`[data-wizard-id="${activeDraftedWiz.wizard_id}"]`)).not.toBeNull()

      const expiredSection = host.querySelector('[data-slot="needs-you-expired-wizards"]')
      expect(expiredSection).not.toBeNull()
      expect(expiredSection?.querySelector(`[data-wizard-id="${expiredWiz.wizard_id}"]`)).not.toBeNull()

      // Bidirectional deduplication: all 3 mirrored NeedsYouEntries are suppressed; unrelated entry remains
      expect(host.querySelector('[data-needs-you-card="ny-dup-by-item-id"]')).toBeNull()
      expect(host.querySelector(`[data-needs-you-card="${activeDraftedWiz.wizard_id}"]`)).toBeNull()
      expect(host.querySelector('[data-needs-you-card="ny-dup-expired"]')).toBeNull()
      expect(host.querySelector('[data-needs-you-card="ny-unrelated-standalone"]')).not.toBeNull()

      // AppShell NeedsYou badge reflects exact deduplicated count (3 wizards + 1 unrelated entry = 4)
      const needsYouNavBtn = host.querySelector<HTMLButtonElement>('[data-nav-view="needs-you"]')!
      expect(needsYouNavBtn.textContent).toContain('4')
      expect(needsYouNavBtn.querySelector('[data-needs-you-nav-dot]')).not.toBeNull()

      // One-click jump back to originating session switches to chat and selects session
      const jumpBtn = activeSection!.querySelector<HTMLButtonElement>(
        `[data-wizard-open-session="${bgRunSessionId}"]`,
      )!
      expect(jumpBtn).not.toBeNull()
      await act(async () => {
        jumpBtn.click()
      })
      expect(selectSpy).toHaveBeenCalledWith(bgRunSessionId)
      expect(useAppStore.getState().activeView).toBe('chat')
    } finally {
      await act(async () => {
        useAppStore.setState({ selectSession: origSelectSession })
      })
    }
  })

  it('INV-V48-SEC3-07: turn_failed triggers refreshAskWizards & refreshNeedsYou, ChatView retains Step 1 submitted wizard and allows in-place submit of Step 2 expired_to_needs_you, and ChatMessageItem renders completed turn submitted wizard with zero duplication', async () => {
    const demo = await setupDemoStore()
    const sid = useAppStore.getState().activeSessionId!
    const failedTurnId = 'turn-sec3-07-failed'
    const completedTurnId = 'turn-sec3-07-completed'

    const step1Submitted = makeSec3Wizard({
      wizard_id: '01950000-0000-7000-8000-000000000311',
      session_id: sid,
      turn_id: failedTurnId,
      state: 'submitted',
      draft_answers: [{ question_id: 'q-1', selected_option_ids: ['opt-a'], custom_text: 'Confirmed step 1' }],
      created_at_ms: 1000,
      updated_at_ms: 1100,
    })
    const step2Expired = makeSec3Wizard({
      wizard_id: '01950000-0000-7000-8000-000000000312',
      session_id: sid,
      turn_id: failedTurnId,
      state: 'expired_to_needs_you',
      needs_you_item_id: 'ny-step2-expired',
      draft_answers: [{ question_id: 'q-1', selected_option_ids: [], custom_text: null }],
      created_at_ms: 2000,
      updated_at_ms: 2100,
    })
    const completedSubmitted = makeSec3Wizard({
      wizard_id: '01950000-0000-7000-8000-000000000313',
      session_id: sid,
      turn_id: completedTurnId,
      state: 'submitted',
      draft_answers: [{ question_id: 'q-1', selected_option_ids: ['opt-b'], custom_text: 'Done on completed turn' }],
      created_at_ms: 500,
      updated_at_ms: 600,
    })

    const snap = useAppStore.getState().snapshots[sid]!
    const completedAssistantEntry: TimelineEntry = {
      seq: 90,
      session_id: sid,
      timestamp_ms: 700,
      kind: {
        kind: 'assistant_message',
        turn_id: completedTurnId,
        attempt_epoch: 1,
        bot_id: 'bot-architect',
        backend_id: 'backend-codex',
        model_id: 'gpt-5-codex',
        text: 'Completed turn reply.',
        tool_receipts: [],
      },
    }
    const trailingUserEntry: TimelineEntry = {
      seq: 91,
      session_id: sid,
      timestamp_ms: 900,
      kind: {
        kind: 'user_message',
        text: 'Run two-step questionnaire.',
        attachments: [],
        mentions: [],
      },
    }

    const queriedOps: Array<{ op: string; sessionId?: string; includeTerminal?: boolean }> = []
    const submittedCommands: CommandRequest[] = []
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_ask_wizards') {
        queriedOps.push({
          op: req.op,
          sessionId: req.session_id,
          includeTerminal: req.include_terminal,
        })
        return {
          op: 'ask_wizard_list',
          session_id: req.session_id,
          wizards: [completedSubmitted, step1Submitted, step2Expired],
        }
      }
      if (req.op === 'list_needs_you') {
        queriedOps.push({ op: req.op })
        return { op: 'needs_you_list', entries: [] }
      }
      if (req.op === 'load_session') {
        return {
          op: 'session_loaded',
          snapshot: {
            ...snap,
            head_seq: 91,
            entries: [completedAssistantEntry, trailingUserEntry],
          },
        }
      }
      return origQuery(req)
    })

    const origCommand = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      submittedCommands.push(req)
      if (req.op === 'submit_ask_wizard' && req.wizard_id === step2Expired.wizard_id) {
        return {
          op: 'ask_wizard_updated',
          wizard: {
            ...step2Expired,
            state: 'submitted',
            draft_answers: req.answers,
            updated_at_ms: Date.now(),
          },
        }
      }
      return origCommand(req)
    })

    useAppStore.setState({
      snapshots: {
        ...useAppStore.getState().snapshots,
        [sid]: {
          ...snap,
          head_seq: 91,
          entries: [completedAssistantEntry, trailingUserEntry],
        },
      },
      liveTurns: {
        [sid]: {
          session_id: sid,
          turn_id: failedTurnId,
          attempt_epoch: 1,
          bot_id: 'bot-architect',
          backend_id: 'backend-codex',
          model_id: 'gpt-5-codex',
          reasoning: '',
          reasoning_elapsed_ms: 0,
          live_tok_per_sec: null,
          tool_receipts: [],
          text: 'Waiting for answers...',
          last_seq: 91,
          status: 'streaming',
          error: null,
        },
      },
      liveTurnsBySession: {
        [sid]: {
          [failedTurnId]: {
            session_id: sid,
            turn_id: failedTurnId,
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'backend-codex',
            model_id: 'gpt-5-codex',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            text: 'Waiting for answers...',
            last_seq: 91,
            status: 'streaming',
            error: null,
          },
        },
      },
      askWizardsById: {
        [completedSubmitted.wizard_id]: completedSubmitted,
        [step1Submitted.wizard_id]: step1Submitted,
        [step2Expired.wizard_id]: step2Expired,
      },
      askWizardIdsBySession: {
        [sid]: [completedSubmitted.wizard_id, step1Submitted.wizard_id, step2Expired.wizard_id],
      },
    })

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <ChatView />
        </TooltipProvider>,
      )
    })
    await flushUiTicks()

    // Completed assistant_message renders its submitted wizard once, with zero duplication in sessionLevelWizards
    expect(host.querySelector('[data-slot="assistant-turn-submitted-wizards"]')).not.toBeNull()
    expect(host.querySelectorAll(`[data-wizard-id="${completedSubmitted.wizard_id}"]`)).toHaveLength(1)
    // While liveTurn is active, Step 1 & Step 2 render inside liveTurn with zero duplication
    expect(host.querySelectorAll(`[data-wizard-id="${step1Submitted.wizard_id}"]`)).toHaveLength(1)
    expect(host.querySelectorAll(`[data-wizard-id="${step2Expired.wizard_id}"]`)).toHaveLength(1)

    // Fire turn_failed (StaleAttemptEpoch) -> unmounts liveTurn AND triggers refreshAskWizards + refreshNeedsYou
    queriedOps.length = 0
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sid,
        turn_id: failedTurnId,
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 92,
        failure: 'chain_exhausted',
        per_slot_reasons: [],
        error: {
          code: 'stale_attempt_epoch',
          message: 'attempt epoch superseded',
          retryable: true,
          recovery_action: { kind: 'none' },
        },
      })
    })
    await flushUiTicks()

    expect(useAppStore.getState().liveTurns[sid]).toBeUndefined()
    expect(
      queriedOps.some(
        (q) => q.op === 'list_ask_wizards' && q.sessionId === sid && q.includeTerminal === true,
      ),
    ).toBe(true)
    expect(queriedOps.some((q) => q.op === 'list_needs_you')).toBe(true)

    // Session-level stack retains BOTH Step 1 (submitted, read-only) AND Step 2 (expired_to_needs_you, interactive)
    const sessionStack = host.querySelector('[data-slot="chat-session-ask-wizards"]')!
    expect(sessionStack).not.toBeNull()
    // Completed turn wizard is STILL rendered only inside ChatMessageItem (not duplicated in sessionStack)
    expect(sessionStack.querySelector(`[data-wizard-id="${completedSubmitted.wizard_id}"]`)).toBeNull()
    expect(host.querySelectorAll(`[data-wizard-id="${completedSubmitted.wizard_id}"]`)).toHaveLength(1)

    const step1Card = sessionStack.querySelector(`[data-wizard-id="${step1Submitted.wizard_id}"]`)!
    expect(step1Card).not.toBeNull()
    expect(step1Card.getAttribute('data-wizard-state')).toBe('submitted')
    expect(step1Card.querySelector('[data-wizard-submit-btn]')).toBeNull()

    const step2Card = sessionStack.querySelector(`[data-wizard-id="${step2Expired.wizard_id}"]`)!
    expect(step2Card).not.toBeNull()
    expect(step2Card.getAttribute('data-wizard-state')).toBe('expired_to_needs_you')
    const optBtn = step2Card.querySelector<HTMLButtonElement>('[data-wizard-option="opt-b"]')!
    expect(optBtn.disabled).toBe(false)

    // Select option and submit expired Step 2 in-place on surface='chat'
    await act(async () => {
      optBtn.click()
    })
    const submitBtn = step2Card.querySelector<HTMLButtonElement>('[data-wizard-submit-btn]')!
    expect(submitBtn).not.toBeNull()
    expect(submitBtn.getAttribute('aria-disabled')).toBeNull()
    await act(async () => {
      submitBtn.click()
    })
    await flushUiTicks()

    expect(
      submittedCommands.some(
        (c) => c.op === 'submit_ask_wizard' && c.wizard_id === step2Expired.wizard_id,
      ),
    ).toBe(true)
    expect(useAppStore.getState().askWizardsById[step2Expired.wizard_id]?.state).toBe('submitted')
  })

  it('INV-V48-SEC3-08: UnifiedThreadsView maps backend display_name with zero raw UUIDs, and opening + pressing Enter (including after mouse hover) immediately jumps to the selected session', async () => {
    const demo = await setupDemoStore()
    const knownUuid = '0195a1b2-c3d4-7000-8000-111122223333'
    const unknownUuid = '0195a1b2-c3d4-7000-8000-999999999999'

    const baseBackend = useAppStore.getState().backends[0]
    const uuidBackend: AgentBackendStatus = {
      ...baseBackend,
      backend_id: knownUuid,
      display_name: 'Codex Direct Engine',
    }
    const threadRows: UnifiedThreadRow[] = [
      {
        session_id: 'thr-sec3-1',
        title: 'First Failed Questionnaire Thread',
        workspace_scope_id: 'ws-demo-1',
        workspace_label: 'hexagon',
        backend_id: knownUuid,
        status_facet: 'failed',
        has_needs_you: true,
        has_verify_alert: false,
        active_epoch_no: 1,
        updated_at_ms: 2000,
      },
      {
        session_id: 'thr-sec3-2',
        title: 'Second Hovered Thread',
        workspace_scope_id: 'ws-demo-1',
        workspace_label: 'hexagon',
        backend_id: unknownUuid,
        status_facet: 'idle',
        has_needs_you: false,
        has_verify_alert: false,
        active_epoch_no: 2,
        updated_at_ms: 1000,
      },
    ]

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_unified_threads') {
        return { op: 'unified_thread_list', rows: threadRows, next_cursor: null, has_more: false }
      }
      return origQuery(req)
    })

    const origSelectSession = useAppStore.getState().selectSession
    const selectSpy = vi.fn<typeof origSelectSession>(async () => {})
    useAppStore.setState({
      backends: [uuidBackend, ...useAppStore.getState().backends],
      selectSession: selectSpy,
      unifiedThreadsOpen: true,
    })

    try {
      host = document.createElement('div')
      document.body.appendChild(host)
      root = createRoot(host)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <UnifiedThreadsView />
          </TooltipProvider>,
        )
      })
      await flushUiTicks()

      const dialog = document.querySelector<HTMLElement>('[data-slot="unified-threads-view"]')!
      expect(dialog).not.toBeNull()

      // Known UUID backend renders display_name; ZERO raw UUIDs (known or unknown) appear in UI
      expect(dialog.textContent).toContain('Codex Direct Engine')
      expect(dialog.textContent).not.toContain(knownUuid)
      expect(dialog.textContent).not.toContain(unknownUuid)

      // Opening focuses first thread row -> pressing Enter immediately jumps to thr-sec3-1
      const row1 = dialog.querySelector<HTMLButtonElement>('[data-unified-thread-row="thr-sec3-1"]')!
      expect(document.activeElement).toBe(row1)
      await act(async () => {
        ;(document.activeElement as HTMLElement).dispatchEvent(
          new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }),
        )
      })
      await flushUiTicks()
      expect(selectSpy).toHaveBeenCalledWith('thr-sec3-1')
      expect(useAppStore.getState().unifiedThreadsOpen).toBe(false)

      // Re-open, trap focus on a top facet button, hover row 2, then press Enter -> immediately jumps to thr-sec3-2
      selectSpy.mockClear()
      await act(async () => {
        useAppStore.getState().setUnifiedThreadsOpen(true)
      })
      await flushUiTicks()

      const reopenedDialog = document.querySelector<HTMLElement>('[data-slot="unified-threads-view"]')!
      const topFacetBtn = reopenedDialog.querySelector<HTMLButtonElement>('[data-threads-facet="all"]')!
      await act(async () => {
        topFacetBtn.focus()
      })
      expect(document.activeElement).toBe(topFacetBtn)

      const row2 = reopenedDialog.querySelector<HTMLButtonElement>('[data-unified-thread-row="thr-sec3-2"]')!
      await act(async () => {
        row2.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }))
      })
      await flushUiTicks()
      expect(document.activeElement).toBe(row2)

      await act(async () => {
        ;(document.activeElement as HTMLElement).dispatchEvent(
          new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }),
        )
      })
      await flushUiTicks()
      expect(selectSpy).toHaveBeenCalledWith('thr-sec3-2')
      expect(useAppStore.getState().unifiedThreadsOpen).toBe(false)
    } finally {
      await act(async () => {
        useAppStore.setState({ selectSession: origSelectSession })
      })
    }
  })
})

function makeTwoHunkChineseDiff(sessionId: string, turnId: string): TurnDiffSnapshot {
  return {
    session_id: sessionId,
    turn_id: turnId,
    checkpoint_available: true,
    total_added_lines: 2,
    total_removed_lines: 0,
    generated_at_ms: Date.now(),
    files: [
      {
        relative_path: '天空.txt',
        added_lines: 2,
        removed_lines: 0,
        binary: false,
        current_sha256: 'a'.repeat(64),
        hunks: [
          {
            hunk_id: `${turnId}:天空.txt:0`,
            header: '@@ -0,0 +1,1 @@',
            lines: [{ kind: 'added', old_line: null, new_line: 1, text: '第一行：蓝天' }],
          },
          {
            hunk_id: `${turnId}:天空.txt:1`,
            header: '@@ -0,0 +5,1 @@',
            lines: [{ kind: 'added', old_line: null, new_line: 5, text: '第二行：白云' }],
          },
        ],
      },
    ],
  }
}

describe('V481-LISTBOTS-UI §4: Turn diff auto-refresh, localized workbench errors, UTF-8 hunk_id, and silent hidden browser self-heal', () => {
  it('INV-V48-SEC4-05: turn_completed & isLiveTurnRunning/head_seq auto-refresh 2-hunk diff without manual refresh, stale out-of-order responses are ignored, running conflict & empty not_found emit 0 toasts, and non-silent notifyErr localizes', async () => {
    const demo = await setupDemoStore()
    await i18n.changeLanguage('zh-CN')
    const sid = useAppStore.getState().activeSessionId!
    const snap = useAppStore.getState().snapshots[sid]!
    const turnId = 'turn-sec4-05'

    const bareConflictErr = () =>
      new ProtocolErrorException({
        code: 'conflict',
        message: 'Conflict',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    const bareNotFoundErr = () =>
      new ProtocolErrorException({
        code: 'not_found',
        message: 'NotFound',
        retryable: false,
        recovery_action: { kind: 'none' },
      })

    let diffMode: 'conflict' | 'not_found' | 'two_hunks' = 'conflict'
    let getTurnDiffCalls = 0
    let currentHeadSeq = snap.head_seq
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'get_turn_diff') {
        getTurnDiffCalls += 1
        if (diffMode === 'conflict') throw bareConflictErr()
        if (diffMode === 'not_found') throw bareNotFoundErr()
        return { op: 'turn_diff', diff: makeTwoHunkChineseDiff(sid, turnId) }
      }
      if (req.op === 'load_session') {
        return {
          op: 'session_loaded',
          snapshot: {
            ...snap,
            head_seq: currentHeadSeq,
            entries: [
              ...snap.entries,
              {
                seq: currentHeadSeq,
                session_id: sid,
                timestamp_ms: Date.now(),
                kind: {
                  kind: 'assistant_message',
                  turn_id: turnId,
                  attempt_epoch: 1,
                  bot_id: 'bot-architect',
                  backend_id: 'backend-codex',
                  model_id: 'gpt-5-codex',
                  text: '已写入 天空.txt。',
                  tool_receipts: [],
                },
              },
            ],
          },
        }
      }
      return origQuery(req)
    })

    // 1. Running conflict emits ZERO toasts (even on non-silent call).
    useAppStore.setState({
      toasts: [],
      liveTurns: {
        [sid]: {
          session_id: sid,
          turn_id: turnId,
          attempt_epoch: 1,
          bot_id: 'bot-architect',
          backend_id: 'backend-codex',
          model_id: 'gpt-5-codex',
          reasoning: '',
          reasoning_elapsed_ms: 0,
          live_tok_per_sec: null,
          tool_receipts: [],
          text: '写入中…',
          last_seq: snap.head_seq,
          status: 'streaming',
          error: null,
        },
      },
      liveTurnsBySession: {
        [sid]: {
          [turnId]: {
            session_id: sid,
            turn_id: turnId,
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'backend-codex',
            model_id: 'gpt-5-codex',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            text: '写入中…',
            last_seq: snap.head_seq,
            status: 'streaming',
            error: null,
          },
        },
      },
    })
    expect(await useAppStore.getState().loadTurnDiff(sid, null)).toBeNull()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    // 2. Empty session not_found silently normalizes to empty diff with ZERO toasts.
    diffMode = 'not_found'
    const normalizedEmpty = await useAppStore.getState().loadTurnDiff(sid, null)
    expect(normalizedEmpty).not.toBeNull()
    expect(normalizedEmpty?.files).toEqual([])
    expect(normalizedEmpty?.total_added_lines).toBe(0)
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    // 3. Idle non-silent conflict & notifyErr route through formatProtocolErrorMessage (never bare English "Conflict" / "NotFound").
    diffMode = 'conflict'
    useAppStore.setState({ liveTurns: {}, liveTurnsBySession: {}, toasts: [] })
    await useAppStore.getState().loadTurnDiff(sid, null)
    const conflictToasts = useAppStore.getState().toasts.filter((t) => t.tone === 'err')
    expect(conflictToasts).toHaveLength(1)
    expect(conflictToasts[0].text).toBe(zhCnLocale.errors.conflict)
    expect(conflictToasts[0].text).not.toBe('Conflict')

    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'revert_turn_checkpoint') throw bareNotFoundErr()
      return origCmd(req)
    })
    useAppStore.setState({ toasts: [] })
    expect(await useAppStore.getState().revertTurnCheckpoint(sid, turnId)).toBe(false)
    const notFoundToasts = useAppStore.getState().toasts.filter((t) => t.tone === 'err')
    expect(notFoundToasts).toHaveLength(1)
    expect(notFoundToasts[0].text).toBe(zhCnLocale.errors.notFound)
    expect(notFoundToasts[0].text).not.toBe('NotFound')

    // 4. Monotonic per-session sequencing: stale out-of-order response NEVER overwrites newer snapshot.
    const olderDeferred = createDeferred<QueryResponse>()
    const newerDeferred = createDeferred<QueryResponse>()
    let seqCall = 0
    querySpy.mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'get_turn_diff') {
        seqCall += 1
        return seqCall === 1 ? olderDeferred.promise : newerDeferred.promise
      }
      return origQuery(req)
    })
    const pOld = useAppStore.getState().loadTurnDiff(sid, null, { silent: true })
    const pNew = useAppStore.getState().loadTurnDiff(sid, null, { silent: true })
    newerDeferred.resolve({ op: 'turn_diff', diff: makeTwoHunkChineseDiff(sid, 'turn-newer') })
    await pNew
    expect(useAppStore.getState().turnDiffBySession[sid]?.turn_id).toBe('turn-newer')

    olderDeferred.resolve({
      op: 'turn_diff',
      diff: {
        session_id: sid,
        turn_id: 'turn-older',
        checkpoint_available: false,
        total_added_lines: 0,
        total_removed_lines: 0,
        files: [],
        generated_at_ms: Date.now(),
      },
    })
    expect(await pOld).toBeNull()
    expect(useAppStore.getState().turnDiffBySession[sid]?.turn_id).toBe('turn-newer')
    expect(useAppStore.getState().turnDiffBySession[sid]?.files[0].hunks).toHaveLength(2)

    // 5. DiffWorkbenchPane + turn_completed auto-refresh populates 2 hunks without clicking manual refresh.
    diffMode = 'conflict'
    getTurnDiffCalls = 0
    querySpy.mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'get_turn_diff') {
        getTurnDiffCalls += 1
        if (diffMode === 'conflict') throw bareConflictErr()
        return { op: 'turn_diff', diff: makeTwoHunkChineseDiff(sid, turnId) }
      }
      if (req.op === 'load_session') {
        return {
          op: 'session_loaded',
          snapshot: {
            ...snap,
            head_seq: currentHeadSeq,
            entries: [
              ...snap.entries,
              {
                seq: currentHeadSeq,
                session_id: sid,
                timestamp_ms: Date.now(),
                kind: {
                  kind: 'assistant_message',
                  turn_id: turnId,
                  attempt_epoch: 1,
                  bot_id: 'bot-architect',
                  backend_id: 'backend-codex',
                  model_id: 'gpt-5-codex',
                  text: '已写入 天空.txt。',
                  tool_receipts: [],
                },
              },
            ],
          },
        }
      }
      return origQuery(req)
    })

    useAppStore.setState({
      toasts: [],
      turnDiffBySession: {},
      sidecarOpen: true,
      workbenchTabs: [{ id: 'wb-diff', kind: 'diff' }],
      activeWorkbenchTabId: 'wb-diff',
      liveTurns: {
        [sid]: {
          session_id: sid,
          turn_id: turnId,
          attempt_epoch: 1,
          bot_id: 'bot-architect',
          backend_id: 'backend-codex',
          model_id: 'gpt-5-codex',
          reasoning: '',
          reasoning_elapsed_ms: 0,
          live_tok_per_sec: null,
          tool_receipts: [],
          text: '流式收尾中…',
          last_seq: snap.head_seq,
          status: 'streaming',
          error: null,
        },
      },
      liveTurnsBySession: {
        [sid]: {
          [turnId]: {
            session_id: sid,
            turn_id: turnId,
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'backend-codex',
            model_id: 'gpt-5-codex',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            text: '流式收尾中…',
            last_seq: snap.head_seq,
            status: 'streaming',
            error: null,
          },
        },
      },
    })

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <DiffWorkbenchPane />
        </TooltipProvider>,
      )
    })
    await flushUiTicks()

    // Initial mount hit running conflict -> empty pane, ZERO error toasts.
    expect(host.querySelectorAll('[data-diff-hunk]')).toHaveLength(0)
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    // Turn completes -> turn_completed + snapshot head_seq advance + liveTurn cleared auto-refreshes 2 hunks!
    diffMode = 'two_hunks'
    currentHeadSeq = snap.head_seq + 1
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sid,
        turn_id: turnId,
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: currentHeadSeq,
        committed_seq: currentHeadSeq,
        active_generation_ms: 120,
        output_tokens: 18,
        live_tok_per_sec: null,
      })
    })
    await flushUiTicks(8)

    expect(host.querySelector('[data-diff-hunk="天空.txt:0"]')).not.toBeNull()
    expect(host.querySelector('[data-diff-hunk="天空.txt:1"]')).not.toBeNull()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    // Also verify direct isLiveTurnRunning true -> false transition (without head_seq change) and head_seq advance trigger silent reload.
    const callsBeforeRunningDrop = getTurnDiffCalls
    await act(async () => {
      useAppStore.setState({
        liveTurns: {
          [sid]: {
            session_id: sid,
            turn_id: 'turn-direct',
            attempt_epoch: 1,
            bot_id: 'bot-architect',
            backend_id: 'backend-codex',
            model_id: 'gpt-5-codex',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            text: '',
            last_seq: currentHeadSeq,
            status: 'streaming',
            error: null,
          },
        },
      })
    })
    await flushUiTicks()
    // Starting a turn does not trigger a spurious diff query.
    expect(getTurnDiffCalls).toBe(callsBeforeRunningDrop)

    await act(async () => {
      useAppStore.setState({ liveTurns: {} })
    })
    await flushUiTicks()
    expect(getTurnDiffCalls).toBeGreaterThan(callsBeforeRunningDrop)

    const callsBeforeHeadAdvance = getTurnDiffCalls
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          [sid]: { ...s.snapshots[sid], head_seq: currentHeadSeq + 2 },
        },
      }))
    })
    await flushUiTicks()
    expect(getTurnDiffCalls).toBeGreaterThan(callsBeforeHeadAdvance)

    // When Diff pane is closed on turn_completed, stale cached diff is invalidated cleanly without querying get_turn_diff.
    await act(async () => {
      root?.unmount()
    })
    root = null
    const callsBeforeClosedComplete = getTurnDiffCalls
    useAppStore.setState({ sidecarOpen: false })
    expect(useAppStore.getState().turnDiffBySession[sid]).toBeDefined()
    currentHeadSeq += 3
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sid,
        turn_id: 'turn-closed-pane',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: currentHeadSeq,
        committed_seq: currentHeadSeq,
        active_generation_ms: 90,
        output_tokens: 12,
        live_tok_per_sec: null,
      })
    })
    await flushUiTicks(6)
    expect(getTurnDiffCalls).toBe(callsBeforeClosedComplete)
    expect(useAppStore.getState().turnDiffBySession[sid]).toBeUndefined()
  })

  it('INV-V48-SEC4-06: hidden RightWorkbench Diff tab gates openBrowserSession, initial about:blank skips redundant setBrowserScreencastActive(false), and scheduleEmptyFrameSelfHeal skips while inFlightInitialCapture/hidden and never pops Conflict toast', async () => {
    const demo = await setupDemoStore()
    await i18n.changeLanguage('zh-CN')
    const sid = useAppStore.getState().activeSessionId!

    let openCalls = 0
    let screencastCalls = 0
    let captureCalls = 0
    let captureMode: 'deferred' | 'conflict' = 'deferred'
    const initialCaptureDeferred = createDeferred<CommandResponse>()
    let emitBrowserStatus: ((ev: BrowserStatusEvent) => void) | null = null

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'get_browser_frame_summary') {
        return { op: 'browser_frame_summary', session_id: sid, state: 'ready', frame: null }
      }
      if (req.op === 'get_browser_diagnostics') {
        return {
          op: 'browser_diagnostics',
          diagnostics: {
            session_id: sid,
            console: [],
            network: [],
            console_capacity: 128,
            network_capacity: 128,
          },
        }
      }
      if (req.op === 'get_turn_diff') {
        return { op: 'turn_diff', diff: makeTwoHunkChineseDiff(sid, 'turn-sec4-06') }
      }
      return origQuery(req)
    })

    const origCommand = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      const raw = req as unknown as { op: string }
      if (raw.op === 'open_browser_session') {
        openCalls += 1
        return { op: 'browser_session_opened', session_id: sid, state: 'ready', viewport: DEFAULT_BROWSER_VIEWPORT }
      }
      if (raw.op === 'close_browser_session') {
        return { op: 'browser_session_closed', session_id: sid, state: 'closed', cleanup: 'confirmed' }
      }
      if (raw.op === 'set_browser_screencast') {
        screencastCalls += 1
        return { op: 'browser_screencast_updated', session_id: sid, active: false } as unknown as CommandResponse
      }
      if (raw.op === 'capture_browser_frame') {
        captureCalls += 1
        if (captureMode === 'deferred') return initialCaptureDeferred.promise
        throw new ProtocolErrorException({
          code: 'conflict',
          message: 'Conflict',
          retryable: true,
          recovery_action: { kind: 'none' },
        })
      }
      return origCommand(req)
    })

    const origSubscribe = demo.subscribe.bind(demo)
    let subSeq = 0
    vi.spyOn(demo, 'subscribe').mockImplementation(async (channel, listener, opts) => {
      if (channel.kind === 'browser_status') {
        emitBrowserStatus = (event: BrowserStatusEvent) => {
          subSeq += 1
          listener.onEvent({ channel: 'browser_status', event }, subSeq)
        }
        return {
          subscriptionId: 'sub-browser-sec4-06',
          topic: channel,
          getCurrentSubscriptionId: () => 'sub-browser-sec4-06',
          getLastSeq: () => subSeq,
          unsubscribe: async () => {
            emitBrowserStatus = null
          },
        }
      }
      return origSubscribe(channel, listener, opts)
    })

    vi.useFakeTimers()
    try {
      // 1. Opening RightWorkbench directly into Diff (Browser tab present in keepalive with isVisible={false})
      // causes ZERO openBrowserSession, ZERO setBrowserScreencastActive, ZERO capture, ZERO error toast.
      useAppStore.setState({
        toasts: [],
        sidecarOpen: true,
        workbenchTabs: [
          { id: 'wb-browser', kind: 'browser' },
          { id: 'wb-diff', kind: 'diff' },
        ],
        activeWorkbenchTabId: 'wb-diff',
      })

      host = document.createElement('div')
      document.body.appendChild(host)
      root = createRoot(host)
      await act(async () => {
        root!.render(
          <TooltipProvider delayDuration={0}>
            <RightWorkbench />
          </TooltipProvider>,
        )
      })
      await flushUiTicks()

      expect(openCalls).toBe(0)
      expect(screencastCalls).toBe(0)
      expect(captureCalls).toBe(0)
      expect(useAppStore.getState().browserSurfaceVisible).toBe(false)
      expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

      // 2. Switching to Browser opens session once; initial capture is in-flight (`inFlightInitialCapture !== null`)
      // and at initial about:blank -> 0 redundant setBrowserScreencastActive(false) AND empty browser_status
      // does NOT fire scheduleEmptyFrameSelfHeal while inFlightInitialCapture is active.
      await act(async () => {
        useAppStore.getState().activateWorkbenchTab('wb-browser')
      })
      await flushUiTicks(6)

      expect(openCalls).toBe(1)
      expect(captureCalls).toBe(1)
      expect(screencastCalls).toBe(0)
      expect(useAppStore.getState().browserSurfaceVisible).toBe(true)

      await act(async () => {
        emitBrowserStatus?.({
          session_id: sid,
          state: 'ready',
          cleanup: null,
          latest_frame: null,
          updated_at_ms: Date.now(),
        })
        await vi.advanceTimersByTimeAsync(400)
      })
      expect(captureCalls).toBe(1)
      expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

      // 3. Immediately switching back to Diff (`isVisible={false}`) keeps 0 redundant screencast(false) calls;
      // after initial capture settles without a frame, emitting empty browser_status while hidden does NOT
      // schedule self-heal and produces ZERO error toasts on Diff.
      await act(async () => {
        useAppStore.getState().activateWorkbenchTab('wb-diff')
      })
      await flushUiTicks()
      expect(useAppStore.getState().browserSurfaceVisible).toBe(false)
      expect(screencastCalls).toBe(0)

      captureMode = 'conflict'
      await act(async () => {
        initialCaptureDeferred.reject(
          new ProtocolErrorException({
            code: 'conflict',
            message: 'Conflict',
            retryable: true,
            recovery_action: { kind: 'none' },
          }),
        )
        await Promise.resolve()
      })
      await flushUiTicks()

      await act(async () => {
        emitBrowserStatus?.({
          session_id: sid,
          state: 'ready',
          cleanup: null,
          latest_frame: null,
          updated_at_ms: Date.now(),
        })
        await vi.advanceTimersByTimeAsync(400)
      })
      expect(captureCalls).toBe(1)
      expect(screencastCalls).toBe(0)
      expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

      // 4. Even when visible and idle (`inFlightInitialCapture === null`), self-heal runs silently
      // (`toastOnErr = false`) so a backend Conflict NEVER pops a toast.
      await act(async () => {
        useAppStore.getState().activateWorkbenchTab('wb-browser')
      })
      await flushUiTicks()
      expect(useAppStore.getState().browserSurfaceVisible).toBe(true)

      await act(async () => {
        emitBrowserStatus?.({
          session_id: sid,
          state: 'ready',
          cleanup: null,
          latest_frame: null,
          updated_at_ms: Date.now(),
        })
        await vi.advanceTimersByTimeAsync(350)
      })
      await flushUiTicks()
      expect(captureCalls).toBe(2)
      expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
    } finally {
      vi.useRealTimers()
    }
  })

  it('INV-V48-SEC4-07: @diff-comment and SAFE_HUNK_ID_RE preserve valid UTF-8 Chinese hunk_ids while rejecting control, whitespace, BiDi/zero-width, and unsafe delimiter characters', async () => {
    const demo = await setupDemoStore()
    const sid = useAppStore.getState().activeSessionId!

    // Valid UTF-8 Chinese & nested path hunk_ids are preserved verbatim and pass protocol-ts runtime validation.
    const validHunkIds = [
      'turn-1:天空.txt:0',
      '0195a1b2-c3d4:src/目录/天空_v4.8-报告.txt:1',
      'hunk-1',
    ]
    for (const hunkId of validHunkIds) {
      const res = validateDiffAnnotationRef(
        {
          rel_path: '天空.txt',
          hunk_id: hunkId,
          side: 'new',
          start_line: 1,
          end_line: 1,
          comment: '请核对中文文件名块',
        },
        0,
      )
      expect(res.ok, hunkId).toBe(true)
      if (res.ok) {
        expect(res.normalized.hunk_id).toBe(hunkId)
        expect(() => assertValidDiffAnnotation(res.normalized)).not.toThrow()
      }
    }

    // Control chars, NUL, whitespace, BiDi/zero-width, unsafe delimiters/injections, and >128B are rejected (stripped).
    const invalidHunkIds = [
      'turn-1:天空.txt:0\n',
      'turn-1:天空.txt:0\r',
      'turn-1:\t天空.txt:0',
      'turn-1:天空.txt\u0000:0',
      'turn-1:\u001b[31m天空.txt:0',
      'turn-1:天空 .txt:0',
      'turn-1:天空\u3000.txt:0',
      'turn-1:\u202E天空.txt:0',
      'turn-1:\u2066天空.txt:0',
      'turn-1:天空\u200B.txt:0',
      'turn-1:\uFEFF天空.txt:0',
      'turn-1:<script>:0',
      'turn-1:a\\b:0',
      'turn-1:a"b:0',
      "turn-1:a'b:0",
      'turn-1:`id`:0',
      'turn-1:$(whoami):0',
      'turn-1:a|b:0',
      'turn-1:a;b:0',
      `turn-1:${'天'.repeat(45)}.txt:0`,
    ]
    for (const badId of invalidHunkIds) {
      const res = validateDiffAnnotationRef(
        {
          rel_path: '天空.txt',
          hunk_id: badId,
          side: 'new',
          start_line: 1,
          end_line: 1,
          comment: 'Sanitization check',
        },
        0,
      )
      expect(res.ok, badId).toBe(true)
      if (res.ok) {
        expect(res.normalized.hunk_id, badId).toBeUndefined()
      }
    }

    // End-to-end @diff-comment submission inside DiffWorkbenchPane preserves Chinese hunk_id `turn-1:天空.txt:0`.
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'get_turn_diff') {
        return { op: 'turn_diff', diff: makeTwoHunkChineseDiff(sid, 'turn-1') }
      }
      return origQuery(req)
    })

    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <DiffWorkbenchPane />
        </TooltipProvider>,
      )
    })
    await flushUiTicks()

    const addCommentBtn = host.querySelector<HTMLButtonElement>('[data-diff-line-comment-btn="天空.txt:new:1"]')!
    expect(addCommentBtn).not.toBeNull()
    await act(async () => {
      addCommentBtn.click()
    })

    const textarea = host.querySelector<HTMLTextAreaElement>('[data-diff-comment-input]')!
    expect(textarea).not.toBeNull()
    await act(async () => {
      setNativeInputValue(textarea, '第一行需要补充标点')
    })

    const submitBtn = host.querySelector<HTMLButtonElement>('[data-diff-comment-submit]')!
    await act(async () => {
      submitBtn.click()
    })

    const annotations = useAppStore.getState().pendingDiffAnnotationsBySession[sid] ?? []
    expect(annotations).toHaveLength(1)
    expect(annotations[0].ref.rel_path).toBe('天空.txt')
    expect(annotations[0].ref.hunk_id).toBe('turn-1:天空.txt:0')
    expect(annotations[0].ref.comment).toBe('第一行需要补充标点')
    expect(() => assertValidDiffAnnotation(annotations[0].ref)).not.toThrow()
  })

  it('INV-V48-SEC6-04: ChatMessageList suppresses [data-msg-retry] on recover_failure_projection assistant rows followed by workspace-modified failure or unknown_side_effect_in_flight notices while preserving retry on normal turns', async () => {
    await setupDemoStore()
    await i18n.changeLanguage('zh-CN')
    const state = useAppStore.getState()
    const sid = state.activeSessionId!
    const bot = state.bots[0]!

    const committedWriteReceipts: ToolReceiptSummary[] = [
      {
        call_id: 'call-write-zhaoxia',
        tool_name: 'native_write',
        tier: 'write_or_command_card',
        status: 'committed',
        summary: 'Native workspace edit: 朝霞.txt',
        affected_target: '朝霞.txt',
      },
      {
        call_id: 'call-write-muyun',
        tool_name: 'native_write',
        tier: 'write_or_command_card',
        status: 'committed',
        summary: 'Native workspace edit: 暮云.txt',
        affected_target: '暮云.txt',
      },
    ]

    const unknownEffectReceipt: ToolReceiptSummary = {
      call_id: 'call-write-unknown',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'outcome_unknown',
      summary: 'Native workspace edit: 晚风.txt',
      affected_target: '晚风.txt',
    }

    const entries: TimelineEntry[] = [
      {
        session_id: sid,
        seq: 1,
        timestamp_ms: 1_760_000_001_000,
        kind: {
          kind: 'user_message',
          text: '先回答一个纯问答确认',
          attachments: [],
          mentions: [],
          reply_to: null,
        },
      },
      {
        session_id: sid,
        seq: 2,
        timestamp_ms: 1_760_000_002_000,
        kind: {
          kind: 'assistant_message',
          bot_id: bot.bot_id,
          turn_id: 'turn-sec6-before-ok',
          attempt_epoch: 1,
          backend_id: 'backend-agy',
          model_id: 'gemini-4-neon',
          text: '前置正常回复。',
          tool_receipts: [],
        },
      },
      {
        session_id: sid,
        seq: 3,
        timestamp_ms: 1_760_000_003_000,
        kind: {
          kind: 'user_message',
          text: '请创建 朝霞.txt 和 暮云.txt',
          attachments: [],
          mentions: [],
          reply_to: null,
        },
      },
      {
        session_id: sid,
        seq: 4,
        timestamp_ms: 1_760_000_004_000,
        kind: {
          kind: 'assistant_message',
          bot_id: bot.bot_id,
          turn_id: 'turn-sec6-recover-projection',
          attempt_epoch: 1,
          backend_id: 'backend-agy',
          model_id: 'gemini-4-neon',
          text: '',
          tool_receipts: committedWriteReceipts,
        },
      },
      {
        session_id: sid,
        seq: 5,
        timestamp_ms: 1_760_000_005_000,
        kind: {
          kind: 'system_notice',
          code: 'backend_unavailable',
          severity: 'alert',
          message: 'Turn failed after modifying workspace files (2): 朝霞.txt, 暮云.txt',
        },
      },
      {
        session_id: sid,
        seq: 6,
        timestamp_ms: 1_760_000_006_000,
        kind: {
          kind: 'user_message',
          text: '再写入 晚风.txt',
          attachments: [],
          mentions: [],
          reply_to: null,
        },
      },
      {
        session_id: sid,
        seq: 7,
        timestamp_ms: 1_760_000_007_000,
        kind: {
          kind: 'assistant_message',
          bot_id: bot.bot_id,
          turn_id: 'turn-sec6-unknown-side-effect',
          attempt_epoch: 1,
          backend_id: 'backend-agy',
          model_id: 'gemini-4-neon',
          text: '',
          tool_receipts: [unknownEffectReceipt],
        },
      },
      {
        session_id: sid,
        seq: 8,
        timestamp_ms: 1_760_000_008_000,
        kind: {
          kind: 'system_notice',
          code: 'unknown_side_effect_in_flight',
          severity: 'alert',
          message: 'Side effect outcome unknown for 晚风.txt',
        },
      },
      {
        session_id: sid,
        seq: 9,
        timestamp_ms: 1_760_000_009_000,
        kind: {
          kind: 'user_message',
          text: '总结一下当前工作区状态',
          attachments: [],
          mentions: [],
          reply_to: null,
        },
      },
      {
        session_id: sid,
        seq: 10,
        timestamp_ms: 1_760_000_010_000,
        kind: {
          kind: 'assistant_message',
          bot_id: bot.bot_id,
          turn_id: 'turn-sec6-after-ok',
          attempt_epoch: 1,
          backend_id: 'backend-agy',
          model_id: 'gemini-4-neon',
          text: '当前工作区状态正常，可随时重试本轮问答。',
          tool_receipts: [],
        },
      },
    ]

    useAppStore.setState((s) => {
      const existingSnap = s.snapshots[sid]
      return {
        snapshots: existingSnap
          ? {
              ...s.snapshots,
              [sid]: {
                ...existingSnap,
                entries,
                head_seq: 10,
              },
            }
          : s.snapshots,
      }
    })

    const onRetry = vi.fn()
    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)

    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <ChatMessageList
            entries={entries}
            sessionId={sid}
            isGroupChat={false}
            bots={state.bots}
            resolveBotAvatar={() => undefined}
            backendDisplayName={(id) => (id === 'backend-agy' ? 'Agy' : id)}
            forcedExpandedCalls={{}}
            highlightedCallId={null}
            resolvingToolApprovalId={null}
            onReply={() => {}}
            onRetry={onRetry}
          />
        </TooltipProvider>,
      )
    })
    await flushUiTicks()

    // 1. recover_failure_projection row (seq=4) with 2 committed writes + following workspace-modified failure notice (seq=5):
    // ZERO [data-msg-retry] on assistant row AND ZERO blind retry buttons on the notice card.
    const recoverRow = host.querySelector<HTMLElement>('[data-entry-seq="4"]')!
    expect(recoverRow).not.toBeNull()
    expect(recoverRow.textContent).toContain('朝霞.txt')
    expect(recoverRow.textContent).toContain('暮云.txt')
    expect(recoverRow.querySelector('[data-msg-retry]')).toBeNull()

    const noticeRow = host.querySelector<HTMLElement>('[data-entry-seq="5"]')!
    expect(noticeRow).not.toBeNull()
    expect(noticeRow.querySelector('[data-msg-retry]')).toBeNull()
    expect(noticeRow.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    expect(noticeRow.querySelector('[data-error-primary-action="retry_last_turn"]')).toBeNull()

    // 2. unknown_side_effect_in_flight follow-up notice (seq=8) also suppresses [data-msg-retry] on seq=7.
    const unknownRow = host.querySelector<HTMLElement>('[data-entry-seq="7"]')!
    expect(unknownRow).not.toBeNull()
    expect(unknownRow.querySelector('[data-msg-retry]')).toBeNull()

    const unknownNoticeRow = host.querySelector<HTMLElement>('[data-entry-seq="8"]')!
    expect(unknownNoticeRow).not.toBeNull()
    expect(unknownNoticeRow.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    expect(unknownNoticeRow.querySelector('[data-error-primary-action="retry_last_turn"]')).toBeNull()

    // 3. Normal assistant turns before (seq=2) and after (seq=10) still render [data-msg-retry] and invoke onRetry cleanly.
    const beforeNormalRow = host.querySelector<HTMLElement>('[data-entry-seq="2"]')!
    expect(beforeNormalRow).not.toBeNull()
    const beforeRetryBtn = beforeNormalRow.querySelector<HTMLButtonElement>('[data-msg-retry]')!
    expect(beforeRetryBtn).not.toBeNull()

    const afterNormalRow = host.querySelector<HTMLElement>('[data-entry-seq="10"]')!
    expect(afterNormalRow).not.toBeNull()
    const afterRetryBtn = afterNormalRow.querySelector<HTMLButtonElement>('[data-msg-retry]')!
    expect(afterRetryBtn).not.toBeNull()

    await act(async () => {
      beforeRetryBtn.click()
      afterRetryBtn.click()
    })
    expect(onRetry).toHaveBeenNthCalledWith(1, '先回答一个纯问答确认')
    expect(onRetry).toHaveBeenNthCalledWith(2, '总结一下当前工作区状态')
  })
})
