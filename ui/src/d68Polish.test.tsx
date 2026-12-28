// D68-UI Demo v3.7.4 Polish Regression Suite (INV-D68-01 ~ INV-D68-04):
// 1. Locked IPC `hex_read_local_preview_file` & error code propagation (`TauriTransport` + `DemoTransport`)
// 2. 4-way Markdown link routing (`#anchor`, `https://`, workspace-internal + `#L`, out-of-workspace preview, security blocks)
// 3. Canonical quote-reply author `'User'` on wire + localized `t('common.you')` in `ChatMessageItem` & `QuickReplyBar`
// 4. No-selection fallback excerpt folds `[label](file:///...)` -> `label`
// 5. `BARE_ENUM_RE` / `formatProtocolError` covers `SecretRedactionBlocked`, `Unsupported`, `InvalidFrame`, `MaxBotHopsReached`
// 6. `StructuredErrorCard` wrapper carries `relative z-10`
// 7. macOS top-bar `data-tauri-drag-region` audit: zero interactive controls carry `data-tauri-drag-region`
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { CanonicalSessionSnapshot, TimelineEntry } from '@hexagon/protocol-ts'
import { MarkdownBody } from '@/components/MarkdownBody'
import { ChatMessageItem, LiveTurnMessageItem } from '@/components/chat/ChatMessageItem'
import { QuickReplyBar } from '@/components/chat/ChatComposerExtras'
import { ChatView } from '@/components/views/ChatView'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { AppShell } from '@/components/shell/AppShell'
import { TooltipProvider } from '@/components/ui/tooltip'
import {
  formatProtocolErrorMessage,
  isStructuredSystemNoticeError,
  parseStructuredChatError,
} from '@/lib/formatProtocolError'
import { DemoTransport } from '@/transport/demoTransport'
import { TauriTransport, type TauriBridge } from '@/transport/tauriTransport'
import {
  normalizeProtocolError,
  ProtocolErrorException,
  type LocalPreviewFileResult,
} from '@/transport/client'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

function makeUserEntry(
  sessionId: string,
  seq: number,
  text: string,
  replyTo?: { target_session_id: string; target_seq: number; author_display: string; excerpt: string } | null,
): TimelineEntry {
  return {
    session_id: sessionId,
    seq,
    timestamp_ms: 1765700000000 + seq * 60_000,
    kind: {
      kind: 'user_message',
      text,
      mentions: [],
      attachments: [],
      reply_to: replyTo ?? null,
    },
  }
}

function makeAssistantEntry(
  sessionId: string,
  seq: number,
  turnId: string,
  botId: string,
  text: string,
): TimelineEntry {
  return {
    session_id: sessionId,
    seq,
    timestamp_ms: 1765700000000 + seq * 60_000,
    kind: {
      kind: 'assistant_message',
      turn_id: turnId,
      bot_id: botId,
      backend_id: 'agy',
      model_id: 'gemini-4-neon',
      attempt_epoch: 1,
      text,
      reasoning_summary: null,
      tool_receipts: [],
      routing_rationale: null,
    },
  }
}

async function setupDemoStore(lang: 'en' | 'zh-CN' = 'zh-CN') {
  await i18n.changeLanguage(lang)
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  const sid = useAppStore.getState().activeSessionId ?? useAppStore.getState().sessions[0]!.session_id
  useAppStore.setState({ activeSessionId: sid, toasts: [], sidecarOpen: false })
  return sid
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
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

async function flushMicrotasks(rounds = 6) {
  await act(async () => {
    for (let i = 0; i < rounds; i += 1) {
      await Promise.resolve()
    }
  })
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
  vi.restoreAllMocks()
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    liveTurns: {},
    queuedMessagesBySession: {},
    sessionErrors: {},
    replyToBySession: {},
    artifacts: [],
    activeArtifactId: null,
    ideOpenTabs: [],
    ideActivePath: null,
    workbenchTabs: [{ id: 'tab-launcher', kind: 'launcher' }],
    activeWorkbenchTabId: 'tab-launcher',
    sidecarOpen: false,
    activeView: 'chat',
  })
})

describe('D68-1: Locked IPC hex_read_local_preview_file & error code propagation', () => {
  it('invokes hex_read_local_preview_file with { path } and preserves backend error codes', async () => {
    const invokeCalls: Array<{ cmd: string; args?: Record<string, unknown> }> = []
    let mode: 'ok' | 'not_found' | 'secret' | 'validation' | 'unauthorized' = 'ok'

    const bridge: TauriBridge = {
      invoke: (async (cmd: string, args?: Record<string, unknown>) => {
        invokeCalls.push({ cmd, args })
        if (cmd === 'hex_read_local_preview_file') {
          if (mode === 'ok') {
            return {
              file_name: 'implementation_plan.md',
              display_path: '/Users/demo/implementation_plan.md',
              content_utf8: '# Plan\nReady.',
              byte_len: 13,
            }
          }
          if (mode === 'not_found') {
            throw { code: 'not_found', message: 'Local file not found' }
          }
          if (mode === 'secret') {
            throw {
              code: 'secret_redaction_blocked',
              message: 'Blocked secret',
              retryable: false,
              recovery_action: { kind: 'none' },
            }
          }
          if (mode === 'validation') {
            throw JSON.stringify({ code: 'validation_failed', message: 'Disallowed extension' })
          }
          throw { code: 'unauthorized', message: 'Unauthorized page' }
        }
        return undefined
      }) as TauriBridge['invoke'],
      listen: vi.fn(async () => () => {}),
    }

    const transport = new TauriTransport(bridge)
    const okRes = await transport.readLocalPreviewFile('file:///Users/demo/implementation_plan.md')
    expect(okRes).toEqual({
      file_name: 'implementation_plan.md',
      display_path: '/Users/demo/implementation_plan.md',
      content_utf8: '# Plan\nReady.',
      byte_len: 13,
    })
    expect(invokeCalls[0]).toEqual({
      cmd: 'hex_read_local_preview_file',
      args: { path: 'file:///Users/demo/implementation_plan.md' },
    })

    for (const [nextMode, expectedCode] of [
      ['not_found', 'not_found'],
      ['secret', 'secret_redaction_blocked'],
      ['validation', 'validation_failed'],
      ['unauthorized', 'unauthorized'],
    ] as const) {
      mode = nextMode
      await expect(transport.readLocalPreviewFile('file:///Users/demo/test.md')).rejects.toMatchObject({
        name: 'ProtocolErrorException',
        code: expectedCode,
      })
    }

    await transport.dispose()
  })

  it('P2: normalizeProtocolError rejects unknown non-protocol codes to internal and unwraps Error(json)', () => {
    const unknownCode = normalizeProtocolError({ code: 'ENOENT', message: 'nope' })
    expect(unknownCode).toMatchObject({
      code: 'internal',
      message: 'nope',
    })

    const wrapped = normalizeProtocolError(
      new Error('{"code":"not_found","message":"Local file not found"}'),
    )
    expect(wrapped).toMatchObject({
      code: 'not_found',
      message: 'Local file not found',
    })

    const wrappedUnknown = normalizeProtocolError(
      new Error('{"code":"ENOENT","message":"nope"}'),
    )
    expect(wrappedUnknown.code).toBe('internal')
  })
})

describe('D68-2: 4-way Markdown link routing + out-of-workspace preview + security guards', () => {
  it('routes https:// to client.openExternalHttps and handles rejections gracefully', async () => {
    await setupDemoStore('en')
    const spy = vi.spyOn(demo, 'openExternalHttps')
    const el = await mountNode(
      <MarkdownBody>{'Check [Hexagon Docs](https://docs.example.com/guide?ref=1)'}</MarkdownBody>,
    )
    const link = el.querySelector<HTMLAnchorElement>('a')!
    expect(link.getAttribute('href')).toBe('https://docs.example.com/guide?ref=1')

    await act(async () => {
      link.click()
    })
    await flushMicrotasks()
    expect(spy).toHaveBeenCalledWith('https://docs.example.com/guide?ref=1')

    spy.mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'backend_unavailable',
        message: 'Failed to launch browser',
        retryable: true,
        recovery_action: { kind: 'retry' },
      }),
    )
    await act(async () => {
      link.click()
    })
    await flushMicrotasks()
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err' && t.text === i18n.t('chat.externalLinkOpenFailed'))).toBe(true)
  })

  it('routes workspace-internal relative paths & file:// (with #L12 / #L12-L34) to onOpenFile and rejects prefix collision & .. traversal', async () => {
    await setupDemoStore('en')
    const onOpenFile = vi.fn()
    const onOpenLocalPreviewFile = vi.fn()

    const md = [
      '- [rel-single](src/app.ts#L12)',
      '- [rel-range](./src/utils.ts#L12-L34)',
      '- [abs-in-ws](file:///repo/src/main.rs#L42-L55)',
      '- [abs-localhost](file://localhost/repo/docs/guide.md#L7)',
      '- [prefix-collision](file:///repo-evil/a.ts#L3)',
      '- [rel-traversal](../outside/secret.txt)',
      '- [abs-traversal](file:///repo/../outside/secret.txt)',
    ].join('\n')

    const el = await mountNode(
      <MarkdownBody
        workspaceRootPath="/repo"
        onOpenFile={onOpenFile}
        onOpenLocalPreviewFile={onOpenLocalPreviewFile}
      >
        {md}
      </MarkdownBody>,
    )

    const links = Array.from(el.querySelectorAll<HTMLAnchorElement>('a'))
    const blockedPills = Array.from(el.querySelectorAll<HTMLButtonElement>('[data-out-of-workspace-link]'))
    expect(links).toHaveLength(6)
    expect(blockedPills).toHaveLength(1)
    expect(blockedPills[0].getAttribute('data-out-of-workspace-link')).toBe('/repo-evil/a.ts')

    for (const link of links) {
      await act(async () => {
        link.click()
      })
    }
    for (const pill of blockedPills) {
      await act(async () => {
        pill.click()
      })
    }
    await flushMicrotasks()

    expect(onOpenFile).toHaveBeenCalledTimes(4)
    expect(onOpenFile).toHaveBeenNthCalledWith(1, 'src/app.ts', 12)
    expect(onOpenFile).toHaveBeenNthCalledWith(2, 'src/utils.ts', 12)
    expect(onOpenFile).toHaveBeenNthCalledWith(3, 'src/main.rs', 42)
    expect(onOpenFile).toHaveBeenNthCalledWith(4, 'docs/guide.md', 7)

    // INV-V45-05: `/repo-evil/a.ts` MUST NOT match `/repo` and MUST NOT read disk; blocked pill emits toast only.
    expect(onOpenLocalPreviewFile).not.toHaveBeenCalled()

    // Out-of-workspace & traversal links emit blocked toast with copy action
    expect(
      useAppStore
        .getState()
        .toasts.some((t) => t.tone === 'err' && t.code === 'validation_failed'),
    ).toBe(true)
  })

  it('scrolls pure #anchor links safely via getElementById without querySelector injection', async () => {
    await setupDemoStore('en')
    const anchorTarget = document.createElement('section')
    anchorTarget.id = 'phase 1'
    const scrollIntoView = vi.fn()
    anchorTarget.scrollIntoView = scrollIntoView
    document.body.appendChild(anchorTarget)

    const el = await mountNode(
      <MarkdownBody>{'Jump to [Phase 1](#phase%201) or [Bad](#%E0%A4%A)'}</MarkdownBody>,
    )
    const [goodLink, badLink] = Array.from(el.querySelectorAll<HTMLAnchorElement>('a'))
    await act(async () => {
      goodLink.click()
      badLink.click()
    })

    expect(scrollIntoView).toHaveBeenCalledTimes(1)
    expect(scrollIntoView).toHaveBeenCalledWith({ behavior: 'smooth', block: 'start' })
  })

  it('opens authorized linked-root .md in Artifact Preview and .txt in Virtual IDE Preview, blocks unlinked paths, and handles not_found & policy-blocked with copy action', async () => {
    await setupDemoStore('zh-CN')
    useAppStore.setState({
      boundWorkspaces: [
        { kind: 'directory', scope_id: 'ws-primary', dir_hash: 'a'.repeat(64), display_name: '/repo' },
      ],
      workspaceSets: [
        {
          set_id: 'set-d68',
          display_name: 'D68 Set',
          primary_scope_id: 'ws-primary',
          linked_roots: [
            { alias: 'demo-root', workspace_scope_id: 'ws-demo', display_name: '/Users/demo', read_only: true },
          ],
          updated_at_ms: 1,
        },
      ],
    })
    const writeText = vi.fn(async () => {})
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    })

    const md = [
      '- [plan](file:///Users/demo/.gemini/antigravity/implementation_plan.md)',
      '- [notes](file:///Users/demo/notes/summary.txt)',
      '- [missing](file:///Users/demo/notes/deleted.md)',
      '- [secret](file:///Users/demo/.ssh/id_rsa)',
      '- [badext](file:///Users/demo/run.sh)',
    ].join('\n')

    const el = await mountNode(<MarkdownBody workspaceRootPath="/repo">{md}</MarkdownBody>)
    const [planLink, txtLink, missingLink, secretLink, badExtLink] = Array.from(
      el.querySelectorAll<HTMLAnchorElement>('a'),
    )

    // 1. Out-of-workspace .md -> openArtifactPreview + right workbench auto-opens
    await act(async () => {
      planLink.click()
    })
    await flushMicrotasks()
    const stateAfterMd = useAppStore.getState()
    expect(stateAfterMd.sidecarOpen).toBe(true)
    const activeArt = stateAfterMd.artifacts.find((a) => a.id === stateAfterMd.activeArtifactId)
    expect(activeArt?.title).toBe('implementation_plan.md')
    expect(activeArt?.kind).toBe('markdown')
    expect(activeArt?.content).toContain('# Implementation Plan')

    // 2. Out-of-workspace .txt -> openVirtualPreviewFile under attached/local-preview/ + right workbench auto-opens
    useAppStore.setState({ sidecarOpen: false })
    await act(async () => {
      txtLink.click()
    })
    await flushMicrotasks()
    const stateAfterTxt = useAppStore.getState()
    expect(stateAfterTxt.sidecarOpen).toBe(true)
    expect(stateAfterTxt.ideActivePath).toBe('attached/local-preview/Users/demo/notes/summary.txt')
    expect(stateAfterTxt.ideActivePath?.startsWith('attached/local-preview/')).toBe(true)
    expect(stateAfterTxt.ideContentByPath['attached/local-preview/Users/demo/notes/summary.txt']).toContain(
      'Demo local text preview fixture',
    )

    // 3. not_found -> localized Toast ("文件不存在或已被清理。")
    useAppStore.setState({ toasts: [] })
    await act(async () => {
      missingLink.click()
    })
    await flushMicrotasks()
    expect(
      useAppStore
        .getState()
        .toasts.some((t) => t.tone === 'err' && t.code === 'not_found' && t.text === '文件不存在或已被清理。'),
    ).toBe(true)

    // 4. secret_redaction_blocked -> localized security Toast + copy cleaned path action
    useAppStore.setState({ toasts: [] })
    await act(async () => {
      secretLink.click()
    })
    await flushMicrotasks()
    const secretToast = useAppStore
      .getState()
      .toasts.find((t) => t.tone === 'err' && t.code === 'secret_redaction_blocked')
    expect(secretToast?.text).toBe('受安全策略限制，无法预览该本地文件。')
    expect(secretToast?.action?.label).toBe('复制路径')
    await act(async () => {
      await secretToast?.action?.run()
    })
    expect(writeText).toHaveBeenCalledWith('/Users/demo/.ssh/id_rsa')

    // 5. validation_failed (disallowed extension) -> localized security Toast + copy path
    useAppStore.setState({ toasts: [] })
    await act(async () => {
      badExtLink.click()
    })
    await flushMicrotasks()
    const valToast = useAppStore
      .getState()
      .toasts.find((t) => t.tone === 'err' && t.code === 'validation_failed')
    expect(valToast?.text).toBe('受安全策略限制，无法预览该本地文件。')
    expect(valToast?.action?.label).toBe('复制路径')

    // 6. unauthorized -> localized security Toast + copy path
    useAppStore.setState({ toasts: [] })
    vi.spyOn(demo, 'readLocalPreviewFile').mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'unauthorized',
        message: 'Page mismatch',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    await act(async () => {
      planLink.click()
    })
    await flushMicrotasks()
    const unauthToast = useAppStore
      .getState()
      .toasts.find((t) => t.tone === 'err' && t.code === 'unauthorized')
    expect(unauthToast?.text).toBe('受安全策略限制，无法预览该本地文件。')
    expect(unauthToast?.action?.label).toBe('复制路径')
  })

  it('P1 & P2: reuses deterministic artifact tab id on repeated clicks and ignores stale out-of-order local preview completions', async () => {
    await setupDemoStore('en')
    useAppStore.setState({
      boundWorkspaces: [
        { kind: 'directory', scope_id: 'ws-primary', dir_hash: 'a'.repeat(64), display_name: '/repo' },
      ],
      workspaceSets: [
        {
          set_id: 'set-d68-p1',
          display_name: 'D68 Set',
          primary_scope_id: 'ws-primary',
          linked_roots: [
            { alias: 'demo-root', workspace_scope_id: 'ws-demo', display_name: '/Users/demo', read_only: true },
          ],
          updated_at_ms: 1,
        },
      ],
    })
    const md = [
      '- [plan](file:///Users/demo/.gemini/antigravity/implementation_plan.md)',
      '- [spec](file:///Users/demo/notes/spec.markdown)',
    ].join('\n')
    const el = await mountNode(<MarkdownBody workspaceRootPath="/repo">{md}</MarkdownBody>)
    const [planLink, specLink] = Array.from(el.querySelectorAll<HTMLAnchorElement>('a'))

    // P1: clicking same .md link twice refreshes 1 tab (artifacts.length === 1, revision === 2)
    await act(async () => {
      planLink.click()
    })
    await flushMicrotasks()
    await act(async () => {
      planLink.click()
    })
    await flushMicrotasks()
    const afterRepeat = useAppStore.getState()
    expect(afterRepeat.artifacts).toHaveLength(1)
    expect(afterRepeat.artifacts[0]?.id).toBe(
      'local-preview:/Users/demo/.gemini/antigravity/implementation_plan.md',
    )
    expect(afterRepeat.artifacts[0]?.revision).toBe(2)

    // P2: slower click A resolving after newer click B must NOT overwrite click B's preview
    let resolveA!: (v: LocalPreviewFileResult) => void
    let resolveB!: (v: LocalPreviewFileResult) => void
    const spy = vi.spyOn(demo, 'readLocalPreviewFile')
    spy
      .mockImplementationOnce(
        () =>
          new Promise<LocalPreviewFileResult>((r) => {
            resolveA = r
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<LocalPreviewFileResult>((r) => {
            resolveB = r
          }),
      )

    await act(async () => {
      planLink.click()
    })
    await act(async () => {
      specLink.click()
    })

    resolveB({
      file_name: 'spec.markdown',
      display_path: '/Users/demo/notes/spec.markdown',
      content_utf8: '# Spec B',
      byte_len: 8,
    })
    await flushMicrotasks()
    expect(useAppStore.getState().activeArtifactId).toBe(
      'local-preview:/Users/demo/notes/spec.markdown',
    )

    resolveA({
      file_name: 'implementation_plan.md',
      display_path: '/Users/demo/.gemini/antigravity/implementation_plan.md',
      content_utf8: '# Stale A',
      byte_len: 9,
    })
    await flushMicrotasks()
    const afterStale = useAppStore.getState()
    expect(afterStale.activeArtifactId).toBe('local-preview:/Users/demo/notes/spec.markdown')
    expect(
      afterStale.artifacts.find(
        (a) => a.id === 'local-preview:/Users/demo/.gemini/antigravity/implementation_plan.md',
      )?.content,
    ).not.toBe('# Stale A')
  })

  it('P4: copy-path toast waits for writeText resolution, suppresses on rejection, and root-dir link emits blocked toast', async () => {
    await setupDemoStore('en')
    const onOpenFile = vi.fn()

    // Root directory link (`file:///repo` when workspaceRootPath="/repo") must NOT silently no-op
    const el = await mountNode(
      <MarkdownBody workspaceRootPath="/repo" onOpenFile={onOpenFile}>
        {'[root](file:///repo) [secret](file:///Users/demo/.ssh/id_rsa)'}
      </MarkdownBody>,
    )
    const [rootLink] = Array.from(el.querySelectorAll<HTMLAnchorElement>('a'))
    const secretPill = el.querySelector<HTMLButtonElement>('[data-out-of-workspace-link="/Users/demo/.ssh/id_rsa"]')!
    expect(secretPill).not.toBeNull()
    await act(async () => {
      rootLink.click()
    })
    await flushMicrotasks()
    expect(onOpenFile).not.toHaveBeenCalled()
    expect(
      useAppStore
        .getState()
        .toasts.some((t) => t.tone === 'err' && t.code === 'validation_failed'),
    ).toBe(true)

    // Copy action: when writeText rejects, MUST NOT push "File path copied." toast
    useAppStore.setState({ toasts: [] })
    const rejectWrite = vi.fn(async () => {
      throw new Error('clipboard denied')
    })
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: rejectWrite },
      configurable: true,
    })
    await act(async () => {
      secretPill.click()
    })
    await flushMicrotasks()
    const blockedToast1 = useAppStore
      .getState()
      .toasts.find((t) => t.tone === 'err' && t.code === 'validation_failed')!
    await act(async () => {
      await blockedToast1.action?.run()
    })
    await flushMicrotasks()
    expect(rejectWrite).toHaveBeenCalledWith('/Users/demo/.ssh/id_rsa')
    expect(
      useAppStore.getState().toasts.some((t) => t.text === i18n.t('chat.localPreviewPathCopied')),
    ).toBe(false)

    // Copy action: waits for writeText resolution before pushing "File path copied." toast
    let resolveCopy!: () => void
    const deferredWrite = vi.fn(
      () =>
        new Promise<void>((r) => {
          resolveCopy = r
        }),
    )
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: deferredWrite },
      configurable: true,
    })
    let copyPromise: unknown
    await act(async () => {
      copyPromise = blockedToast1.action?.run()
    })
    expect(
      useAppStore.getState().toasts.some((t) => t.text === i18n.t('chat.localPreviewPathCopied')),
    ).toBe(false)
    await act(async () => {
      resolveCopy()
      await Promise.resolve(copyPromise)
    })
    await flushMicrotasks()
    expect(
      useAppStore.getState().toasts.some((t) => t.text === i18n.t('chat.localPreviewPathCopied')),
    ).toBe(true)
  })

  it('B1: namespaces external non-Markdown preview under attached/local-preview/ without colliding with workspace file of same basename and renders IdeEditorPane read-only', async () => {
    await setupDemoStore('en')
    const existingWorkspaceContent = 'Workspace authoritative summary.txt'
    const existingWorkspaceSha = 'a'.repeat(64)
    await act(async () => {
      useAppStore.setState((s) => ({
        boundWorkspaces: [
          { kind: 'directory', scope_id: 'ws-primary', dir_hash: 'a'.repeat(64), display_name: '/repo' },
        ],
        workspaceSets: [
          {
            set_id: 'set-d68-b1',
            display_name: 'D68 Set',
            primary_scope_id: 'ws-primary',
            linked_roots: [
              { alias: 'demo-root', workspace_scope_id: 'ws-demo', display_name: '/Users/demo', read_only: true },
            ],
            updated_at_ms: 1,
          },
        ],
        ideOpenTabs: ['summary.txt'],
        ideActivePath: 'summary.txt',
        ideContentByPath: { ...s.ideContentByPath, 'summary.txt': existingWorkspaceContent },
        ideShaByPath: { ...s.ideShaByPath, 'summary.txt': existingWorkspaceSha },
      }))
    })

    const el = await mountNode(
      <MarkdownBody workspaceRootPath="/repo">
        {'External [summary](file:///Users/demo/notes/summary.txt)'}
      </MarkdownBody>,
    )
    const link = el.querySelector<HTMLAnchorElement>('a')!
    await act(async () => {
      link.click()
    })
    await flushMicrotasks()

    const after = useAppStore.getState()
    expect(after.ideActivePath).toBe('attached/local-preview/Users/demo/notes/summary.txt')
    expect(after.ideContentByPath['summary.txt']).toBe(existingWorkspaceContent)
    expect(after.ideShaByPath['summary.txt']).toBe(existingWorkspaceSha)
    expect(after.ideContentByPath['attached/local-preview/Users/demo/notes/summary.txt']).toContain(
      'Demo local text preview fixture',
    )

    const ideHost = await mountNode(<IdeEditorPane />)
    expect(ideHost.textContent).toContain(i18n.t('ide.previewOnly'))
    expect(ideHost.querySelector('[data-ide-save-btn]')).toBeNull()
  })

  it('B2: passes clean fragment/query-stripped absPath to readLocalPreviewFile and drops late resolve/reject after client swap', async () => {
    await setupDemoStore('en')
    useAppStore.setState({
      boundWorkspaces: [
        { kind: 'directory', scope_id: 'ws-primary', dir_hash: 'a'.repeat(64), display_name: '/repo' },
      ],
      workspaceSets: [
        {
          set_id: 'set-d68-b2',
          display_name: 'D68 Set',
          primary_scope_id: 'ws-primary',
          linked_roots: [
            { alias: 'demo-root', workspace_scope_id: 'ws-demo', display_name: '/Users/demo', read_only: true },
          ],
          updated_at_ms: 1,
        },
      ],
    })
    const spy = vi.spyOn(demo, 'readLocalPreviewFile')
    const el = await mountNode(
      <MarkdownBody workspaceRootPath="/repo">
        {'Open [plan](file:///Users/demo/.gemini/antigravity/implementation_plan.md?v=1#L12)'}
      </MarkdownBody>,
    )
    const link = el.querySelector<HTMLAnchorElement>('a')!

    // 1. Clean absPath passed (no file://, no ?v=1, no #L12) and opens artifact preview
    await act(async () => {
      link.click()
    })
    await flushMicrotasks()
    expect(spy).toHaveBeenCalledWith('/Users/demo/.gemini/antigravity/implementation_plan.md')
    expect(useAppStore.getState().activeArtifactId).toBe(
      'local-preview:/Users/demo/.gemini/antigravity/implementation_plan.md',
    )

    // 2. Late resolution after client swap is silently dropped (zero artifact open, zero toast)
    useAppStore.setState({ artifacts: [], activeArtifactId: null, sidecarOpen: false, toasts: [] })
    let resolveLate!: (v: LocalPreviewFileResult) => void
    spy.mockImplementationOnce(
      () =>
        new Promise<LocalPreviewFileResult>((r) => {
          resolveLate = r
        }),
    )
    await act(async () => {
      link.click()
    })
    const otherClient1 = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      useAppStore.setState({ client: otherClient1 })
    })
    resolveLate({
      file_name: 'implementation_plan.md',
      display_path: '/Users/demo/.gemini/antigravity/implementation_plan.md',
      content_utf8: '# Late Resolve',
      byte_len: 14,
    })
    await flushMicrotasks()
    expect(useAppStore.getState().artifacts).toHaveLength(0)
    expect(useAppStore.getState().sidecarOpen).toBe(false)
    expect(useAppStore.getState().toasts).toHaveLength(0)

    // 3. Late rejection after client swap is silently dropped (zero error toast)
    let rejectLate!: (reason?: unknown) => void
    const spy2 = vi.spyOn(otherClient1, 'readLocalPreviewFile').mockImplementationOnce(
      () =>
        new Promise<LocalPreviewFileResult>((_res, rej) => {
          rejectLate = rej
        }),
    )
    await act(async () => {
      link.click()
    })
    expect(spy2).toHaveBeenCalledWith('/Users/demo/.gemini/antigravity/implementation_plan.md')
    const otherClient2 = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      useAppStore.setState({ client: otherClient2 })
    })
    rejectLate(
      new ProtocolErrorException({
        code: 'not_found',
        message: 'Local file not found',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    await flushMicrotasks()
    expect(useAppStore.getState().toasts).toHaveLength(0)
    expect(useAppStore.getState().artifacts).toHaveLength(0)
  })

  it('strips dangerous schemes (javascript:, data:, vbscript:, //, control-char obfuscation) to empty href and blocks clicks', async () => {
    await setupDemoStore('en')
    const onOpenFile = vi.fn()
    const spyExternal = vi.spyOn(demo, 'openExternalHttps')
    const spyLocal = vi.spyOn(demo, 'readLocalPreviewFile')

    const md = [
      '[js](javascript:alert(1))',
      '[js-case](JaVaScRiPt:alert(1))',
      '[data](data:text/html,boom)',
      '[vbs](vbscript:msgbox(1))',
      '[blob](blob:https://example.com/uuid)',
      '[obf-tab](&#x09;javascript:alert(1))',
      '[obf-nl](&#x0a;javascript:alert(1))',
      '[proto](//evil.example/x)',
    ].join(' ')

    const el = await mountNode(
      <MarkdownBody workspaceRootPath="/repo" onOpenFile={onOpenFile}>
        {md}
      </MarkdownBody>,
    )
    const anchors = Array.from(el.querySelectorAll<HTMLAnchorElement>('a'))
    expect(anchors).toHaveLength(8)
    for (const a of anchors) {
      expect(a.getAttribute('href')).toBeNull()
      await act(async () => {
        a.click()
      })
    }
    expect(onOpenFile).not.toHaveBeenCalled()
    expect(spyExternal).not.toHaveBeenCalled()
    expect(spyLocal).not.toHaveBeenCalled()
  })

  it('plumbs onOpenFile and workspaceRootPath into all 3 MarkdownBody instances inside ChatMessageItem & LiveTurnMessageItem', async () => {
    const sid = await setupDemoStore('en')
    const bots = useAppStore.getState().bots
    const botId = bots[0]!.bot_id
    const onOpenFile = vi.fn()

    const el = await mountNode(
      <div>
        <ChatMessageItem
          entry={makeUserEntry(sid, 1, 'See [u](file:///repo/src/user.ts#L5)')}
          sessionId={sid}
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass=""
          spacingKind="first"
          retryPrompt={null}
          liveTurnActive={false}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
          workspaceRootPath="/repo"
          onOpenFile={onOpenFile}
        />
        <ChatMessageItem
          entry={makeAssistantEntry(sid, 2, 't1', botId, 'See [a](src/assistant.ts#L9)')}
          sessionId={sid}
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass=""
          spacingKind="cross"
          retryPrompt={null}
          liveTurnActive={false}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
          workspaceRootPath="/repo"
          onOpenFile={onOpenFile}
        />
        <LiveTurnMessageItem
          liveTurn={{
            turn_id: 't2',
            attempt_epoch: 1,
            bot_id: botId,
            backend_id: 'agy',
            model_id: 'gemini-4-neon',
            reasoning: '',
            reasoning_elapsed_ms: 0,
            live_tok_per_sec: null,
            tool_receipts: [],
            text: 'Streaming [l](file:///repo/src/live.ts#L15)',
          }}
          sessionId={sid}
          isGroupChat={false}
          switched={false}
          bots={bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          workspaceRootPath="/repo"
          onOpenFile={onOpenFile}
        />
      </div>,
    )

    const links = Array.from(el.querySelectorAll<HTMLAnchorElement>('a'))
    expect(links).toHaveLength(3)
    for (const a of links) {
      await act(async () => {
        a.click()
      })
    }
    expect(onOpenFile).toHaveBeenNthCalledWith(1, 'src/user.ts', 5)
    expect(onOpenFile).toHaveBeenNthCalledWith(2, 'src/assistant.ts', 9)
    expect(onOpenFile).toHaveBeenNthCalledWith(3, 'src/live.ts', 15)
  })
})

describe('D68-3: Canonical quote-reply author, clean fallback excerpt, BARE_ENUM_RE, and error card z-index', () => {
  it('sends canonical author_display "User" when quoting a user_message while displaying localized t("common.you") in ChatMessageItem and QuickReplyBar', async () => {
    const sid = await setupDemoStore('zh-CN')
    const bots = useAppStore.getState().bots
    const baseSnap = useAppStore.getState().snapshots[sid]!

    const userMsg1 = makeUserEntry(sid, 1, '请帮我核对配置')
    const userMsg2 = makeUserEntry(sid, 2, '收到', {
      target_session_id: sid,
      target_seq: 1,
      author_display: 'User',
      excerpt: '请帮我核对配置',
    })
    const nextSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 2,
      entries: [userMsg1, userMsg2],
      summary: { ...baseSnap.summary, is_running: false },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sid,
        snapshots: { ...s.snapshots, [sid]: nextSnap },
      }))
    })

    const el = await mountNode(<ChatView />)

    // 1. Existing quoted-reply card in ChatMessageItem renders localized "你" (not raw "User")
    const quotedCard = el.querySelector<HTMLElement>('[data-slot="quoted-reply"]')!
    expect(quotedCard).not.toBeNull()
    expect(quotedCard.textContent).toContain('你')
    expect(quotedCard.textContent).not.toContain('User')

    // 2. Clicking reply button on user_message #1 stores canonical wire author_display: 'User'
    const firstUserRow = el.querySelector<HTMLElement>('[data-entry-seq="1"][data-entry-kind="user_message"]')!
    const replyBtn = firstUserRow.querySelector<HTMLButtonElement>('[data-msg-reply]')!
    expect(replyBtn).not.toBeNull()
    await act(async () => {
      replyBtn.click()
    })

    const replyRef = useAppStore.getState().replyToBySession[sid]
    expect(replyRef).not.toBeNull()
    expect(replyRef?.author_display).toBe('User')

    // 3. QuickReplyBar inside ChatComposer renders localized "回复 你" under zh-CN (never raw "回复 User")
    const quickBar = el.querySelector<HTMLElement>('[data-slot="quick-reply-bar"]')!
    expect(quickBar).not.toBeNull()
    expect(quickBar.textContent).toContain('回复 你')
    expect(quickBar.textContent).not.toContain('回复 User')

    // 4. Standalone QuickReplyBar also keeps non-User author verbatim (e.g. bot display name)
    const botBarHost = await mountNode(
      <QuickReplyBar
        replyTo={{
          target_session_id: sid,
          target_seq: 1,
          author_display: bots[0]!.display_name,
          excerpt: 'Bot message',
        }}
        onClear={() => {}}
      />,
    )
    expect(botBarHost.textContent).toContain(`回复 ${bots[0]!.display_name}`)
  })

  it('folds Markdown links [label](file:///...) to label in no-selection fallback quote excerpt', async () => {
    const sid = await setupDemoStore('zh-CN')
    const bots = useAppStore.getState().bots
    const botId = bots[0]!.bot_id
    const baseSnap = useAppStore.getState().snapshots[sid]!

    const assistantText =
      '已为你整理好实施方案：[implementation_plan.md](file:///Users/andyzheng/.gemini/antigravity/implementation_plan.md)（可直接点击查看）。'
    const nextSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 1,
      entries: [makeAssistantEntry(sid, 1, 'turn-fold', botId, assistantText)],
      summary: { ...baseSnap.summary, is_running: false },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sid,
        snapshots: { ...s.snapshots, [sid]: nextSnap },
      }))
    })

    const el = await mountNode(<ChatView />)
    const replyBtn = el.querySelector<HTMLButtonElement>('[data-entry-seq="1"] [data-msg-reply]')!
    await act(async () => {
      replyBtn.click()
    })

    const replyRef = useAppStore.getState().replyToBySession[sid]
    expect(replyRef?.excerpt).toBe('已为你整理好实施方案：implementation_plan.md（可直接点击查看）。')
    expect(replyRef?.excerpt).not.toContain('file://')
  })

  it('P3: folds angle-bracket spaced URLs, single-quoted titles, and image links in no-selection fallback quote excerpt', async () => {
    const sid = await setupDemoStore('en')
    const bots = useAppStore.getState().bots
    const botId = bots[0]!.bot_id
    const baseSnap = useAppStore.getState().snapshots[sid]!

    const assistantText =
      "See [My Plan](<file:///Users/a b/plan.md>), [Ref](https://example.com 'Guide'), and ![Chart](file:///Users/a/chart.png)."
    const nextSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 1,
      entries: [makeAssistantEntry(sid, 1, 'turn-fold-p3', botId, assistantText)],
      summary: { ...baseSnap.summary, is_running: false },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sid,
        snapshots: { ...s.snapshots, [sid]: nextSnap },
      }))
    })

    const el = await mountNode(<ChatView />)
    const replyBtn = el.querySelector<HTMLButtonElement>('[data-entry-seq="1"] [data-msg-reply]')!
    await act(async () => {
      replyBtn.click()
    })

    const replyRef = useAppStore.getState().replyToBySession[sid]
    expect(replyRef?.excerpt).toBe('See My Plan, Ref, and Chart.')
    expect(replyRef?.excerpt).not.toContain('file://')
  })

  it('catches SecretRedactionBlocked, Unsupported, InvalidFrame, and MaxBotHopsReached in BARE_ENUM_RE & formatProtocolError', async () => {
    await i18n.changeLanguage('en')
    const bareEnums = [
      { raw: 'SecretRedactionBlocked', code: 'secret_redaction_blocked' as const },
      { raw: 'Unsupported', code: 'unsupported' as const },
      { raw: 'InvalidFrame', code: 'invalid_frame' as const },
      { raw: 'MaxBotHopsReached', code: 'max_bot_hops_reached' as const },
    ]

    for (const item of bareEnums) {
      expect(isStructuredSystemNoticeError(null, item.raw)).toBe(true)
      const parsed = parseStructuredChatError({ code: item.code, message: item.raw })
      expect(parsed.title).not.toBe(item.raw)
      expect(parsed.title.length).toBeGreaterThan(0)

      const formatted = formatProtocolErrorMessage({
        code: 'internal',
        message: item.raw,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
      expect(formatted).not.toBe(item.raw)
      expect(formatted).toBe(i18n.t('errors.internal'))
    }
  })

  it('wraps StructuredErrorCard in ChatView with relative z-10', async () => {
    const sid = await setupDemoStore('en')
    const baseSnap = useAppStore.getState().snapshots[sid]!
    await act(async () => {
      useAppStore.setState((s) => ({
        activeSessionId: sid,
        snapshots: {
          ...s.snapshots,
          [sid]: {
            ...baseSnap,
            head_seq: 1,
            entries: [makeUserEntry(sid, 1, 'Hello')],
            summary: { ...baseSnap.summary, is_running: false },
          },
        },
        sessionErrors: {
          ...s.sessionErrors,
          [sid]: {
            session_id: sid,
            error: {
              code: 'secret_redaction_blocked',
              message: 'SecretRedactionBlocked',
              retryable: false,
              recovery_action: { kind: 'none' },
            },
          },
        },
      }))
    })

    const el = await mountNode(<ChatView />)
    const card = el.querySelector<HTMLElement>('[data-slot="session-inline-error"]')!
    expect(card).not.toBeNull()
    const wrapper = card.parentElement!
    expect(wrapper.className).toContain('relative')
    expect(wrapper.className).toContain('z-10')
    expect(wrapper.className).toContain('mt-4')
    expect(wrapper.className).toContain('w-full')
  })
})

describe('D68-4: Top-bar data-tauri-drag-region invariant (zero interactive controls carry drag attribute)', () => {
  it('verifies AppShell, ChatHeader, and RightWorkbench drag regions exist and zero interactive elements carry data-tauri-drag-region', async () => {
    await setupDemoStore('en')
    await act(async () => {
      useAppStore.setState({
        activeView: 'chat',
        sidecarOpen: true,
        sidebarCollapsed: false,
        workbenchTabs: [{ id: 'tab-launcher', kind: 'launcher' }],
        activeWorkbenchTabId: 'tab-launcher',
      })
    })

    const el = await mountNode(
      <AppShell macOverride>
        <ChatView macOverride />
      </AppShell>,
    )

    const dragRegions = Array.from(el.querySelectorAll<HTMLElement>('[data-tauri-drag-region]'))
    expect(dragRegions.length).toBeGreaterThanOrEqual(5)
    expect(el.querySelector('[data-slot="sidebar-brand-row"][data-tauri-drag-region]')).not.toBeNull()
    expect(el.querySelector('[data-slot="chat-header"][data-tauri-drag-region]')).not.toBeNull()
    expect(el.querySelector('[data-slot="right-workbench-header"][data-tauri-drag-region]')).not.toBeNull()

    for (const node of dragRegions) {
      expect(node.matches('button, input, select, textarea, a, [role="tab"]')).toBe(false)
    }

    const interactiveWithDrag = el.querySelectorAll(
      'button[data-tauri-drag-region], input[data-tauri-drag-region], select[data-tauri-drag-region], [role="tab"][data-tauri-drag-region]',
    )
    expect(interactiveWithDrag.length).toBe(0)

    // Also verify non-chat view header bar in AppShell
    await act(async () => {
      useAppStore.setState({ activeView: 'bots' })
    })
    expect(el.querySelector('[data-slot="view-header-bar"][data-tauri-drag-region]')).not.toBeNull()
    const interactiveNonChat = el.querySelectorAll(
      'button[data-tauri-drag-region], input[data-tauri-drag-region], select[data-tauri-drag-region], [role="tab"][data-tauri-drag-region]',
    )
    expect(interactiveNonChat.length).toBe(0)
  })
})
