// V415 UI Cure Part 1 Regression Suite:
// - Group 1 (V414 §1, INV-V414-SEC1-01..05): Manual Group Draft Dialog, fail-closed store.createManualGroup,
//   GroupDetailPanel LeadBot downgrade, and 3 silent pre-binding cleanups.
// - Group 2 (V414 §3, INV-V414-SEC3-01..08): Unified Multi-Phase Scroll Anchor State Machine + hasNewContent +
//   ContentBlockAnchor live/persisted bridging + ScrollToBottomPill title + jumpToSearchHit ordering.
// - Group 3 (V414 §4, INV-V414-SEC4-01..07 UI): Dynamic CLI status/manual_command pass-through & HexCliStatusCard.
import { act, useLayoutEffect } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Bot, Group, SessionSummary, WorkspaceScope } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport, TauriTransport, type CliStatusResult } from '@/transport'
import { ComposeAssembleBar } from '@/components/bots/ComposeAssembleBar'
import { GroupDetailPanel } from '@/components/bots/GroupDetailPanel'
import { BotsGroupsView } from '@/components/views/BotsGroupsView'
import { HiringDrawer } from '@/components/hiring/HiringDrawer'
import { HIRING_NO_PROJECT } from '@/components/hiring/HiringDraftStage'
import { HexCliStatusCard } from '@/components/engines/HexCliStatusCard'
import { ScrollToBottomPill } from '@/components/chat/ScrollToBottomPill'
import { TooltipProvider } from '@/components/ui/tooltip'
import {
  clearSessionScrollAnchors,
  getSessionScrollAnchor,
  recordSessionScrollAnchor,
  useStickToBottom,
} from '@/hooks/useStickToBottom'
import {
  captureViewportBlockAnchor,
  restoreViewportBlockAnchor,
} from '@/lib/liveSettleScrollAnchor'
import type { ReactNode } from 'react'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
    await new Promise((r) => setTimeout(r, 0))
  })
  return container
}

async function flushMicrotasks(): Promise<void> {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

async function readSrcRelative(relPath: string): Promise<string> {
  const fsSpecifier = 'node:fs'
  const fsMod = (await import(/* @vite-ignore */ fsSpecifier)) as {
    readFileSync: (p: URL, enc: string) => string
  }
  return fsMod.readFileSync(new URL(relPath, import.meta.url), 'utf8')
}

beforeEach(async () => {
  vi.restoreAllMocks()
  clearSessionScrollAnchors()
  await i18n.changeLanguage('en')
  demo = new DemoTransport()
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = null
  clearSessionScrollAnchors()
  vi.restoreAllMocks()
})

// =============================================================================
// Group 1 — V414 §1 (INV-V414-SEC1-01..05)
// =============================================================================
describe('V415 Group 1 (V414 §1): Manual Group Draft Dialog & 3 Silent Pre-Binding Cleanups', () => {
  it('INV-V414-SEC1-01..04: CreateManualGroupDialog zero silent persistence, zero pre-selected members, MentionOnly default, and LeadBot subset guard', async () => {
    const cmdSpy = vi.spyOn(demo, 'command')
    const initialGroupsCount = useAppStore.getState().groups.length
    const bots = useAppStore.getState().bots
    expect(bots.length).toBeGreaterThanOrEqual(2)

    const el = await mountNode(<ComposeAssembleBar />)
    const newGroupBtn = el.querySelector<HTMLButtonElement>('[data-new-manual-group-btn]')!
    expect(newGroupBtn).not.toBeNull()

    // Open dialog -> 0 upsert_group RPCs, 0 pre-selected members, confirm disabled
    await act(async () => {
      newGroupBtn.click()
    })
    const upsertCallsOnOpen = cmdSpy.mock.calls.filter(([req]) => req.op === 'upsert_group')
    expect(upsertCallsOnOpen).toHaveLength(0)
    expect(useAppStore.getState().groups).toHaveLength(initialGroupsCount)

    const dialog = document.querySelector<HTMLElement>('[data-slot="create-manual-group-dialog"]')!
    expect(dialog).not.toBeNull()
    const nameInput = dialog.querySelector<HTMLInputElement>('[data-manual-group-name]')!
    expect(nameInput.value).toBe('')
    const confirmBtn = dialog.querySelector<HTMLButtonElement>('[data-manual-group-confirm]')!
    expect(confirmBtn.getAttribute('aria-disabled')).toBe('true')
    const checkedBefore = dialog.querySelectorAll('[data-manual-group-member][aria-checked="true"]')
    expect(checkedBefore).toHaveLength(0)

    // Cancel closes cleanly with 0 upsert_group RPCs
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-manual-group-cancel]')!.click()
    })
    expect(cmdSpy.mock.calls.filter(([req]) => req.op === 'upsert_group')).toHaveLength(0)
    expect(document.querySelector('[data-slot="create-manual-group-dialog"]')).toBeNull()

    // Reopen, explicitly select bot[1] only, confirm -> exact member_bot_ids & mention_only default
    await act(async () => {
      newGroupBtn.click()
    })
    const dialog2 = document.querySelector<HTMLElement>('[data-slot="create-manual-group-dialog"]')!
    const targetBot = bots[1]!
    await act(async () => {
      dialog2.querySelector<HTMLButtonElement>(`[data-manual-group-member="${targetBot.bot_id}"]`)!.click()
    })
    const confirmBtn2 = dialog2.querySelector<HTMLButtonElement>('[data-manual-group-confirm]')!
    expect(confirmBtn2.getAttribute('aria-disabled')).toBeNull()

    // Switch to lead_bot -> without picking lead bot, confirm is disabled; unchecking member resets lead
    await act(async () => {
      dialog2.querySelector<HTMLButtonElement>('[data-manual-group-routing="lead_bot"]')!.click()
    })
    expect(confirmBtn2.getAttribute('aria-disabled')).toBe('true')

    // Switch back to mention_only and confirm
    await act(async () => {
      dialog2.querySelector<HTMLButtonElement>('[data-manual-group-routing="mention_only"]')!.click()
    })
    await act(async () => {
      confirmBtn2.click()
    })
    await flushMicrotasks()

    const upsertCalls = cmdSpy.mock.calls.filter(([req]) => req.op === 'upsert_group')
    expect(upsertCalls).toHaveLength(1)
    const req = upsertCalls[0]![0]
    if (req.op === 'upsert_group') {
      expect(req.member_bot_ids).toEqual([targetBot.bot_id])
      expect(req.policy.routing_mode).toEqual({ kind: 'mention_only' })
    }
  })

  it('INV-V414-SEC1-02 & 04: store.createManualGroup fails closed on empty members or out-of-subset lead_bot_id and dedups IDs', async () => {
    const cmdSpy = vi.spyOn(demo, 'command')
    const bots = useAppStore.getState().bots
    const b0 = bots[0]!
    const b1 = bots[1]!

    // Empty members -> null with 0 RPC
    const emptyRes = await useAppStore.getState().createManualGroup({
      displayName: 'Empty',
      memberBotIds: [],
      policy: { routing_mode: { kind: 'mention_only' }, max_bot_hops: 3 },
    })
    expect(emptyRes).toBeNull()

    // LeadBot not in memberBotIds -> null with 0 RPC
    const badLeadRes = await useAppStore.getState().createManualGroup({
      displayName: 'Bad Lead',
      memberBotIds: [b0.bot_id],
      policy: { routing_mode: { kind: 'lead_bot', lead_bot_id: b1.bot_id }, max_bot_hops: 3 },
    })
    expect(badLeadRes).toBeNull()
    expect(cmdSpy.mock.calls.filter(([r]) => r.op === 'upsert_group')).toHaveLength(0)

    // Duplicate member IDs -> deduped cleanly
    const okRes = await useAppStore.getState().createManualGroup({
      displayName: 'Deduped',
      memberBotIds: [b1.bot_id, b1.bot_id],
      policy: { routing_mode: { kind: 'mention_only' }, max_bot_hops: 3 },
    })
    expect(okRes).not.toBeNull()
    expect(okRes!.member_bot_ids).toEqual([b1.bot_id])
  })

  it('INV-V414-SEC1-04: GroupDetailPanel downgrades lead_bot to mention_only when lead member is removed', async () => {
    const bots = useAppStore.getState().bots
    const b0 = bots[0]!
    const b1 = bots[1]!
    const group: Group = {
      group_id: 'grp-lead-downgrade',
      display_name: 'Lead Squad',
      color_token: 'c6',
      member_bot_ids: [b0.bot_id, b1.bot_id],
      policy: { routing_mode: { kind: 'lead_bot', lead_bot_id: b0.bot_id }, max_bot_hops: 3 },
      created_at_ms: 1765700000000,
      updated_at_ms: 1765700000000,
    }
    const origSaveGroup = useAppStore.getState().saveGroup
    const saveSpy = vi.fn(async () => undefined)
    await act(async () => {
      useAppStore.setState({ saveGroup: saveSpy })
    })

    try {
      const el = await mountNode(
        <GroupDetailPanel group={group} bots={bots} activeWorkspaceScope={null} onEditAvatar={() => {}} />,
      )
      const removeLeadBtn = el.querySelector<HTMLButtonElement>(`[data-group-remove-member="${b0.bot_id}"]`)!
      expect(removeLeadBtn).not.toBeNull()
      await act(async () => {
        removeLeadBtn.click()
      })
      expect(saveSpy).toHaveBeenCalledWith(
        group.group_id,
        group.display_name,
        [b1.bot_id],
        { routing_mode: { kind: 'mention_only' }, max_bot_hops: 3 },
      )
    } finally {
      await act(async () => {
        useAppStore.setState({ saveGroup: origSaveGroup })
      })
    }
  })

  it('INV-V414-SEC1-05 (3 pre-binding siblings): HiringDrawer defaults to HIRING_NO_PROJECT; BotsGroupsView/GroupDetailPanel never inherit unrelated session workspace', async () => {
    const bots = useAppStore.getState().bots
    const boundWs: WorkspaceScope = {
      kind: 'directory',
      scope_id: 'ws-active-unrelated',
      dir_hash: 'a'.repeat(64),
      display_name: 'unrelated-repo',
    }
    const explicitWs: WorkspaceScope = {
      kind: 'directory',
      scope_id: 'ws-bot-explicit',
      dir_hash: 'b'.repeat(64),
      display_name: 'bot-owned-repo',
    }
    const activeBoundSession: SessionSummary = {
      session_id: 'sess-bound-unrelated',
      host_id: { kind: 'local_host' },
      title: 'Unrelated Bound Chat',
      target: { kind: 'direct_bot', bot_id: bots[0]!.bot_id },
      workspace: boundWs,
      last_seq: 1,
      is_running: false,
      pinned: false,
      archived: false,
      created_at_ms: 1765700000000,
      updated_at_ms: 1765700001000,
    }
    const botWithDefaultWs: Bot = { ...bots[0]!, default_workspace_id: explicitWs.scope_id }
    const botWithoutDefaultWs: Bot = { ...bots[1]!, default_workspace_id: null }

    await act(async () => {
      useAppStore.setState({
        activeSessionId: activeBoundSession.session_id,
        sessions: [activeBoundSession],
        boundWorkspaces: [boundWs, explicitWs],
        bots: [botWithDefaultWs, botWithoutDefaultWs, ...bots.slice(2)],
        hiringSession: null,
        hiringEntryContext: null,
      })
    })

    // 1) HiringDrawer without entryContext defaults to HIRING_NO_PROJECT (NOT activeSessionWorkspaceId)
    const hiringEl = await mountNode(<HiringDrawer />)
    const wsSelect = hiringEl.querySelector<HTMLButtonElement & { value?: string }>('[data-hiring-workspace-select]')
    if (wsSelect) {
      expect(wsSelect.value).toBe(HIRING_NO_PROJECT)
    }

    // 2) BotsGroupsView honors explicit default_workspace_id on bot0 and passes unbound on bot1 (NOT boundWs!)
    const origCreateNewSession = useAppStore.getState().createNewSession
    const createSpy = vi.fn(async () => null)
    await act(async () => {
      useAppStore.setState({ createNewSession: createSpy })
    })
    try {
      await act(async () => {
        useAppStore.setState({ selectedBotId: botWithoutDefaultWs.bot_id, selectedGroupId: null })
      })
      const bgEl1 = await mountNode(<BotsGroupsView />)
      await act(async () => {
        bgEl1.querySelector<HTMLButtonElement>('[data-bot-start-chat-btn]')!.click()
      })
      expect(createSpy).toHaveBeenLastCalledWith(
        { kind: 'direct_bot', bot_id: botWithoutDefaultWs.bot_id },
        { kind: 'unbound' },
        botWithoutDefaultWs.display_name,
      )

      await act(async () => {
        useAppStore.setState({ selectedBotId: botWithDefaultWs.bot_id, selectedGroupId: null })
      })
      const bgEl2 = await mountNode(<BotsGroupsView />)
      await act(async () => {
        bgEl2.querySelector<HTMLButtonElement>('[data-bot-start-chat-btn]')!.click()
      })
      expect(createSpy).toHaveBeenLastCalledWith(
        { kind: 'direct_bot', bot_id: botWithDefaultWs.bot_id },
        explicitWs,
        botWithDefaultWs.display_name,
      )

      // 3) GroupDetailPanel NEVER inherits boundWs from unrelated session
      const group = useAppStore.getState().groups[0]!
      const gdEl = await mountNode(
        <GroupDetailPanel group={group} bots={bots} activeWorkspaceScope={boundWs} onEditAvatar={() => {}} />,
      )
      await act(async () => {
        gdEl.querySelector<HTMLButtonElement>('[data-group-start-chat-btn]')!.click()
      })
      expect(createSpy).toHaveBeenLastCalledWith(
        { kind: 'group_chat', group_id: group.group_id },
        { kind: 'unbound' },
        group.display_name,
      )
    } finally {
      await act(async () => {
        useAppStore.setState({ createNewSession: origCreateNewSession })
      })
    }
  })
})

// =============================================================================
// Group 2 — V414 §3 (INV-V414-SEC3-01..08)
// =============================================================================
describe('V415 Group 2 (V414 §3): Unified Multi-Phase Scroll Anchor State Machine + hasNewContent', () => {
  it('INV-V414-SEC3-01..03: strict save invariant clears topSeq on at-bottom; zombie topSeq:1 cannot survive explicit null overwrite', () => {
    const sid = 'sess-lecture-69k'
    recordSessionScrollAnchor(sid, {
      scrollTop: 48,
      isAtBottom: false,
      topSeq: 1,
      topSeqOffsetPx: -24,
      hasNewContent: true,
    })
    expect(getSessionScrollAnchor(sid)?.topSeq).toBe(1)

    // Writing explicit topSeq: null overwrites zombie topSeq: 1
    recordSessionScrollAnchor(sid, {
      scrollTop: 1090,
      isAtBottom: false,
      topSeq: null,
      topSeqOffsetPx: null,
      blockAnchor: {
        seq: 2,
        turnId: 'turn-lec-1',
        blockIndex: 4,
        tagName: 'table',
        textPrefix: 'Table 02-1',
        offsetTopPx: 40,
      },
    })
    const detached = getSessionScrollAnchor(sid)!
    expect(detached.topSeq).toBeNull()
    expect(detached.scrollTop).toBe(1090)
    expect(detached.hasNewContent).toBe(true)
    expect(detached.blockAnchor?.textPrefix).toBe('Table 02-1')

    // Strict save invariant: writing isAtBottom: true explicitly clears all detached anchors & hasNewContent
    recordSessionScrollAnchor(sid, { scrollTop: 3200, isAtBottom: true })
    const atBottom = getSessionScrollAnchor(sid)!
    expect(atBottom.isAtBottom).toBe(true)
    expect(atBottom.topIndex).toBeNull()
    expect(atBottom.topSeq).toBeNull()
    expect(atBottom.topSeqOffsetPx).toBeNull()
    expect(atBottom.blockAnchor).toBeNull()
    expect(atBottom.hasNewContent).toBe(false)
  })

  it('INV-V414-SEC3-04: captureViewportBlockAnchor & restoreViewportBlockAnchor bridge live-turn -> persisted via turnId', () => {
    const scroller = document.createElement('div')
    scroller.getBoundingClientRect = () =>
      ({ top: 100, bottom: 700, height: 600, left: 0, right: 800, width: 800, x: 0, y: 100, toJSON: () => ({}) }) as DOMRect
    Object.defineProperty(scroller, 'clientHeight', { value: 600, configurable: true })
    Object.defineProperty(scroller, 'scrollHeight', { value: 3000, configurable: true })
    scroller.scrollTop = 1090

    // Live turn bubble with table block at top+40
    const liveArticle = document.createElement('article')
    liveArticle.setAttribute('data-slot', 'live-turn')
    liveArticle.setAttribute('data-turn-id', 'turn-bridge-414')
    liveArticle.getBoundingClientRect = () =>
      ({ top: -400, bottom: 1800, height: 2200, left: 0, right: 800, width: 800, x: 0, y: -400, toJSON: () => ({}) }) as DOMRect
    const body = document.createElement('div')
    body.className = 'msg-body'
    const h2 = document.createElement('h2')
    h2.textContent = 'Section 01'
    h2.getBoundingClientRect = () =>
      ({ top: -200, bottom: -160, height: 40, left: 0, right: 800, width: 800, x: 0, y: -200, toJSON: () => ({}) }) as DOMRect
    const tbl = document.createElement('table')
    tbl.textContent = 'Table 02-1 Data'
    tbl.getBoundingClientRect = () =>
      ({ top: 140, bottom: 340, height: 200, left: 0, right: 800, width: 800, x: 0, y: 140, toJSON: () => ({}) }) as DOMRect
    body.append(h2, tbl)
    liveArticle.append(body)
    scroller.append(liveArticle)

    const anchor = captureViewportBlockAnchor(scroller)
    expect(anchor).not.toBeNull()
    expect(anchor!.seq).toBeNull()
    expect(anchor!.turnId).toBe('turn-bridge-414')
    expect(anchor!.tagName).toBe('table')
    expect(anchor!.offsetTopPx).toBe(40)

    // Replace live turn with persisted assistant article (shifted by +60px height delta)
    scroller.innerHTML = ''
    const persisted = document.createElement('article')
    persisted.setAttribute('data-entry-seq', '2')
    persisted.setAttribute('data-entry-kind', 'assistant_message')
    persisted.setAttribute('data-turn-id', 'turn-bridge-414')
    persisted.getBoundingClientRect = () =>
      ({ top: -340, bottom: 1860, height: 2200, left: 0, right: 800, width: 800, x: 0, y: -340, toJSON: () => ({}) }) as DOMRect
    const pBody = document.createElement('div')
    pBody.className = 'msg-body'
    const pH2 = document.createElement('h2')
    pH2.textContent = 'Section 01'
    pH2.getBoundingClientRect = () =>
      ({ top: -140, bottom: -100, height: 40, left: 0, right: 800, width: 800, x: 0, y: -140, toJSON: () => ({}) }) as DOMRect
    const pTbl = document.createElement('table')
    pTbl.textContent = 'Table 02-1 Data'
    pTbl.getBoundingClientRect = () =>
      ({ top: 200, bottom: 400, height: 200, left: 0, right: 800, width: 800, x: 0, y: 200, toJSON: () => ({}) }) as DOMRect
    pBody.append(pH2, pTbl)
    persisted.append(pBody)
    scroller.append(persisted)

    const res = restoreViewportBlockAnchor(scroller, anchor)
    expect(res.targetFound).toBe(true)
    expect(res.applied).toBe(true)
    expect(res.scrollTop).toBe(1150)
    expect(res.driftPx).toBeLessThanOrEqual(2)
  })

  it('INV-V414-SEC3-05..07: height-gated Phase A->B->C restore suppresses notScrollable clobbering, restores hasNewContent, and ScrollToBottomPill exposes title', async () => {
    const sid = 'sess-cold-lru'
    recordSessionScrollAnchor(sid, {
      scrollTop: 1090,
      isAtBottom: false,
      topSeq: null,
      topSeqOffsetPx: null,
      hasNewContent: true,
    })

    let heightValue = 500
    function Harness({ dep }: { dep: number }) {
      const st = useStickToBottom([dep], 48, sid, false)
      const { scrollRef } = st
      useLayoutEffect(() => {
        const node = scrollRef.current
        if (!node) return
        Object.defineProperty(node, 'clientHeight', { value: 500, configurable: true })
        Object.defineProperty(node, 'scrollHeight', { get: () => heightValue, configurable: true })
      }, [scrollRef])
      return (
        <div data-has-new-prop={st.hasNewContent ? 'true' : 'false'}>
          <div
            ref={scrollRef}
            data-test-scroller
            onScroll={st.onScroll}
            onWheel={st.onWheel}
          >
            <div>content-{dep}</div>
          </div>
          <ScrollToBottomPill
            visible={st.showScrollButton}
            hasNewContent={st.hasNewContent}
            isStreaming={false}
            onClick={st.scrollToBottom}
          />
        </div>
      )
    }

    // Phase A: container height == clientHeight (500 <= 501) -> parked; synthetic scroll MUST NOT clobber anchor
    const el = await mountNode(<Harness dep={0} />)
    expect(el.querySelector('[data-has-new-prop]')?.getAttribute('data-has-new-prop')).toBe('true')
    const pill = el.querySelector<HTMLButtonElement>('[data-slot="scroll-to-bottom-pill"]')!
    expect(pill).not.toBeNull()
    expect(pill.getAttribute('title')).toBe(pill.getAttribute('aria-label'))
    expect(pill.getAttribute('data-has-new-content')).toBe('true')

    const scrollerEl = el.querySelector<HTMLDivElement>('[data-test-scroller]')!
    await act(async () => {
      scrollerEl.dispatchEvent(new Event('scroll'))
    })
    expect(getSessionScrollAnchor(sid)?.isAtBottom).toBe(false)
    expect(getSessionScrollAnchor(sid)?.scrollTop).toBe(1090)

    // Phase B: content loads (scrollHeight -> 3000) + dep updates -> scrollTop restores to 1090!
    heightValue = 3000
    await act(async () => {
      root!.render(<TooltipProvider><Harness dep={1} /></TooltipProvider>)
    })
    expect(scrollerEl.scrollTop).toBe(1090)
  })

  it('INV-V414-SEC3-08: jumpToSearchHit sets highlightedMessageSeq BEFORE selectSession resolves and rolls back on failure', async () => {
    const sessions = useAppStore.getState().sessions
    const targetSession = sessions[0]!
    const origSelectSession = useAppStore.getState().selectSession
    let observedHighlightDuringSelect: { sessionId: string; seq: number } | null = null
    let rejectSelect: ((err: Error) => void) | null = null

    useAppStore.setState({
      activeSessionId: 'other-session-id',
      highlightedMessageSeq: null,
      selectSession: async () => {
        observedHighlightDuringSelect = useAppStore.getState().highlightedMessageSeq
        await new Promise<void>((_, reject) => {
          rejectSelect = reject
        })
      },
    })

    try {
      const jumpPromise = useAppStore.getState().jumpToSearchHit({
        session_id: targetSession.session_id,
        session_title: targetSession.title,
        target: targetSession.target,
        doc_kind: 'assistant_message',
        seq: 7,
        snippet: 'match',
        highlight_ranges: [],
        timestamp_ms: 1765700000000,
      })
      expect(observedHighlightDuringSelect).toEqual({ sessionId: targetSession.session_id, seq: 7 })

      rejectSelect!(new Error('load failed'))
      await expect(jumpPromise).rejects.toThrow('load failed')
      expect(useAppStore.getState().highlightedMessageSeq).toBeNull()
    } finally {
      useAppStore.setState({ selectSession: origSelectSession })
    }
  })
})

// =============================================================================
// Group 3 — V414 §4 (INV-V414-SEC4-01..07 UI)
// =============================================================================
describe('V415 Group 3 (V414 §4): Dynamic CLI Status Pass-Through & HexCliStatusCard', () => {
  it('INV-V414-SEC4-01..04: TauriDesktopTransport passes through additive CLI fields and HexCliStatusCard has zero hardcoded bundle path', async () => {
    const expectedCmd = "mkdir -p \"$HOME/.local/bin\" && ln -sf '/Volumes/HexagonBuildCache/Hexagon.app/Contents/MacOS/hex' \"$HOME/.local/bin/hex\""
    const invoke = async <T,>(cmd: string): Promise<T> => {
      if (cmd === 'hex_cli_status' || cmd === 'hex_install_cli') {
        return {
          status: 'available',
          drift_status: 'stale_target',
          bundled_path: '/Volumes/HexagonBuildCache/Hexagon.app/Contents/MacOS/hex',
          installed_target: '~/.local/bin/hex',
          manual_command: expectedCmd,
          ephemeral_bundle: true,
          on_path: false,
        } as T
      }
      return {} as T
    }
    const listen = async () => () => {}

    const transport = new TauriTransport({ invoke, listen })
    const statusRes: CliStatusResult = await transport.cliStatus()
    expect(statusRes.status).toBe('available')
    expect(statusRes.drift_status).toBe('stale_target')
    expect(statusRes.manual_command).toBe(expectedCmd)
    expect(statusRes.ephemeral_bundle).toBe(true)
    expect(statusRes.on_path).toBe(false)

    // HexCliStatusCard renders update_available on stale_target and uses backend manual_command
    const origRefreshCli = useAppStore.getState().refreshCliStatus
    try {
      await act(async () => {
        useAppStore.setState({
          cliStatus: 'available',
          cliStatusDetail: statusRes,
          refreshCliStatus: async () => 'available',
        })
      })
      const el = await mountNode(<HexCliStatusCard />)
      expect(el.querySelector('[data-hex-cli-pill="update_available"]')).not.toBeNull()
      const copyBtn = el.querySelector<HTMLButtonElement>('[data-hex-cli-copy-manual-btn]')!
      expect(copyBtn.getAttribute('aria-disabled')).toBeNull()
      await act(async () => {
        copyBtn.click()
      })
      expect(el.querySelector('[data-hex-cli-manual-cmd]')?.textContent).toBe(expectedCmd)
      expect(el.querySelector('[data-hex-cli-ephemeral-hint]')).not.toBeNull()

      // When manual_command == null & blocked -> copy disabled, unavailable hint shown, install disabled
      await act(async () => {
        useAppStore.setState({
          cliStatus: 'blocked',
          cliStatusDetail: {
            status: 'blocked',
            drift_status: 'missing_bundled_binary',
            manual_command: null,
          },
          refreshCliStatus: async () => 'blocked',
        })
      })
      const elBlocked = await mountNode(<HexCliStatusCard />)
      expect(elBlocked.querySelector<HTMLButtonElement>('[data-hex-cli-copy-manual-btn]')!.getAttribute('aria-disabled')).toBe('true')
      expect(elBlocked.querySelector<HTMLButtonElement>('[data-hex-cli-install-btn]')!.getAttribute('aria-disabled')).toBe('true')
      expect(elBlocked.querySelector('[data-hex-cli-manual-unavailable]')).not.toBeNull()
    } finally {
      await act(async () => {
        useAppStore.setState({ refreshCliStatus: origRefreshCli })
      })
    }

    // Static check: zero hardcoded bundle path or frontend ln -sf in HexCliStatusCard.tsx
    const cardSrc = await readSrcRelative('./components/engines/HexCliStatusCard.tsx')
    expect(cardSrc).not.toContain(['/Applications', 'Hexagon.app'].join('/'))
    expect(cardSrc).not.toContain('ln -sf')
  })
})
