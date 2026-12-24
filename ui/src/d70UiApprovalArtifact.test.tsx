// D70-UI-UNIFIED Approval, Read-Only Bot L0 Badge & hex-artifact:// Sandbox Regression Suite
// Covers:
// 1. TauriTransport stageArtifactPreview / revokeArtifactPreview IPC shapes + strict URL/token validation
// 2. ArtifactSandboxFrame Tauri mode (`hex-artifact://localhost/...`, sandbox="allow-scripts", zero
//    allow-same-origin, triple-verified postMessage origin==='null', load>=2 tripwire revoke + fallback,
//    unmount & content-change race token revocation, staging rejection fail-closed) + Demo Blob preservation
// 3. Read-only Bot explicit L0 badge on bound workspace (never falsely displays L1)
// 4. ChatView inspectUnknownSideEffect fallback: highlights & scrolls to latest system_notice when no
//    outcome_unknown tool card exists, and pushes localized chat.unknownSideEffectNoCardHint toast when none exists
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { Bot, TimelineEntry } from '@hexagon/protocol-ts'
import { ArtifactSandboxFrame } from '@/components/artifacts/ArtifactSandboxFrame'
import * as artifactCsp from '@/components/artifacts/artifactCsp'
import { ChatComposer } from '@/components/chat/ChatComposer'
import { ChatView } from '@/components/views/ChatView'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DemoTransport } from '@/transport/demoTransport'
import { TauriTransport, type TauriBridge } from '@/transport/tauriTransport'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

async function mountNode(node: ReactNode) {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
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

async function flushMicrotasks() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
  })
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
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
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  vi.restoreAllMocks()
})

describe('D70-UI: hex-artifact:// Sandbox Preview Wiring', () => {
  it('1. TauriTransport strictly invokes hex_stage_artifact_preview / hex_revoke_artifact_preview and rejects malformed results', async () => {
    const calls: { cmd: string; args?: Record<string, unknown> }[] = []
    let nextStageResult: unknown = {
      url: 'hex-artifact://localhost/01960000-0000-7000-8000-000000000001',
      token: '01960000-0000-7000-8000-000000000001',
    }
    const bridge: TauriBridge = {
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        calls.push({ cmd, args })
        if (cmd === 'hex_stage_artifact_preview') return nextStageResult as T
        return undefined as T
      },
      listen: async () => () => {},
    }
    const transport = new TauriTransport(bridge)

    const staged = await transport.stageArtifactPreview('<html><body>Hello</body></html>')
    expect(staged).toEqual({
      url: 'hex-artifact://localhost/01960000-0000-7000-8000-000000000001',
      token: '01960000-0000-7000-8000-000000000001',
    })
    expect(calls[0]).toEqual({
      cmd: 'hex_stage_artifact_preview',
      args: { html: '<html><body>Hello</body></html>' },
    })

    await transport.revokeArtifactPreview(staged.token)
    expect(calls[1]).toEqual({
      cmd: 'hex_revoke_artifact_preview',
      args: { token: staged.token },
    })

    // Reject non-hex-artifact URL
    nextStageResult = { url: 'https://evil.example/tok', token: 'tok-1' }
    await expect(transport.stageArtifactPreview('<p>bad</p>')).rejects.toThrow()

    // Reject empty token
    nextStageResult = { url: 'hex-artifact://localhost/abc', token: '' }
    await expect(transport.stageArtifactPreview('<p>bad</p>')).rejects.toThrow()

    // B1(b): Reject mismatched url/token bindings (query string, hash, extra path segment, mismatched token, invalid token chars)
    const malformedResponses = [
      { url: 'hex-artifact://localhost/tok-1?foo=1', token: 'tok-1' },
      { url: 'hex-artifact://localhost/tok-1#frag', token: 'tok-1' },
      { url: 'hex-artifact://localhost/tok-1/extra', token: 'tok-1' },
      { url: 'hex-artifact://localhost/tok-other', token: 'tok-1' },
      { url: 'hex-artifact://localhost/tok 1', token: 'tok 1' },
      { url: 'hex-artifact://localhost/tok/1', token: 'tok/1' },
    ]
    for (const bad of malformedResponses) {
      nextStageResult = bad
      await expect(transport.stageArtifactPreview('<p>bad</p>')).rejects.toThrow()
    }
  })

  it('1b. B1 regression: revision switch unmounts zombie v1 iframe, isolates per-src load counts for v2, and fails closed + revokes valid token on url/token mismatch', async () => {
    const demo = new DemoTransport()
    const revokedTokens: string[] = []
    let resolveV2Stage!: (v: { url: string; token: string }) => void

    const stageArtifactPreview = vi
      .fn<(html: string) => Promise<{ url: string; token: string }>>()
      .mockResolvedValueOnce({ url: 'hex-artifact://localhost/tok-v1', token: 'tok-v1' })
      .mockImplementationOnce(
        () =>
          new Promise((resolve) => {
            resolveV2Stage = resolve
          }),
      )
    const revokeArtifactPreview = vi.fn(async (token: string) => {
      revokedTokens.push(token)
    })

    const tauriLikeClient = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      mode: 'tauri' as const,
      stageArtifactPreview,
      revokeArtifactPreview,
    })
    await act(async () => {
      await useAppStore.getState().setClient(tauriLikeClient)
    })

    // (a) Mount v1 -> switch to v2 while stageArtifactPreview(v2) is pending
    const onFallback = vi.fn()
    const container = await mountNode(
      <ArtifactSandboxFrame
        content="<p>v1</p>"
        revision={1}
        title="rev.html"
        viewportMode="desktop"
        isResizing={false}
        onFallback={onFallback}
        onExportRequest={vi.fn()}
      />,
    )
    await flushMicrotasks()
    const iframeV1 = container.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(iframeV1).not.toBeNull()
    expect(iframeV1.getAttribute('src')).toBe('hex-artifact://localhost/tok-v1')
    await act(async () => {
      iframeV1.dispatchEvent(new Event('load'))
    })
    expect(onFallback).not.toHaveBeenCalled()

    // Switch to v2 while stageArtifactPreview(v2) is still pending:
    // v1 token must be revoked AND zombie v1 iframe must be unmounted immediately
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <ArtifactSandboxFrame
            content="<p>v2</p>"
            revision={2}
            title="rev.html"
            viewportMode="desktop"
            isResizing={false}
            onFallback={onFallback}
            onExportRequest={vi.fn()}
          />
        </TooltipProvider>,
      )
    })
    expect(revokedTokens).toContain('tok-v1')
    expect(container.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
    // Even if a detached stale load fires on the old v1 DOM node, it must not trigger fallback
    await act(async () => {
      iframeV1.dispatchEvent(new Event('load'))
    })
    expect(onFallback).not.toHaveBeenCalled()

    // Resolve v2 -> 1st load passes (no fallback, no revoke of tok-v2), 2nd load trips tripwire
    await act(async () => {
      resolveV2Stage({ url: 'hex-artifact://localhost/tok-v2', token: 'tok-v2' })
      await Promise.resolve()
    })
    const iframeV2 = container.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(iframeV2).not.toBeNull()
    expect(iframeV2.getAttribute('src')).toBe('hex-artifact://localhost/tok-v2')
    expect(iframeV2).not.toBe(iframeV1)

    await act(async () => {
      iframeV2.dispatchEvent(new Event('load'))
    })
    expect(onFallback).not.toHaveBeenCalled()
    expect(revokedTokens).not.toContain('tok-v2')

    await act(async () => {
      iframeV2.dispatchEvent(new Event('load'))
    })
    expect(onFallback).toHaveBeenCalledTimes(1)
    expect(revokedTokens).toContain('tok-v2')

    // (b) Mismatched url/token in ArtifactSandboxFrame fails closed AND revokes valid token
    const mismatchCases: { url: string; token: string; expectRevoke: boolean }[] = [
      { url: 'hex-artifact://localhost/tok-q?x=1', token: 'tok-q', expectRevoke: true },
      { url: 'hex-artifact://localhost/tok-h#hash', token: 'tok-h', expectRevoke: true },
      { url: 'hex-artifact://localhost/tok-p/sub', token: 'tok-p', expectRevoke: true },
      { url: 'hex-artifact://localhost/tok-other', token: 'tok-mismatch', expectRevoke: true },
      { url: 'hex-artifact://localhost/bad/tok', token: 'bad/tok', expectRevoke: false },
    ]
    let rev = 10
    for (const tc of mismatchCases) {
      rev += 1
      const caseFallback = vi.fn()
      stageArtifactPreview.mockResolvedValueOnce({ url: tc.url, token: tc.token })
      await mountNode(
        <ArtifactSandboxFrame
          content={`<p>mismatch-${rev}</p>`}
          revision={rev}
          title="mismatch.html"
          viewportMode="desktop"
          isResizing={false}
          onFallback={caseFallback}
          onExportRequest={vi.fn()}
        />,
      )
      await flushMicrotasks()
      expect(caseFallback).toHaveBeenCalledTimes(1)
      expect(host!.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
      if (tc.expectRevoke) {
        expect(revokedTokens).toContain(tc.token)
      } else {
        expect(revokedTokens).not.toContain(tc.token)
      }
    }
  })

  it('2. ArtifactSandboxFrame uses hex-artifact:// in Tauri mode, keeps sandbox="allow-scripts" + origin==="null", revokes on tripwire/race/unmount, fails closed on error, and keeps Blob in Demo mode', async () => {
    const tokenSpy = vi.spyOn(artifactCsp, 'generateChannelToken').mockReturnValue('ch-d70-tok')
    const demo = new DemoTransport()
    const stagedCalls: string[] = []
    const revokedTokens: string[] = []
    let stageSeq = 0
    const stageArtifactPreview = vi.fn(async (html: string) => {
      stagedCalls.push(html)
      stageSeq += 1
      const token = `tok-d70-${stageSeq}`
      return { url: `hex-artifact://localhost/${token}`, token }
    })
    const revokeArtifactPreview = vi.fn(async (token: string) => {
      revokedTokens.push(token)
    })

    const tauriLikeClient = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      mode: 'tauri' as const,
      stageArtifactPreview,
      revokeArtifactPreview,
    })

    await act(async () => {
      await useAppStore.getState().setClient(tauriLikeClient)
    })

    const onFallback = vi.fn()
    const onExportRequest = vi.fn()
    const container = await mountNode(
      <ArtifactSandboxFrame
        content="<h1>D70 Artifact</h1>"
        revision={1}
        title="chart.html"
        viewportMode="desktop"
        isResizing={false}
        onFallback={onFallback}
        onExportRequest={onExportRequest}
      />,
    )
    await flushMicrotasks()

    const iframe = container.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(iframe).not.toBeNull()
    expect(iframe.getAttribute('src')).toBe('hex-artifact://localhost/tok-d70-1')
    expect(iframe.getAttribute('sandbox')).toBe('allow-scripts')
    expect(iframe.getAttribute('sandbox')).not.toContain('allow-same-origin')
    expect(iframe.getAttribute('referrerpolicy')).toBe('no-referrer')
    expect(stagedCalls[0]).toContain('<h1>D70 Artifact</h1>')

    // Triple-verified postMessage still works with origin === 'null'
    const fakeWin = { postMessage: vi.fn() } as unknown as Window
    Object.defineProperty(iframe, 'contentWindow', { value: fakeWin, configurable: true })
    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin,
          origin: 'https://hex-artifact.evil',
          data: { channel: 'ch-d70-tok', type: 'resize', height: 800 },
        }),
      )
    })
    expect(iframe.style.height).toBe('420px')

    await act(async () => {
      window.dispatchEvent(
        new MessageEvent('message', {
          source: fakeWin,
          origin: 'null',
          data: { channel: 'ch-d70-tok', type: 'resize', height: 760 },
        }),
      )
    })
    expect(iframe.style.height).toBe('760px')

    // load >= 2 tripwire revokes staged token and falls back
    await act(async () => {
      iframe.dispatchEvent(new Event('load'))
    })
    expect(onFallback).not.toHaveBeenCalled()
    await act(async () => {
      iframe.dispatchEvent(new Event('load'))
    })
    expect(revokedTokens).toContain('tok-d70-1')
    expect(onFallback).toHaveBeenCalledTimes(1)
    expect(container.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()

    // Async unmount race: resolve after unmount MUST immediately revoke stale token
    let resolvePendingStage!: (v: { url: string; token: string }) => void
    stageArtifactPreview.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolvePendingStage = resolve
        }),
    )
    await mountNode(
      <ArtifactSandboxFrame
        content="<p>Race test</p>"
        revision={2}
        title="race.html"
        viewportMode="desktop"
        isResizing={false}
        onFallback={onFallback}
        onExportRequest={onExportRequest}
      />,
    )
    await act(async () => {
      root!.unmount()
      root = null
    })
    await act(async () => {
      resolvePendingStage({
        url: 'hex-artifact://localhost/tok-race-stale',
        token: 'tok-race-stale',
      })
      await Promise.resolve()
    })
    expect(revokedTokens).toContain('tok-race-stale')

    // Content-change race: changing content/revision while an earlier stage call is in flight revokes stale token
    let resolveStaleContentStage!: (v: { url: string; token: string }) => void
    stageArtifactPreview.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveStaleContentStage = resolve
        }),
    )
    const raceHost = await mountNode(
      <ArtifactSandboxFrame
        content="<p>Content v1</p>"
        revision={3}
        title="content-race.html"
        viewportMode="desktop"
        isResizing={false}
        onFallback={onFallback}
        onExportRequest={onExportRequest}
      />,
    )
    // Re-render with revision=4 before v1 resolves
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <ArtifactSandboxFrame
            content="<p>Content v2</p>"
            revision={4}
            title="content-race.html"
            viewportMode="desktop"
            isResizing={false}
            onFallback={onFallback}
            onExportRequest={onExportRequest}
          />
        </TooltipProvider>,
      )
    })
    await flushMicrotasks()
    await act(async () => {
      resolveStaleContentStage({
        url: 'hex-artifact://localhost/tok-content-stale',
        token: 'tok-content-stale',
      })
      await Promise.resolve()
    })
    expect(revokedTokens).toContain('tok-content-stale')
    const latestIframe = raceHost.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
    expect(latestIframe?.getAttribute('src')).toMatch(/^hex-artifact:\/\/localhost\/tok-d70-/)

    // Staging rejection fails closed via onFallback
    const onRejectFallback = vi.fn()
    stageArtifactPreview.mockRejectedValueOnce(new Error('Staging limit exceeded'))
    await mountNode(
      <ArtifactSandboxFrame
        content="<p>Fail closed</p>"
        revision={5}
        title="fail.html"
        viewportMode="desktop"
        isResizing={false}
        onFallback={onRejectFallback}
        onExportRequest={onExportRequest}
      />,
    )
    await flushMicrotasks()
    expect(onRejectFallback).toHaveBeenCalledTimes(1)

    // Unmount before switching client back to Demo mode so only the Demo ArtifactSandboxFrame mounts
    await act(async () => {
      root!.unmount()
      root = null
    })

    // Non-Tauri Demo mode preserves Blob fallback verbatim
    const origCreate = URL.createObjectURL
    const origRevoke = URL.revokeObjectURL
    const createMock = vi.fn(() => 'blob:https://demo.local/blob-1')
    const revokeMock = vi.fn()
    URL.createObjectURL = createMock
    URL.revokeObjectURL = revokeMock
    try {
      await act(async () => {
        await useAppStore.getState().setClient(demo)
      })
      const demoContainer = await mountNode(
        <ArtifactSandboxFrame
          content="<p>Demo Blob</p>"
          revision={1}
          title="demo.html"
          viewportMode="desktop"
          isResizing={false}
          onFallback={vi.fn()}
          onExportRequest={vi.fn()}
        />,
      )
      await flushMicrotasks()
      const demoIframe = demoContainer.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
      expect(demoIframe).not.toBeNull()
      expect(demoIframe.getAttribute('src')).toBe('blob:https://demo.local/blob-1')
      expect(createMock).toHaveBeenCalledTimes(1)
    } finally {
      URL.createObjectURL = origCreate
      URL.revokeObjectURL = origRevoke
      tokenSpy.mockRestore()
    }
  })
})

describe('D70-UI: Read-only Bot L0 Badge & inspectUnknownSideEffect Fallback', () => {
  it('3. renders explicit localized Read-only Bot (L0) badge on bound workspace and never falsely displays L1', async () => {
    const demo = new DemoTransport()
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      await useAppStore.getState().selectSession('sess-demo-repo')
    })

    const state = useAppStore.getState()
    const snap = state.snapshots['sess-demo-repo']!
    expect(snap.summary.workspace.kind).not.toBe('unbound')

    const baseBot = state.bots[0]!
    const readOnlyBot: Bot = {
      ...baseBot,
      bot_id: 'bot-readonly-d70',
      display_name: 'Auditor Bot',
      tool_permissions: { kind: 'read_only' },
    }
    const standardBot: Bot = {
      ...baseBot,
      bot_id: 'bot-standard-d70',
      display_name: 'Builder Bot',
      tool_permissions: { kind: 'standard_workspace' },
    }

    await act(async () => {
      useAppStore.setState({
        bots: [readOnlyBot, standardBot, ...state.bots],
        sessions: state.sessions.map((s) =>
          s.session_id === 'sess-demo-repo'
            ? { ...s, target: { kind: 'direct_bot', bot_id: readOnlyBot.bot_id } }
            : s,
        ),
        permissionModeBySession: {
          ...state.permissionModeBySession,
          'sess-demo-repo': 'controlled_approval',
        },
      })
    })

    const textareaRef = { current: null }
    const container = await mountNode(
      <ChatComposer
        sessionId="sess-demo-repo"
        mac={true}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={snap.summary.workspace}
        observedWorkspacePaths={[]}
        activeGroup={null}
        activeGroupMembers={[]}
        activeBackend={state.backends[0] ?? null}
        activeModel="demo-model"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={textareaRef}
        onOpenFilePicker={() => {}}
        onSend={async () => {}}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )

    const badge = container.querySelector<HTMLElement>('[data-slot="readonly-bot-badge"]')
    expect(badge).not.toBeNull()
    expect(badge?.getAttribute('data-permission-level')).toBe('L0')
    expect(badge?.textContent).toContain('Read-only Bot (L0)')
    expect(badge?.getAttribute('title')).toBe(i18n.t('permission.readOnlyBotTooltip'))
    // Must NEVER render the L1 shield button when Bot is read_only
    expect(container.querySelector('[data-permission-level="L1"]')).toBeNull()

    // Localized zh-CN verification
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    expect(badge?.textContent).toContain('只读 Bot (L0)')

    // Switching active Bot to standard_workspace restores normal L1 permission shield
    await act(async () => {
      await i18n.changeLanguage('en')
      useAppStore.setState({
        sessions: useAppStore.getState().sessions.map((s) =>
          s.session_id === 'sess-demo-repo'
            ? { ...s, target: { kind: 'direct_bot', bot_id: standardBot.bot_id } }
            : s,
        ),
      })
    })
    expect(container.querySelector('[data-slot="readonly-bot-badge"]')).toBeNull()
    const shieldBtn = container.querySelector<HTMLButtonElement>('[data-permission-shield-btn]')
    expect(shieldBtn).not.toBeNull()
    expect(shieldBtn?.getAttribute('data-permission-level')).toBe('L1')
  })

  it('4. inspectUnknownSideEffect falls back to highlighting latest system_notice when no outcome_unknown tool card exists, and pushes toast when neither exists', async () => {
    const demo = new DemoTransport()
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      await useAppStore.getState().selectSession('sess-demo-repo')
    })

    const snap = useAppStore.getState().snapshots['sess-demo-repo']!
    const noticeEntry: TimelineEntry = {
      session_id: 'sess-demo-repo',
      seq: 501,
      timestamp_ms: Date.now(),
      kind: {
        kind: 'system_notice',
        severity: 'alert',
        code: 'unknown_side_effect_in_flight',
        message: 'Previous turn paused due to an unconfirmed write side effect.',
      },
    }

    await act(async () => {
      useAppStore.setState({
        toasts: [],
        recoveryQueue: null,
        snapshots: {
          ...useAppStore.getState().snapshots,
          'sess-demo-repo': {
            ...snap,
            entries: [...snap.entries.filter((e) => e.kind.kind !== 'system_notice'), noticeEntry],
          },
        },
        sessionErrors: {
          ...useAppStore.getState().sessionErrors,
          'sess-demo-repo': {
            session_id: 'sess-demo-repo',
            turn_id: 'turn-no-card-501',
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'Write side effect could not be confirmed.',
              retryable: false,
              recovery_action: {
                kind: 'inspect_unknown_side_effect',
                session_id: 'sess-demo-repo',
                turn_id: 'turn-no-card-501',
              },
            },
          },
        },
      })
    })

    const container = await mountNode(<ChatView />)

    // A. No outcome_unknown tool card -> highlights & scrolls to system_notice seq=501
    const noticeEl = container.querySelector<HTMLElement>('[data-entry-seq="501"]')!
    expect(noticeEl).not.toBeNull()
    const scrollSpy = vi.fn()
    noticeEl.scrollIntoView = scrollSpy

    const inspectBtn = container.querySelector<HTMLButtonElement>('[data-inspect-unknown-btn]')!
    expect(inspectBtn).not.toBeNull()
    await act(async () => {
      inspectBtn.click()
    })
    expect(scrollSpy).toHaveBeenCalled()
    expect(noticeEl.className).toContain('ring-line-strong')
    expect(useAppStore.getState().toasts).toHaveLength(0)

    // B. Neither outcome_unknown tool card nor system_notice -> pushes localized info toast (zero silent dead click)
    await act(async () => {
      useAppStore.setState({
        toasts: [],
        recoveryQueue: null,
        snapshots: {
          ...useAppStore.getState().snapshots,
          'sess-demo-repo': {
            ...snap,
            entries: snap.entries.filter((e) => e.kind.kind !== 'system_notice'),
          },
        },
      })
    })

    const inspectBtn2 = container.querySelector<HTMLButtonElement>('[data-inspect-unknown-btn]')!
    await act(async () => {
      inspectBtn2.click()
    })
    const toasts = useAppStore.getState().toasts
    expect(toasts).toHaveLength(1)
    expect(toasts[0]?.tone).toBe('info')
    expect(toasts[0]?.text).toBe(i18n.t('chat.unknownSideEffectNoCardHint'))
  })
})
