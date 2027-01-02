// V416 UI Cure Part 2 Regression Suite:
// - Group 3 (V415 §5 + §7 · INV-V415-SEC5 & INV-V415-SEC7): Persistent Git inline error banner,
//   unborn repo Amend disable, full-width NativePromptBanner, staged secret_redaction_blocked copy.
// - Group 4 (V415 §6 · INV-V415-SEC6): .hexignore native CLI honest 7-locale guidance + SwitchBackend CTA.
// - Group 5 (V415 §9 · INV-V415-SEC9-01..06): Cross-process scroll anchor persistence with ZERO plaintext
//   privacy red line, Phase-1 data-full-text-pending guard, ResizeObserver dual observe, LRU & lifecycle.
// - Group 6 (4.17.0 Governance): 4.17.0 version parity, 7-locale 3,233-key symmetry, store.ts === 4276L.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  GitWorkingStatus,
  TimelineEntry,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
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
  formatProtocolErrorMessage,
  matchSystemRejectionMessage,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { restoreViewportBlockAnchor } from '@/lib/liveSettleScrollAnchor'
import {
  SCROLL_ANCHORS_STORAGE_KEY,
  flushPersistedScrollAnchorsNow,
  loadPersistedScrollAnchors,
  sanitizeScrollAnchorForStorage,
} from '@/lib/scrollAnchorPersistence'
import {
  clearPersistedSessionScrollAnchors,
  clearSessionScrollAnchors,
  deleteSessionScrollAnchor,
  getSessionScrollAnchor,
  getSessionScrollAnchorCount,
  recordSessionScrollAnchor,
  useStickToBottom,
} from '@/hooks/useStickToBottom'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException } from '@/transport'
import { SourceControlPanel } from '@/components/views/SourceControlPanel'
import { AppShell } from '@/components/shell/AppShell'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import { ChatMessageList } from '@/components/chat/ChatMessageList'
import { TooltipProvider } from '@/components/ui/tooltip'
import type { ReactNode } from 'react'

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
    readFileSync: (p: URL, enc: string) => string
  }
  return fsMod.readFileSync(new URL(relPath, import.meta.url), 'utf8')
}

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
  })
  return container
}

async function flushTicks(n = 3): Promise<void> {
  for (let i = 0; i < n; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

beforeEach(async () => {
  localStorage.clear()
  clearPersistedSessionScrollAnchors()
  await i18n.changeLanguage('en')
  demo = new DemoTransport()
  await useAppStore.getState().disposeTransport()
  useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  useAppStore.setState({ toasts: [] })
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
  await useAppStore.getState().disposeTransport()
  clearPersistedSessionScrollAnchors()
  localStorage.clear()
  vi.useRealTimers()
  vi.restoreAllMocks()
})

// =============================================================================
// Group 3 — V415 §5 + §7 (INV-V415-SEC5 & INV-V415-SEC7)
// =============================================================================
describe('V416 Group 3 (V415 §5 + §7): Persistent Git Error Banner, Unborn Amend Disable & Full-Width NativePromptBanner', () => {
  it('populates persistent role="alert" inline error banner on Git write failures, preserves drafts, dismisses cleanly, and disables Amend on unborn HEAD', async () => {
    const scopeId = 'ws-git-v416'
    const workspace: Extract<WorkspaceScope, { kind: 'git_repo' }> = {
      kind: 'git_repo',
      scope_id: scopeId,
      common_dir_hash: 'hash-lessons415',
      display_name: 'lessons415',
      branch: 'main',
      dirty_count: 1,
    }
    const unbornStatus: GitWorkingStatus = {
      workspace_scope_id: scopeId,
      branch: 'main',
      head_oid: null,
      upstream: null,
      ahead: 0,
      behind: 0,
      repo_state: 'clean',
      entries: [
        {
          rel_path: '.hexagon/skills/ray415/SKILL.md',
          staged: 'added',
          unstaged: null,
          untracked: false,
        },
      ],
      truncated: false,
    }
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'get_git_working_status' && req.workspace_scope_id === scopeId) {
        return { op: 'git_working_status', status: unbornStatus }
      }
      if (req.op === 'list_git_stashes' && req.workspace_scope_id === scopeId) {
        return { op: 'git_stash_list', workspace_scope_id: scopeId, stashes: [] }
      }
      if (req.op === 'get_git_commit_log' && req.workspace_scope_id === scopeId) {
        return { op: 'git_commit_log', workspace_scope_id: scopeId, commits: [], next_cursor: null, has_more: false }
      }
      return origQuery(req)
    })
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req) => {
      if (req.op === 'create_git_commit') {
        throw new ProtocolErrorException({
          code: 'secret_redaction_blocked',
          message: 'Sensitive data detected in the index. Remove it and stage the cleaned files before committing.',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      if (req.op === 'run_git_stash_op') {
        throw new ProtocolErrorException({
          code: 'secret_redaction_blocked',
          message: 'A tracked change is protected or has an unsafe file type. Nothing was stashed.',
          details: 'stash_dirty_protected_file',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origCmd(req)
    })

    const el = await mountNode(<SourceControlPanel workspace={workspace} />)
    await flushTicks()

    // Unborn repo (head_oid == null) MUST disable Amend checkbox
    const amendCb = el.querySelector<HTMLInputElement>('[data-sc-amend-checkbox]')!
    expect(amendCb.disabled).toBe(true)

    // Set commit draft & trigger commit failure (skipHooks=true so demo.command is invoked directly)
    await act(async () => {
      useAppStore.getState().setGitCommitDraftMessage(scopeId, 'Initial lessons415 commit')
    })
    await act(async () => {
      await useAppStore.getState().createGitCommit(scopeId, 'Initial lessons415 commit', false, true)
    })
    await flushTicks()

    // Persistent role="alert" banner appears with localized staged secret message & commit draft is preserved
    const banner = el.querySelector<HTMLElement>('[data-sc-error-banner]')
    expect(banner).not.toBeNull()
    expect(banner?.getAttribute('role')).toBe('alert')
    expect(banner?.getAttribute('data-sc-error-code')).toBe('secret_redaction_blocked')
    expect(banner?.textContent).toContain('Git staged area')
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.commitDraftMessage).toBe('Initial lessons415 commit')

    // Dismiss clears the banner
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-error-dismiss]')!.click()
    })
    expect(el.querySelector('[data-sc-error-banner]')).toBeNull()

    // Stash failure also populates persistent inline banner & preserves stash input draft
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-sc-stashes-toggle]')!.click()
    })
    const stashInput = el.querySelector<HTMLInputElement>('[data-sc-stash-input]')!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(stashInput, 'prism-sheets-415')
      stashInput.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => {
      stashInput.form!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    await flushTicks()
    expect(el.querySelector('[data-sc-error-banner]')?.textContent).toContain('.hexignore')
    expect(el.querySelector<HTMLInputElement>('[data-sc-stash-input]')?.value).toBe('prism-sheets-415')

    // Once head_oid becomes non-null, Amend checkbox is enabled
    await act(async () => {
      useAppStore.setState((s) => ({
        gitSearchByScope: {
          ...s.gitSearchByScope,
          [scopeId]: {
            ...s.gitSearchByScope[scopeId]!,
            gitStatus: { ...unbornStatus, head_oid: 'abc1234def' },
          },
        },
      }))
    })
    expect(el.querySelector<HTMLInputElement>('[data-sc-amend-checkbox]')?.disabled).toBe(false)
  })

  it('keeps NativePromptBanner mounted when sidecarOpen && sidecarFullWidth', async () => {
    useAppStore.setState({
      sidecarOpen: true,
      sidecarFullWidth: true,
      nativePromptPendingCount: 1,
    })
    const el = await mountNode(
      <AppShell>
        <div data-test-main-child>Main</div>
      </AppShell>,
    )
    expect(el.querySelector('[data-slot="main-workspace"]')).toBeNull()
    expect(el.querySelector('[data-slot="right-workbench-pane"] [data-slot="native-prompt-banner"]')).not.toBeNull()
  })

  it('maps staged/index secret_redaction_blocked to 7-locale staged copy while keeping generic chat secret copy intact', async () => {
    await i18n.changeLanguage('zh-CN')
    const stagedMsg = formatProtocolErrorMessage({
      code: 'secret_redaction_blocked',
      message: 'Sensitive data detected in the index. Remove it and stage the cleaned files before committing.',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(stagedMsg).toContain('暂存区')

    const privacyShieldMsg = formatProtocolErrorMessage({
      code: 'secret_redaction_blocked',
      message: '2 staged file(s) blocked by PrivacyShield. Unstage the sensitive files in a terminal before committing.',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(privacyShieldMsg).toContain('暂存区')

    const chatMsg = formatProtocolErrorMessage({
      code: 'secret_redaction_blocked',
      message: 'Secret token detected in prompt',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(chatMsg).toContain('疑似敏感密钥信息')
    expect(chatMsg).not.toContain('暂存区')
  })
})

// =============================================================================
// Group 4 — V415 §6 (INV-V415-SEC6): .hexignore Native CLI Honest Guidance
// =============================================================================
describe('V416 Group 4 (V415 §6 · INV-V415-SEC6): .hexignore Native CLI Guidance & SwitchBackend CTA', () => {
  it('matches native_hexignore_active and native_hexignore_error before switch_backend/CURRENT_PERMISSIONS_DENIED_RE across all 7 locales with 0 misleading wording', async () => {
    const codexBackend: AgentBackendStatus = {
      ...useAppStore.getState().backends[0]!,
      backend_id: 'codex',
      display_name: 'Codex CLI',
    }
    const sid = useAppStore.getState().activeSessionId!

    for (const locale of Object.keys(ALL_LOCALES)) {
      await i18n.changeLanguage(locale)

      const activeModel = parseStructuredChatError({
        code: 'policy_hard_refusal',
        message: 'The current permissions do not allow this operation.',
        details: 'native_hexignore_active:codex',
        recovery_action: { kind: 'switch_backend', session_id: sid },
        backends: [codexBackend],
      })
      expect(activeModel.category, `${locale} active category`).toBe('generic')
      expect(activeModel.title, `${locale} active title`).toContain('.hexignore')
      expect(activeModel.title, `${locale} active engine`).toContain('Codex CLI')
      expect(activeModel.reason, `${locale} active reason`).toContain('.hexignore')
      expect(activeModel.primaryAction?.kind, `${locale} active CTA`).toBe('switch_backend')
      expect(activeModel.rawCode).toBe('policy_hard_refusal')
      expect(activeModel.reason).not.toContain(i18n.t('errors.policyDeniedHint'))

      const errModel = parseStructuredChatError({
        code: 'policy_hard_refusal',
        message: 'The current permissions do not allow this operation.',
        details: 'native_hexignore_error:codex',
        recovery_action: { kind: 'none' },
        backends: [codexBackend],
      })
      expect(errModel.title, `${locale} error title`).toContain('.hexignore')
      expect(errModel.reason, `${locale} error reason`).toContain('.hexignore')
      expect(errModel.primaryAction).toBeNull()
      expect(errModel.reason).not.toContain(i18n.t('errors.policyDeniedHint'))

      // matchSystemRejectionMessage also intercepts before CURRENT_PERMISSIONS_DENIED_RE
      const sysMatch = matchSystemRejectionMessage(
        'The current permissions do not allow this operation. native_hexignore_active:codex',
      )
      expect(sysMatch?.title).toContain('.hexignore')
    }

    // Verify StructuredErrorCard renders one-click SwitchBackend CTA in zh-CN with 0 bare English leakage
    await i18n.changeLanguage('zh-CN')
    const clicked: string[] = []
    const model = parseStructuredChatError({
      code: 'policy_hard_refusal',
      message: 'The current permissions do not allow this operation.',
      details: 'native_hexignore_active:codex',
      recovery_action: { kind: 'switch_backend', session_id: sid },
      backends: [codexBackend],
    })
    const cardEl = await mountNode(
      <StructuredErrorCard model={model} onAction={(kind) => clicked.push(kind)} />,
    )
    expect(cardEl.textContent).toContain('切换至 HTTP API 引擎')
    expect(cardEl.textContent).not.toContain('只读关联仓库')
    await act(async () => {
      cardEl.querySelector<HTMLButtonElement>('[data-error-primary-action]')!.click()
    })
    expect(clicked).toEqual(['switch_backend'])
  })
})

// =============================================================================
// Group 5 — V415 §9 (INV-V415-SEC9-01..06): Cross-Process Scroll Anchor Persistence
// =============================================================================
describe('V416 Group 5 (V415 §9 · INV-V415-SEC9-01..06): Cross-Process Scroll Anchor Persistence', () => {
  it('INV-V415-SEC9-01 & 02: persists detached anchor across warm restart with ZERO textPrefix/title plaintext in localStorage and strips malicious injected fields on read', () => {
    const secretProse = 'Milk scattering Mie Rayleigh secret prose paragraph 415'
    recordSessionScrollAnchor(
      'sess-lecture-415',
      {
        isAtBottom: false,
        scrollTop: 1120,
        topIndex: null,
        topSeq: 2,
        topSeqOffsetPx: -940,
        hasNewContent: true,
        blockAnchor: {
          seq: 2,
          turnId: 'turn-lec-1',
          blockIndex: 14,
          tagName: 'p',
          textPrefix: secretProse,
          offsetTopPx: 18,
        },
      },
      { immediate: true },
    )

    const rawStored = localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)
    expect(rawStored).not.toBeNull()
    expect(rawStored).not.toContain('textPrefix')
    expect(rawStored).not.toContain('hasNewContent')
    expect(rawStored).not.toContain('Milk scattering')
    expect(rawStored).not.toContain('secret prose')

    // Simulate warm restart: disposeTransport clears ONLY memory, NOT localStorage
    clearSessionScrollAnchors()
    const restored = getSessionScrollAnchor('sess-lecture-415')
    expect(restored).not.toBeNull()
    expect(restored?.isAtBottom).toBe(false)
    expect(restored?.scrollTop).toBe(1120)
    expect(restored?.topSeq).toBe(2)
    expect(restored?.blockAnchor).toEqual({
      seq: 2,
      turnId: 'turn-lec-1',
      blockIndex: 14,
      tagName: 'p',
      textPrefix: '',
      offsetTopPx: 18,
    })

    // Malicious injected textPrefix / disallowed tagName / unknown fields are stripped/rejected on read
    localStorage.setItem(
      SCROLL_ANCHORS_STORAGE_KEY,
      JSON.stringify({
        v: 1,
        entries: [
          [
            'sess-injected',
            {
              isAtBottom: false,
              scrollTop: 500,
              topIndex: null,
              topSeq: 3,
              topSeqOffsetPx: -120,
              hasNewContent: true,
              title: 'Private Chat Title',
              blockAnchor: {
                seq: 3,
                turnId: 'turn-bad',
                blockIndex: 4,
                tagName: 'script',
                textPrefix: 'LEAKED_SECRET',
                offsetTopPx: 10,
              },
            },
          ],
        ],
      }),
    )
    const loaded = loadPersistedScrollAnchors()
    const injected = loaded.get('sess-injected')
    expect(injected?.scrollTop).toBe(500)
    expect(injected?.blockAnchor).toBeUndefined()
    expect(JSON.stringify(injected)).not.toContain('LEAKED_SECRET')
    expect(JSON.stringify(injected)).not.toContain('Private Chat Title')
    expect(sanitizeScrollAnchorForStorage({ isAtBottom: false, scrollTop: -10 })).toBeNull()
  })

  it('INV-V415-SEC9-01 (flush signals): debounced scroll flushes immediately on hex://flush-drafts and pagehide before 250ms', () => {
    vi.useFakeTimers()
    recordSessionScrollAnchor('sess-fast-quit', { isAtBottom: false, scrollTop: 1180, topSeq: 5 })
    // Not yet written before 250ms debounce
    expect(localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)).toBeNull()

    window.dispatchEvent(new Event('hex://flush-drafts'))
    const raw = localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)
    expect(raw).not.toBeNull()
    expect(raw).toContain('sess-fast-quit')
    expect(raw).toContain('1180')

    recordSessionScrollAnchor('sess-pagehide', { isAtBottom: false, scrollTop: 640, topSeq: 2 })
    window.dispatchEvent(new Event('pagehide'))
    expect(localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)).toContain('sess-pagehide')
    vi.useRealTimers()
  })

  it('INV-V415-SEC9-03: restoreViewportBlockAnchor returns targetFound:false when blockIndex >= blocks.length or data-full-text-pending="true", and ChatMessageList marks unhydrated long entries', async () => {
    const scroller = document.createElement('div')
    Object.defineProperty(scroller, 'getBoundingClientRect', {
      value: () => ({ top: 0, bottom: 600, height: 600, left: 0, right: 800, width: 800 }),
    })
    const wrapper = document.createElement('div')
    wrapper.setAttribute('data-row-seq', '2')
    wrapper.setAttribute('data-full-text-pending', 'true')
    const article = document.createElement('article')
    article.setAttribute('data-entry-seq', '2')
    article.setAttribute('data-entry-kind', 'assistant_message')
    article.setAttribute('data-turn-id', 'turn-long')
    const body = document.createElement('div')
    body.className = 'msg-body'
    for (let i = 0; i < 3; i += 1) {
      const p = document.createElement('p')
      p.textContent = `Paragraph ${i}`
      body.appendChild(p)
    }
    article.appendChild(body)
    wrapper.appendChild(article)
    scroller.appendChild(wrapper)

    // 1. data-full-text-pending="true" -> targetFound: false even for in-bounds blockIndex
    const pendingRes = restoreViewportBlockAnchor(scroller, {
      seq: 2,
      turnId: 'turn-long',
      blockIndex: 1,
      tagName: 'p',
      textPrefix: '',
      offsetTopPx: 0,
    })
    expect(pendingRes.targetFound).toBe(false)

    // 2. Remove pending flag, but blockIndex >= blocks.length -> targetFound: false (NO premature clamping!)
    wrapper.removeAttribute('data-full-text-pending')
    const oobRes = restoreViewportBlockAnchor(scroller, {
      seq: 2,
      turnId: 'turn-long',
      blockIndex: 10,
      tagName: 'p',
      textPrefix: '',
      offsetTopPx: 0,
    })
    expect(oobRes.targetFound).toBe(false)

    // 3. ChatMessageList stamps data-full-text-pending="true" on unhydrated long assistant entry
    const sid = useAppStore.getState().activeSessionId!
    const pendingEntry: TimelineEntry = {
      seq: 2,
      session_id: sid,
      timestamp_ms: 2000,
      kind: {
        kind: 'assistant_message',
        turn_id: 'turn-long',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'codex',
        model_id: 'gpt-5',
        text: 'Prefix 32 KiB...',
        full_text_bytes: 65536,
        full_text_sha256: 'a'.repeat(64),
        tool_receipts: [],
      },
    }
    const listEl = await mountNode(
      <ChatMessageList
        sessionId={sid}
        entries={[pendingEntry]}
        isGroupChat={false}
        bots={useAppStore.getState().bots}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => id}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        highlightedSeq={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
        onOpenFile={() => {}}
        onResolveApproval={async () => {}}
      />,
    )
    expect(listEl.querySelector('[data-row-seq="2"]')?.getAttribute('data-full-text-pending')).toBe('true')
  })

  it('INV-V415-SEC9-03/04/05: ResizeObserver dual-observes el and contentNode (keeping pinned bottom on clientHeight shrink) and defers 3000ms timer until leaving parked', async () => {
    const observedElements: Element[] = []
    let roCallback: ResizeObserverCallback | null = null
    class MockResizeObserver {
      constructor(cb: ResizeObserverCallback) {
        roCallback = cb
      }
      observe(target: Element) {
        observedElements.push(target)
      }
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal('ResizeObserver', MockResizeObserver)

    let scrollHeightVal = 500
    let clientHeightVal = 600
    let scrollTopVal = 0

    recordSessionScrollAnchor(
      'sess-parked-test',
      { isAtBottom: false, scrollTop: 1120, topSeq: null },
      { immediate: true },
    )
    clearSessionScrollAnchors()

    function Harness({ resetKey, tick, suppress }: { resetKey: string; tick: number; suppress?: boolean }) {
      const { scrollRef } = useStickToBottom([tick], 48, resetKey, suppress)
      return (
        <div data-test-scroller ref={scrollRef}>
          <div
            data-test-content
            ref={(contentEl) => {
              const node = contentEl?.parentElement
              if (!node) return
              Object.defineProperty(node, 'scrollHeight', { configurable: true, get: () => scrollHeightVal })
              Object.defineProperty(node, 'clientHeight', { configurable: true, get: () => clientHeightVal })
              Object.defineProperty(node, 'scrollTop', {
                configurable: true,
                get: () => scrollTopVal,
                set: (v: number) => {
                  const max = Math.max(0, scrollHeightVal - clientHeightVal)
                  scrollTopVal = Math.max(0, Math.min(v, max))
                },
              })
            }}
          >
            Content
          </div>
        </div>
      )
    }

    vi.useFakeTimers()
    const el = await mountNode(<Harness resetKey="sess-parked-test" tick={0} />)
    const scrollerEl = el.querySelector('[data-test-scroller]')!
    const contentEl = el.querySelector('[data-test-content]')!
    // ResizeObserver observes BOTH scroller el AND contentNode
    expect(observedElements).toContain(scrollerEl)
    expect(observedElements).toContain(contentEl)

    // Advance 4000ms while still parked (scrollHeight <= clientHeight): 3000ms timer must NOT have expired!
    await act(async () => {
      vi.advanceTimersByTime(4000)
    })
    // Now cold content hydrates -> scrollHeight grows to 3000px and ResizeObserver fires
    scrollHeightVal = 3000
    await act(async () => {
      roCallback?.([], {} as ResizeObserver)
    })
    expect(Math.abs(scrollTopVal - 1120)).toBeLessThanOrEqual(2)

    // INV-V415-SEC9-05: At-bottom session stays pinned when ComposerQueueBar shrinks clientHeight
    recordSessionScrollAnchor('sess-pinned', { isAtBottom: true, scrollTop: 2400 }, { immediate: true })
    scrollHeightVal = 3000
    clientHeightVal = 600
    scrollTopVal = 2400
    await mountNode(<Harness resetKey="sess-pinned" tick={1} />)
    expect(scrollTopVal).toBe(2400)
    // Shrink clientHeight by 80px (ComposerQueueBar appears) -> scrollHeight unchanged, ResizeObserver fires
    clientHeightVal = 520
    await act(async () => {
      roCallback?.([], {} as ResizeObserver)
    })
    expect(scrollTopVal).toBe(2480)

    // INV-V415-SEC9-04: suppressAutoBottom (search hit.seq > 0) does NOT snap back to saved anchor or bottom
    scrollTopVal = 400
    await mountNode(<Harness resetKey="sess-lecture-415" tick={2} suppress />)
    expect(scrollTopVal).toBe(400)
    vi.useRealTimers()
  })

  it('INV-V415-SEC9-06: enforces 64-slot LRU across 70 writes, evicts on deleteSession, and preserves localStorage across disposeTransport', async () => {
    for (let i = 1; i <= 70; i += 1) {
      recordSessionScrollAnchor(`sess-lru-${i}`, { isAtBottom: false, scrollTop: i * 10 })
    }
    flushPersistedScrollAnchorsNow()
    expect(getSessionScrollAnchorCount()).toBe(64)
    expect(getSessionScrollAnchor('sess-lru-1')).toBeNull()
    expect(getSessionScrollAnchor('sess-lru-6')).toBeNull()
    expect(getSessionScrollAnchor('sess-lru-7')?.scrollTop).toBe(70)
    expect(getSessionScrollAnchor('sess-lru-70')?.scrollTop).toBe(700)

    // Verify localStorage also holds strictly 64 slots
    const parsed = JSON.parse(localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)!) as {
      v: number
      entries: Array<[string, unknown]>
    }
    expect(parsed.v).toBe(1)
    expect(parsed.entries).toHaveLength(64)

    // disposeTransport clears in-memory Map but preserves localStorage for warm restart
    await useAppStore.getState().disposeTransport()
    expect(localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)).not.toBeNull()
    expect(getSessionScrollAnchor('sess-lru-70')?.scrollTop).toBe(700)

    // deleteSessionScrollAnchor evicts from both memory and localStorage
    deleteSessionScrollAnchor('sess-lru-70')
    expect(getSessionScrollAnchor('sess-lru-70')).toBeNull()
    expect(localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)).not.toContain('sess-lru-70')

    // deleteSession in store also evicts anchor
    useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
    const targetSid = useAppStore.getState().sessions[0]!.session_id
    recordSessionScrollAnchor(targetSid, { isAtBottom: false, scrollTop: 888 }, { immediate: true })
    expect(localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)).toContain(targetSid)
    const deleted = await useAppStore.getState().deleteSession(targetSid)
    expect(deleted).toBe(true)
    expect(getSessionScrollAnchor(targetSid)).toBeNull()
    expect(localStorage.getItem(SCROLL_ANCHORS_STORAGE_KEY)).not.toContain(targetSid)
  })
})

// =============================================================================
// Group 6 — 4.17.0 Version Parity, 7-Locale 3,233-Key Symmetry & store.ts Cap
// =============================================================================
describe('V416 Group 6: 4.18.0 Version Parity, 7-Locale 3,234-Key Symmetry & store.ts Cap', () => {
  it('enforces 4.18.0 version parity, 7-locale 3,234-key symmetry, placeholder parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and store.ts === 4276L', async () => {
    expect(DEFAULT_APP_VERSION).toBe('4.18.0')
    expect(APP_VERSION).toBe('4.18.0')
    expect(uiPackageJson.version).toBe('4.18.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3234)

    const v416Keys = [
      'chat.structuredErrors.nativeHexignoreActiveTitle',
      'chat.structuredErrors.nativeHexignoreActiveDesc',
      'chat.structuredErrors.actionSwitchToApiEngine',
      'chat.structuredErrors.nativeHexignoreErrorTitle',
      'chat.structuredErrors.nativeHexignoreErrorDesc',
      'errors.secretRedactionStagedBlocked',
      'git.scAmendUnbornDisabled',
    ] as const

    for (const [locale, data] of Object.entries(ALL_LOCALES)) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3234)
      expect(keys, `${locale} exact key parity`).toEqual(enKeys)
      for (const k of v416Keys) {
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
