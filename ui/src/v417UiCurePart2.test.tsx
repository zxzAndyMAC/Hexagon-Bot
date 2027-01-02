// V417 UI Cure Part 2 Regression Suite:
// - Group 4 (V416 §7 · INV-V416-SEC7-01..05): Warm-resume lastActiveSessionId & sidebarCollapsed persistence (store.ts +0L).
// - Group 5 (V416 §8A · INV-V416-SEC8A-01..05): 499pt dense header zero clipping + 520pt 4-tab RightWorkbench full display.
// - Group 6 (V416 §8B #1 · INV-V416-SEC8B-01): HexCliStatusCard honest drift copy, enabled copy CTA & CurrentLink installed mapping.
// - Group 7 (4.17.0 Governance): 4.17.0 version parity, 7-locale 3,233-key symmetry, 0 FORBIDDEN_RE, 0 Latin CJK leaks, store.ts === 4276L.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { Bot, Group, SessionSummary } from '@hexagon/protocol-ts'
import type { BoundWorkspaceScope } from '@/lib/workspaceScope'
import { EMPTY_SESSION_EPOCH_BUCKET } from '@/stores/sessionEpochSlice'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import uiPackageJson from '../package.json'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import {
  UI_LAYOUT_STORAGE_KEY,
  clearPersistedUiLayoutStorage,
  flushPersistedUiLayoutNow,
  persistLastActiveSessionId,
  persistSidebarCollapsed,
  readPersistedSidebarCollapsed,
  readPersistedUiLayout,
  resolveBootstrapSessionId,
  sanitizePersistedUiLayout,
} from '@/lib/uiLayoutPersistence'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport'
import { ChatHeader } from '@/components/chat/ChatHeader'
import { RightWorkbench } from '@/components/shell/RightWorkbench'
import { HexCliStatusCard } from '@/components/engines/HexCliStatusCard'
import { TooltipProvider } from '@/components/ui/tooltip'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ALL_LOCALES = {
  en: enLocale,
  es: esLocale,
  fr: frLocale,
  ja: jaLocale,
  pt: ptLocale,
  'zh-CN': zhCnLocale,
  'zh-TW': zhTwLocale,
} as const
type LocaleCode = keyof typeof ALL_LOCALES
const LATIN_LOCALES = ['en', 'es', 'fr', 'pt'] as const
const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized|SharedCheckout|QuotaReserveGate)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

function flattenKeys(obj: unknown, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  if (!obj || typeof obj !== 'object') return out
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    const next = prefix ? `${prefix}.${k}` : k
    if (typeof v === 'string') out[next] = v
    else if (v && typeof v === 'object') Object.assign(out, flattenKeys(v, next))
  }
  return out
}

function extractPlaceholders(str: string): string[] {
  return [...str.matchAll(/\{\{\s*([\w.-]+)\s*\}\}/g)].map((m) => m[1]!).sort()
}

async function readSrcRelative(relPath: string): Promise<string> {
  const fsSpecifier = 'node:fs'
  const fsMod = (await import(/* @vite-ignore */ fsSpecifier)) as {
    readFileSync: (p: string, enc: string) => string
  }
  const url = new URL(relPath, import.meta.url)
  return fsMod.readFileSync(url.pathname, 'utf8')
}

let container: HTMLDivElement | null = null
let root: Root | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (!container) {
    container = document.createElement('div')
    document.body.appendChild(container)
  }
  if (!root) root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return container
}

async function unmountNode(): Promise<void> {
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
}

function makeBot(id: string, name: string): Bot {
  return {
    bot_id: id,
    display_name: name,
    color_token: 'blue',
    soul: { markdown: '', soul_rev: 1, estimated_tokens: 0, updated_at_ms: 1700000000000 },
    fallback_chain_id: 'chain-default',
    tool_permissions: { kind: 'standard_workspace' },
    created_at_ms: 1700000000000,
    updated_at_ms: 1700000000000,
  }
}

function makeGroup(bots: Bot[]): Group {
  return {
    group_id: 'grp-v417',
    display_name: '拾贝练习416',
    color_token: 'blue',
    member_bot_ids: bots.map((b) => b.bot_id),
    policy: {
      routing_mode: { kind: 'lead_bot', lead_bot_id: bots[0]!.bot_id },
      max_bot_hops: 3,
    },
    created_at_ms: 1700000000000,
    updated_at_ms: 1700000000000,
  }
}

beforeEach(async () => {
  localStorage.clear()
  clearPersistedUiLayoutStorage()
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
  })
  const demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
  })
})

afterEach(async () => {
  await unmountNode()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  clearPersistedUiLayoutStorage()
  localStorage.clear()
  vi.restoreAllMocks()
})

// =============================================================================
// Group 4 — V416 §7 (INV-V416-SEC7-01..05)
// =============================================================================
describe('V417 Group 4 (V416 §7 · INV-V416-SEC7-01..05): Warm-Resume Active Session & Sidebar Persistence', () => {
  it('INV-V416-SEC7-01 & 02: persists lastActiveSessionId & sidebarCollapsed across warm restart (setClient + bootstrap) without wiping on null', async () => {
    await useAppStore.getState().bootstrap()
    const sessions = useAppStore.getState().sessions
    expect(sessions.length).toBeGreaterThanOrEqual(2)
    const sessionA = sessions[0]!.session_id
    const sessionB = sessions[1]!.session_id

    // User switches to older session B and collapses sidebar to 56pt
    await useAppStore.getState().selectSession(sessionB)
    useAppStore.getState().setSidebarCollapsed(true)
    window.dispatchEvent(new Event('hex://flush-drafts'))
    flushPersistedUiLayoutNow()

    expect(readPersistedUiLayout()).toEqual({
      v: 1,
      lastActiveSessionId: sessionB,
      sidebarCollapsed: true,
    })
    expect(readPersistedSidebarCollapsed()).toBe(true)

    // Simulate warm restart: setClient resets activeSessionId=null (MUST NOT wipe persisted ID!)
    const freshDemo = new DemoTransport()
    await useAppStore.getState().setClient(freshDemo)
    expect(useAppStore.getState().activeSessionId).toBeNull()
    expect(readPersistedUiLayout().lastActiveSessionId).toBe(sessionB)

    // bootstrap() resumes session B instead of newer sessions[0] (sessionA)
    await useAppStore.getState().bootstrap()
    expect(useAppStore.getState().activeSessionId).toBe(sessionB)
    expect(useAppStore.getState().activeSessionId).not.toBe(sessionA)
    expect(readPersistedSidebarCollapsed()).toBe(true)

    // toggleSidebar flips persisted value cleanly
    useAppStore.getState().toggleSidebar()
    expect(useAppStore.getState().sidebarCollapsed).toBe(false)
    expect(readPersistedSidebarCollapsed()).toBe(false)
  })

  it('INV-V416-SEC7-03: deleteSession and archiving clear persisted lastActiveSessionId, and stale/archived IDs gracefully fall back to sessions[0]', async () => {
    await useAppStore.getState().bootstrap()
    const sessions = useAppStore.getState().sessions
    const targetA = sessions[0]!.session_id
    const targetB = sessions[1]!.session_id

    await useAppStore.getState().selectSession(targetB)
    expect(readPersistedUiLayout().lastActiveSessionId).toBe(targetB)

    // Archiving targetB clears persisted lastActiveSessionId
    await useAppStore.getState().updateSessionMeta(targetB, { archived: true })
    expect(readPersistedUiLayout().lastActiveSessionId).toBeNull()

    // Deleting targetA clears persisted lastActiveSessionId
    await useAppStore.getState().selectSession(targetA)
    expect(readPersistedUiLayout().lastActiveSessionId).toBe(targetA)
    await useAppStore.getState().deleteSession(targetA)
    expect(readPersistedUiLayout().lastActiveSessionId).not.toBe(targetA)

    // Stale/deleted/archived ID in storage resolves cleanly to first non-archived session & cleans storage
    persistLastActiveSessionId('sess-deleted-999')
    const mockSessions: Pick<SessionSummary, 'session_id' | 'archived'>[] = [
      { session_id: 'sess-live-1', archived: false },
      { session_id: 'sess-archived-2', archived: true },
    ]
    expect(resolveBootstrapSessionId(mockSessions)).toBe('sess-live-1')
    expect(readPersistedUiLayout().lastActiveSessionId).toBeNull()

    persistLastActiveSessionId('sess-archived-2')
    expect(resolveBootstrapSessionId(mockSessions)).toBe('sess-live-1')
    expect(readPersistedUiLayout().lastActiveSessionId).toBeNull()
  })

  it('INV-V416-SEC7-04: fresh ui_resume_state wins once via consumed watermark while stale consumed rows never hijack later warm restarts', async () => {
    await useAppStore.getState().bootstrap()
    const sessions = useAppStore.getState().sessions
    const sessU = sessions[0]!.session_id
    const sessL = sessions[1]!.session_id

    // Persist local preference sessL, while daemon returns fresh hot-upgrade ui_resume_state -> sessU
    persistLastActiveSessionId(sessL)
    const client = useAppStore.getState().client
    const origQuery = client.query.bind(client)
    vi.spyOn(client, 'query').mockImplementation(async (req) => {
      if (req.op === 'get_ui_resume_state') {
        return {
          op: 'ui_resume_state',
          state: {
            active_session_id: sessU,
            open_session_ids: [sessU, sessL],
            split_session_id: null,
            updated_at_ms: 1700000001234,
          },
        }
      }
      return origQuery(req)
    })

    // First hydration (fresh post-upgrade): sessU wins over sessL and records consumed watermark
    useAppStore.setState({ activeSessionId: null })
    await useAppStore.getState().hydratePostRestartResume()
    await act(async () => {
      await Promise.resolve()
    })
    expect(localStorage.getItem('hex.upgrade.resumeConsumedAt')).toBe('1700000001234')
    expect(useAppStore.getState().activeSessionId).toBe(sessU)

    // Subsequent normal warm restart: user switched to sessL, stale ui_resume_state (same updated_at_ms) MUST NOT hijack sessL
    await useAppStore.getState().selectSession(sessL)
    expect(useAppStore.getState().activeSessionId).toBe(sessL)
    await useAppStore.getState().hydratePostRestartResume()
    await act(async () => {
      await Promise.resolve()
    })
    expect(useAppStore.getState().activeSessionId).toBe(sessL)
  })

  it('INV-V416-SEC7-05: enforces strict 3-key zero-plaintext schema on both write and read', () => {
    persistSidebarCollapsed(true)
    persistLastActiveSessionId('sess_valid.123:abc-9')
    const raw = localStorage.getItem(UI_LAYOUT_STORAGE_KEY)!
    const parsed = JSON.parse(raw) as Record<string, unknown>
    expect(Object.keys(parsed).sort()).toEqual(['lastActiveSessionId', 'sidebarCollapsed', 'v'])
    expect(parsed).toEqual({
      v: 1,
      lastActiveSessionId: 'sess_valid.123:abc-9',
      sidebarCollapsed: true,
    })

    // Reject plaintext/CJK/slash/oversized IDs on write
    persistLastActiveSessionId('林间课堂416 秘密标题')
    expect(readPersistedUiLayout().lastActiveSessionId).toBe('sess_valid.123:abc-9')
    persistLastActiveSessionId('/Users/alice/secret/repo')
    expect(readPersistedUiLayout().lastActiveSessionId).toBe('sess_valid.123:abc-9')

    // Strip poisoned extra keys & invalid IDs on read
    localStorage.setItem(
      UI_LAYOUT_STORAGE_KEY,
      JSON.stringify({
        v: 1,
        lastActiveSessionId: 'bad/path with spaces',
        sidebarCollapsed: true,
        title: 'Secret Title',
        messages: ['leak'],
        workspacePath: '/etc/passwd',
      }),
    )
    const sanitized = readPersistedUiLayout()
    expect(Object.keys(sanitized).sort()).toEqual(['lastActiveSessionId', 'sidebarCollapsed', 'v'])
    expect(sanitized).toEqual({
      v: 1,
      lastActiveSessionId: null,
      sidebarCollapsed: true,
    })

    // Malformed / wrong version falls back cleanly
    expect(sanitizePersistedUiLayout({ v: 2, lastActiveSessionId: 'sess-1', sidebarCollapsed: true })).toEqual({
      v: 1,
      lastActiveSessionId: null,
      sidebarCollapsed: false,
    })
  })
})

// =============================================================================
// Group 5 — V416 §8A (INV-V416-SEC8A-01..05)
// =============================================================================
describe('V417 Group 5 (V416 §8A · INV-V416-SEC8A-01..05): 499pt Dense Header Zero-Clip & 520pt Workbench Tabs', () => {
  it('INV-V416-SEC8A-01..03: raises dense group header breakpoints to protect 4-cell GroupAvatar, title & IDE controls while preserving non-dense 1-on-1 contracts', async () => {
    const bots = [
      makeBot('b1', '总控'),
      makeBot('b2', '架构师'),
      makeBot('b3', '前端'),
      makeBot('b4', '测试'),
      makeBot('b5', '安全'),
    ]
    const group = makeGroup(bots)
    const ws: BoundWorkspaceScope = {
      kind: 'git_repo',
      scope_id: 'scope-role416',
      common_dir_hash: 'a'.repeat(64),
      display_name: 'role416',
      branch: 'main',
      dirty_count: 1,
    }

    await act(async () => {
      useAppStore.setState({
        bots,
        groups: [group],
        sidebarCollapsed: true,
        sidecarOpen: true,
        contextEpochsBySession: {
          'sess-grp': {
            ...EMPTY_SESSION_EPOCH_BUCKET,
            contextEpochs: [
              { context_epoch_id: 'ep-1', session_id: 'sess-grp', bot_id: 'b1', epoch_no: 1, status: 'sealed', created_at_ms: 1 },
              { context_epoch_id: 'ep-2', session_id: 'sess-grp', bot_id: 'b1', epoch_no: 2, status: 'sealed', created_at_ms: 2 },
              { context_epoch_id: 'ep-3', session_id: 'sess-grp', bot_id: 'b1', epoch_no: 3, status: 'active', created_at_ms: 3 },
            ],
            drawerOpen: false,
            loading: false,
          },
        },
      })
    })

    const el = await mountNode(
      <ChatHeader
        sessionId="sess-grp"
        sessionTitle="拾贝练习416"
        isColdStart={false}
        isStreaming={false}
        target={{ kind: 'group_chat', group_id: group.group_id }}
        targetName={group.display_name}
        activeBot={null}
        activeGroup={group}
        activeGroupMembers={bots}
        workspace={ws}
        trustedWorkspaces={[ws]}
        isTauriMode={true}
        macOverride={true}
        openPopover={null}
        onOpenPopoverChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onPickTarget={() => {}}
      />,
    )

    // Header removes double gap <560px
    const header = el.querySelector<HTMLElement>('[data-slot="chat-header"]')!
    expect(header.className).toContain('gap-0')
    expect(header.className).toContain('@[560px]:gap-2')
    expect(header.className).toContain('overflow-hidden')

    // GroupAvatar retains shrink-0
    expect(el.querySelector('[data-slot="group-avatar"]')).not.toBeNull()

    // Secondary actions collapse behind overflow until @[760px] in group chat
    expect(el.querySelector('[data-chat-header-overflow-btn]')?.className).toContain('@[760px]:hidden')
    expect(el.querySelector('[data-d61-cli-toggle-btn]')?.className).toContain('@[760px]:inline-flex')
    expect(el.querySelector('[data-chat-export-markdown-btn]')?.className).toContain('@[760px]:inline-flex')
    expect(el.querySelector('[data-split-pane-btn]')?.className).toContain('@[760px]:inline-flex')

    // Epoch text deferred to @[640px], CLI text & IDE text deferred to @[960px]
    const epochSpan = el.querySelector('[data-epoch-history-trigger] span')
    expect(epochSpan?.className).toContain('@[640px]:inline')
    const cliSpan = el.querySelector('[data-d61-cli-toggle-btn] span')
    expect(cliSpan?.className).toContain('@[960px]:inline')
    const ideSpan = el.querySelector('[data-header-open-builtin-ide] span')
    expect(ideSpan?.className).toContain('@[960px]:inline')
    expect(el.querySelector('[data-slot="chat-header-ide-controls"]')?.className).toContain('@lg:inline-flex')

    // Dense Popovers: hidden <380px, workspace display @560px, target label @920px
    const targetCapsule = el.querySelector('[data-target-capsule]')!
    expect(targetCapsule.className).toContain('hidden @[380px]:inline-flex')
    expect(targetCapsule.querySelector('span')?.className).toContain('@[920px]:inline')
    const wsCapsule = el.querySelector('[data-workspace-capsule]')!
    expect(wsCapsule.className).toContain('hidden @[380px]:inline-flex')
    expect(el.querySelector('[data-workspace-display-name]')?.className).toContain('@[560px]:inline')

    // GroupChatOverlays: rename hidden <600px, members compact Users <580px, tasks label @920px
    expect(el.querySelector('[data-group-rename-btn]')?.className).toContain('hidden')
    expect(el.querySelector('[data-group-rename-btn]')?.className).toContain('@[600px]:inline-flex')
    const membersBtn = el.querySelector('[data-group-members-trigger]')!
    expect(membersBtn.getAttribute('aria-label')).toContain('拾贝练习416 (5)')
    expect(membersBtn.querySelector('svg')?.getAttribute('class')).toContain('@[580px]:hidden')
    expect(el.querySelector('[data-group-tasks-trigger] span')?.className).toContain('@[920px]:inline')

    // Non-dense 1-on-1 chat preserves legacy @[460px], @md, @2xl contracts
    await act(async () => {
      useAppStore.setState({ sidebarCollapsed: false })
    })
    const elDirect = await mountNode(
      <ChatHeader
        sessionId="sess-direct"
        sessionTitle="单聊测试"
        isColdStart={false}
        isStreaming={false}
        target={{ kind: 'direct_bot', bot_id: bots[0]!.bot_id }}
        targetName={bots[0]!.display_name}
        activeBot={bots[0]!}
        activeGroup={null}
        activeGroupMembers={[]}
        workspace={ws}
        trustedWorkspaces={[ws]}
        isTauriMode={true}
        macOverride={false}
        openPopover={null}
        onOpenPopoverChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onPickTarget={() => {}}
      />,
    )
    expect(elDirect.querySelector('[data-chat-header-overflow-btn]')?.className).toContain('@[460px]:hidden')
    expect(elDirect.querySelector('[data-d61-cli-toggle-btn] span')?.className).toContain('@2xl:inline')
    expect(elDirect.querySelector('[data-workspace-display-name]')?.className).toContain('@md:inline')
  })

  it('INV-V416-SEC8A-04 & 05: RightWorkbench 4 tabs use compact shrinkable geometry (min-w-[68px] max-w-[168px] shrink) and index.css keeps @keyframes === 21', async () => {
    await act(async () => {
      useAppStore.setState({
        sidecarOpen: true,
        workbenchTabs: [
          { id: 't-ide', kind: 'ide' },
          { id: 't-diff', kind: 'diff' },
          { id: 't-browser', kind: 'browser' },
          { id: 't-worktree', kind: 'worktree' },
        ],
        activeWorkbenchTabId: 't-ide',
      })
    })

    const el = await mountNode(<RightWorkbench />)
    const tabs = [...el.querySelectorAll<HTMLElement>('[data-workbench-tab]')]
    expect(tabs).toHaveLength(4)
    for (const tab of tabs) {
      expect(tab.className).toContain('min-w-[68px]')
      expect(tab.className).toContain('max-w-[168px]')
      expect(tab.className).toContain('shrink')
      expect(tab.className).toContain('gap-1')
      expect(tab.className).toContain('px-1.5')
      expect(tab.className).not.toContain('min-w-[104px]')
      expect(tab.className).not.toContain('shrink-0')
    }

    const cssSrc = await readSrcRelative('./index.css')
    const keyframesMatches = cssSrc.match(/^\s*@keyframes\s+/gm) ?? []
    expect(keyframesMatches).toHaveLength(21)
  })
})

// =============================================================================
// Group 6 — V416 §8B #1 (INV-V416-SEC8B-01)
// =============================================================================
describe('V417 Group 6 (V416 §8B #1 · INV-V416-SEC8B-01): HexCliStatusCard Honest Drift Copy, Enabled Copy CTA & CurrentLink Mapping', () => {
  it('maps driftStatus=current (Blocked|CurrentLink) to installed & collapses manual bar; renders factual staleTargetDelta (never self-arrow) & enabled copy CTA when auto-install is blocked', async () => {
    const manualCmd =
      "mkdir -p \"$HOME/.local/bin\" && ln -sf '/Volumes/Hexagon/Hexagon.app/Contents/MacOS/hex' \"$HOME/.local/bin/hex\""
    const writeTextSpy = vi.fn(async () => {})
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: writeTextSpy },
    })

    const origRefresh = useAppStore.getState().refreshCliStatus
    try {
      // 1. Blocked | CurrentLink (status: 'blocked', drift_status: 'current') -> installed + manual bar collapsed
      await act(async () => {
        useAppStore.setState({
          cliStatus: 'blocked',
          cliStatusDetail: {
            status: 'blocked',
            drift_status: 'current',
            installed_target: '~/.local/bin/hex',
            manual_command: manualCmd,
            on_path: true,
          },
          refreshCliStatus: async () => 'blocked',
        })
      })
      const elCurrent = await mountNode(<HexCliStatusCard />)
      expect(elCurrent.querySelector('[data-slot="hex-cli-status-card"]')?.getAttribute('data-hex-cli-mode')).toBe(
        'installed',
      )
      expect(elCurrent.querySelector('[data-hex-cli-pill="installed"]')).not.toBeNull()
      expect(elCurrent.querySelector('[data-slot="hex-cli-manual-bar"]')).toBeNull()

      // 2. stale_target + blocked + manual_command -> factual delta (NEVER v4.17.0 -> v4.17.0) + enabled Copy update command CTA
      await act(async () => {
        useAppStore.setState({
          cliStatus: 'blocked',
          cliStatusDetail: {
            status: 'blocked',
            drift_status: 'stale_target',
            installed_target: '~/.local/bin/hex',
            manual_command: manualCmd,
            on_path: true,
          },
          refreshCliStatus: async () => 'blocked',
        })
      })

      for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
        await act(async () => {
          await i18n.changeLanguage(locale)
        })
        const elStale = await mountNode(<HexCliStatusCard />)
        const deltaText = elStale.querySelector('[data-hex-cli-delta]')?.textContent ?? ''
        expect(deltaText, `${locale} must not self-arrow`).not.toBe(`v${APP_VERSION} → v${APP_VERSION}`)
        expect(deltaText).toContain(`v${APP_VERSION}`)

        const copyUpdateBtn = elStale.querySelector<HTMLButtonElement>('[data-hex-cli-copy-update-btn]')
        expect(copyUpdateBtn, `${locale} enabled copy update CTA`).not.toBeNull()
        expect(copyUpdateBtn?.disabled).toBe(false)
        expect(copyUpdateBtn?.getAttribute('aria-disabled')).toBeNull()
        expect(elStale.querySelector('[data-hex-cli-update-btn]')).toBeNull()
      }

      // Clicking the enabled CTA copies manualCommand
      const elFinal = await mountNode(<HexCliStatusCard />)
      await act(async () => {
        elFinal.querySelector<HTMLButtonElement>('[data-hex-cli-copy-update-btn]')!.click()
      })
      expect(writeTextSpy).toHaveBeenCalledWith(manualCmd)

      // 3. Explicit distinct installedVersion still renders exact vX -> vY
      const elExplicit = await mountNode(
        <HexCliStatusCard modeOverride="update_available" installedVersion="4.16.0" bundledVersion="4.17.0" />,
      )
      expect(elExplicit.querySelector('[data-hex-cli-delta]')?.textContent).toBe('v4.16.0 → v4.17.0')
    } finally {
      await act(async () => {
        useAppStore.setState({ refreshCliStatus: origRefresh })
      })
    }
  })
})

// =============================================================================
// Group 7 — 4.17.0 Version Parity, 7-Locale 3,233-Key Symmetry & store.ts Cap
// =============================================================================
describe('V417 Group 7: 4.17.0 Version Parity, 7-Locale 3,233-Key Symmetry & store.ts Cap', () => {
  it('enforces 4.17.0 version parity, 7-locale 3,233-key symmetry, placeholder parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and store.ts === 4276L', async () => {
    expect(DEFAULT_APP_VERSION).toBe('4.17.0')
    expect(APP_VERSION).toBe('4.17.0')
    expect(uiPackageJson.version).toBe('4.17.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3233)

    const v417Keys = ['hexCli.staleTargetDelta', 'hexCli.copyUpdateCmd'] as const

    for (const [locale, data] of Object.entries(ALL_LOCALES)) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3233)
      expect(keys, `${locale} exact key parity`).toEqual(enKeys)
      for (const k of v417Keys) {
        const v = flat[k]
        expect(v, `${locale}.${k} present`).toBeTruthy()
        expect(extractPlaceholders(v), `${locale}.${k} placeholders`).toEqual(
          extractPlaceholders(enFlat[k]),
        )
        expect(FORBIDDEN_RE.test(v), `${locale}.${k} FORBIDDEN_RE`).toBe(false)
      }
      if ((LATIN_LOCALES as readonly string[]).includes(locale)) {
        expect(CJK_RE.test(JSON.stringify(data)), `${locale} Latin CJK leak`).toBe(false)
      }
    }

    const storeLines = (await readSrcRelative('./store.ts')).split('\n').length - 1
    expect(storeLines).toBe(4276)
  })
})
