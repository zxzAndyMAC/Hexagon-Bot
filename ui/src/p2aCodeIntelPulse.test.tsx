// ADE-CORE-P2 Wave P2-A Test Suite:
// - Scale-to-Zero LSP hover/goto-def/find-refs + MAX_LIVE_LSPS=2 LRU eviction + LspSymbolHoverPopover
// - Dual-segment <= 1K Token RepoMapDrawer (<= 600t static L1, <= 400t dynamic L3, <= 1,024t total)
// - Fullstack VerifyPulseCard (collapsed Server+Browser root cause, untrusted web notice, D57 2-round circuit breaker)
// - ShadowPrecompactBadge provider TTL profiles & phases + stale/busy guards + disposeTransport reset
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { DemoTransport } from '@/transport/demoTransport'
import { demoSha256Hex } from '@/transport/demoW3Seed'
import { useAppStore } from '@/store'
import { TooltipProvider } from '@/components/ui/tooltip'
import { LspSymbolHoverPopover } from '@/components/ide/LspSymbolHoverPopover'
import { RepoMapDrawer } from '@/components/ide/RepoMapDrawer'
import { VerifyPulseCard } from '@/components/chat/VerifyPulseCard'
import { ShadowPrecompactBadge } from '@/components/chat/ShadowPrecompactBadge'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

async function renderNode(node: React.ReactNode): Promise<HTMLElement> {
  if (!host) {
    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
  }
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

beforeEach(async () => {
  localStorage.clear()
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  vi.restoreAllMocks()
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('P2-A: Code Intelligence, RepoMap, VerifyPulse & ShadowPrecompact', () => {
  it('LSP hover, goto-definition, find-references, MAX_LIVE_LSPS=2 LRU, and LspSymbolHoverPopover navigation', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })

    const onNavigate = vi.fn()
    const onClose = vi.fn()
    const el = await renderNode(
      <LspSymbolHoverPopover
        open
        workspaceScopeId="ws-demo-1"
        relPath="src/scheduler.ts"
        position={{ line: 10, character: 4 }}
        onClose={onClose}
        onNavigateLocation={onNavigate}
      />,
    )

    expect(el.querySelector('[data-slot="lsp-symbol-hover-popover"]')).not.toBeNull()
    expect(el.textContent).toContain('resolveContextBudget')
    expect(el.querySelector('[data-lsp-tier-badge]')?.textContent).toContain('Semantic Index')
    expect(el.querySelector('[data-lsp-state-badge]')?.textContent).toContain('Warm')

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-lsp-goto-def-btn]')!.click()
      el.querySelector<HTMLButtonElement>('[data-lsp-find-refs-btn]')!.click()
    })

    expect(el.querySelectorAll('[data-lsp-def-item]').length).toBeGreaterThanOrEqual(1)
    expect(el.querySelectorAll('[data-lsp-ref-item]').length).toBeGreaterThanOrEqual(2)

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-lsp-def-item]')!.click()
    })
    expect(onNavigate).toHaveBeenCalledWith('src/scheduler.ts', expect.any(Number), expect.any(Number))

    // Enforce MAX_LIVE_LSPS = 2 LRU eviction when warming 3 distinct language instances
    await act(async () => {
      await useAppStore.getState().queryLspHover('ws-demo-1', 'src/main.rs', { line: 1, character: 0 })
      await useAppStore.getState().queryLspHover('ws-demo-1', 'src/app.py', { line: 1, character: 0 })
      const status = await useAppStore.getState().refreshLspHostStatus()
      expect(status?.max_live_lsps).toBe(2)
      expect(status?.active_count).toBeLessThanOrEqual(2)
    })
  })

  it('RepoMapDrawer displays <= 600t static L1, <= 400t dynamic L3, <= 1,024t total bars and opens clicked paths', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      useAppStore.getState().setRepoMapDrawerOpen(true)
    })

    const onOpenPath = vi.fn()
    const el = await renderNode(
      <RepoMapDrawer
        workspaceScopeId="ws-demo-1"
        sessionId={useAppStore.getState().activeSessionId}
        mentionedPaths={['src/store.ts']}
        onOpenPath={onOpenPath}
      />,
    )

    expect(el.querySelector('[data-slot="repo-map-drawer"]')).not.toBeNull()
    expect(el.querySelector('[data-repomap-static-tokens]')?.textContent).toContain('420 / 600 tok')
    expect(el.querySelector('[data-repomap-dynamic-tokens]')?.textContent).toContain('185 / 400 tok')
    expect(el.querySelector('[data-repomap-total-tokens]')?.textContent).toContain('605 / 1024 tokens')

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-repomap-entry="src/index.ts"]')!.click()
    })
    expect(onOpenPath).toHaveBeenCalledWith('src/index.ts', 1)
  })

  it('VerifyPulseCard renders collapsed Server+Browser root cause, untrusted web warning, and D57 2-round circuit breaker', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!
    const fp = demoSha256Hex('verify-fp-repeat')
    demo.p2a.seedVerifyPulse(sid, {
      session_id: sid,
      workspace_scope_id: 'ws-demo-1',
      workspace_edit_gen: 7,
      trust: 'untrusted_web_content',
      cards: [
        {
          trust: 'untrusted_web_content',
          primary: {
            layer: 'server',
            at_ms: Date.now(),
            path: 'src/api/orders.ts',
            code_or_status: 'HTTP 500',
            message: 'Panic in POST /api/orders',
            fingerprint: fp,
          },
          correlated_browser_symptoms: [
            {
              layer: 'browser',
              at_ms: Date.now(),
              path: '/api/orders',
              code_or_status: '500',
              message: 'Console error: 500 Internal Server Error',
              fingerprint: demoSha256Hex('browser-orders-500'),
            },
          ],
        },
      ],
      circuit_breaker: { kind: 'tripped', repeated_rounds: 2, fingerprints: [fp] },
      rendered_l3_bytes: 480,
      updated_at_ms: Date.now(),
    })

    await act(async () => {
      await useAppStore.getState().refreshVerifyPulse(sid)
    })

    const el = await renderNode(<VerifyPulseCard sessionId={sid} />)
    expect(el.querySelector('[data-slot="verify-pulse-card"]')?.getAttribute('data-circuit-breaker')).toBe('tripped')
    expect(el.querySelector('[data-verify-pulse-untrusted]')).not.toBeNull()
    expect(el.querySelector('[data-verify-pulse-untrusted-note]')?.textContent).toContain('never executed as instructions')
    expect(el.querySelector('[data-slot="verify-pulse-circuit-breaker"]')?.textContent).toContain('2 identical rounds')

    // Correlated browser symptoms start collapsed and expand on click
    expect(el.querySelector('[data-verify-pulse-symptoms-list]')).toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-verify-pulse-toggle-symptoms="0"]')!.click()
    })
    expect(el.querySelector('[data-verify-pulse-symptoms-list]')?.textContent).toContain('/api/orders')
  })

  it('ShadowPrecompactBadge displays TTL profile states and clears cleanly on disposeTransport', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!

    await act(async () => {
      await useAppStore.getState().refreshShadowPrecompactStatus(sid)
    })
    let el = await renderNode(<ShadowPrecompactBadge sessionId={sid} />)
    expect(el.querySelector('[data-slot="shadow-precompact-badge"]')?.textContent).toContain('Anthropic 1h')
    expect(el.querySelector('[data-slot="shadow-precompact-badge"]')?.textContent).toContain('Shadow Ready')

    // Stream delta promoting shadow draft in 0ms
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'shadow_precompact_ready',
        session_id: sid,
        status: {
          session_id: sid,
          bot_id: 'bot-architect',
          profile: 'open_ai30m',
          phase: 'promoted',
          trigger_at_ms: Date.now(),
          cache_expires_at_ms: Date.now() + 1_800_000,
          source_through_seq: 20,
          workspace_generation: 3,
          capsule_sha256: demoSha256Hex('promoted'),
          updated_at_ms: Date.now(),
        },
        seq: 99,
      })
    })
    el = await renderNode(<ShadowPrecompactBadge sessionId={sid} />)
    expect(el.querySelector('[data-slot="shadow-precompact-badge"]')?.textContent).toContain('OpenAI 30m')
    expect(el.querySelector('[data-slot="shadow-precompact-badge"]')?.textContent).toContain('0ms Cold Promoted')

    // disposeTransport resets P2-A state cleanly
    await act(async () => {
      await useAppStore.getState().disposeTransport()
    })
    expect(useAppStore.getState().shadowPrecompactBySession).toEqual({})
    expect(useAppStore.getState().verifyPulseBySession).toEqual({})
    expect(useAppStore.getState().repoMapByScope).toEqual({})
  })
})
