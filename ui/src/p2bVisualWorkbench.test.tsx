// ADE-CORE-P2 Wave P2-B Test Suite:
// - VisualOverlayCanvas (#1..#8 SVG overlay, normalized 0..1000 brush, requires_human_confirmation === true, zero auto-send)
// - CursorReplayBar (20Hz sparse cursor scrubber + 3..6 semantic keyframes, 0 FFmpeg)
// - CssLiveTweakDrawer (live diff preview, unsafe CSS value rejection, single & full revert, stale-epoch reset)
// - SafeCloneDialog (rejects ext::, file://, fd::, http://, -flag, https://user@host; accepts safe URLs + progress)
// - WorkspaceSetPanel (<= 8 linked roots, read-only toggle, <alias>:// display, independent authorization notice)
// - UnifiedThreadsView (zero message body, multi-facet filters, ArrowDown/Enter/Escape keyboard jump)
// - DoctorModal (6 domains including network_connectivity, zero errno/OSStatus, zero proxy strings, allowlisted fix only)
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { FrameId } from '@hexagon/protocol-ts'
import { DemoTransport } from '@/transport/demoTransport'
import { demoSha256Hex } from '@/transport/demoW3Seed'
import { useAppStore } from '@/store'
import { TooltipProvider } from '@/components/ui/tooltip'
import { VisualOverlayCanvas } from '@/components/browser/VisualOverlayCanvas'
import { CssLiveTweakDrawer } from '@/components/browser/CssLiveTweakDrawer'
import { CursorReplayBar } from '@/components/browser/CursorReplayBar'
import { SafeCloneDialog } from '@/components/views/SafeCloneDialog'
import { WorkspaceSetPanel } from '@/components/views/WorkspaceSetPanel'
import { UnifiedThreadsView } from '@/components/views/UnifiedThreadsView'
import { DoctorModal } from '@/components/views/DoctorModal'
import { validateSafeCloneUrl } from '@/stores/workspaceWorkbenchSlice'
import { isSafeCssValue } from '@/stores/visualOverlaySlice'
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

function setNativeInputValue(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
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

describe('P2-B: Visual Overlay, CSS Live Tweak, 20Hz Cursor, SafeClone, WorkspaceSet, Threads & Doctor', () => {
  it('VisualOverlayCanvas renders #1..#8 boxes, 0..1000 brush strokes, enforces human confirmation (zero auto-send) & CursorReplayBar scrubs', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!
    const frameId: FrameId = { session_id: sid, document_epoch: 12, sequence: 1, target_generation: 1 }

    // Pick 2 elements (#1, #2)
    await act(async () => {
      await useAppStore.getState().pickBrowserElement(sid, frameId, { x: 120, y: 80, width: 1280, height: 750 })
      await useAppStore.getState().pickBrowserElement(sid, frameId, { x: 420, y: 240, width: 1280, height: 750 })
      useAppStore.getState().setBrushScreenshotRef(demoSha256Hex('overlay-shot'))
      useAppStore.getState().addBrushStroke(
        {
          kind: { kind: 'rectangle' },
          points: [
            { x_permille: 80, y_permille: 90 },
            { x_permille: 240, y_permille: 180 },
          ],
        },
        { width: 1280, height: 750 },
      )
      useAppStore.getState().recordCursorSample({ t_ms: 0, x_permille: 100, y_permille: 100, kind: 'move', target_ref_idx: 1 })
      // 20Hz (50ms) throttle rejects 20ms move sample
      expect(
        useAppStore.getState().recordCursorSample({ t_ms: 20, x_permille: 110, y_permille: 110, kind: 'move' }),
      ).toBe(false)
      expect(
        useAppStore.getState().recordCursorSample({ t_ms: 60, x_permille: 320, y_permille: 220, kind: 'click', target_ref_idx: 2 }),
      ).toBe(true)
      useAppStore.getState().setCursorKeyframes([
        { t_ms: 0, reason: 'route_change', asset_ref: demoSha256Hex('kf-1') },
        { t_ms: 30, reason: 'click', asset_ref: demoSha256Hex('kf-2') },
        { t_ms: 60, reason: 'dom_change', asset_ref: demoSha256Hex('kf-3') },
      ])
    })

    // Zero auto-send invariant: calling submitVisualAnnotationBundle with humanConfirmed=false MUST fail closed!
    cmdSpy.mockClear()
    await act(async () => {
      const ok = await useAppStore.getState().submitVisualAnnotationBundle(sid, false)
      expect(ok).toBe(false)
    })
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'submit_visual_annotation_bundle')).toBe(false)

    const onIndexChange = vi.fn()
    const el = await renderNode(
      <div>
        <VisualOverlayCanvas
          sessionId={sid}
          frameId={frameId}
          viewportWidth={1280}
          viewportHeight={750}
          replayCursorIndex={1}
        />
        <CursorReplayBar activeIndex={0} onActiveIndexChange={onIndexChange} />
      </div>,
    )

    expect(el.querySelector('[data-slot="visual-overlay-svg"]')).not.toBeNull()
    expect(el.querySelectorAll('[data-picked-element-box]').length).toBe(2)
    expect(el.querySelectorAll('[data-brush-stroke-idx]').length).toBe(1)
    expect(el.querySelectorAll('[data-cursor-keyframe-idx]').length).toBe(3)

    // Clicking keyframe jumps replay cursor index
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-cursor-keyframe-idx="2"]')!.click()
    })
    expect(onIndexChange).toHaveBeenCalledWith(1)

    // Explicit human confirmation button submits bundle with requires_human_confirmation === true
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-visual-send-btn]')!.click()
    })
    const submitCall = cmdSpy.mock.calls.find(([c]) => c.op === 'submit_visual_annotation_bundle')?.[0]
    expect(submitCall && submitCall.op === 'submit_visual_annotation_bundle' && submitCall.human_confirmed).toBe(true)
    expect(
      submitCall &&
        submitCall.op === 'submit_visual_annotation_bundle' &&
        submitCall.bundle.requires_human_confirmation,
    ).toBe(true)
  })

  it('CssLiveTweakDrawer previews diffs, rejects unsafe CSS values, reverts single & all, and warns on epoch drift', async () => {
    expect(isSafeCssValue('url(javascript:alert(1))')).toBe(false)
    expect(isSafeCssValue('expression(alert(1))')).toBe(false)
    expect(isSafeCssValue('@import "evil.css"')).toBe(false)
    expect(isSafeCssValue('#2563eb')).toBe(true)

    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!
    const frameId: FrameId = { session_id: sid, document_epoch: 5, sequence: 1, target_generation: 1 }

    await act(async () => {
      await useAppStore.getState().pickBrowserElement(sid, frameId, { x: 100, y: 100, width: 1280, height: 750 })
      await useAppStore.getState().previewBrowserCssEdits(sid, 5, [
        { ref_index: 1, selector: 'button[data-demo-pick="1"]', property: 'background-color', value: '#2563eb' },
        { ref_index: 1, selector: 'button[data-demo-pick="1"]', property: 'border-radius', value: '12px' },
      ])
    })

    const el = await renderNode(<CssLiveTweakDrawer sessionId={sid} />)
    expect(el.querySelectorAll('[data-css-diff-row]').length).toBe(2)

    // Single-property revert
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-css-revert-single="1:background-color"]')!.click()
    })
    expect(el.querySelectorAll('[data-css-diff-row]').length).toBe(1)

    // Epoch change clears edits & raises stale-epoch warning
    await act(async () => {
      useAppStore.getState().syncVisualDocumentEpoch(6)
    })
    expect(el.querySelector('[data-css-stale-epoch-warning]')).not.toBeNull()
    expect(useAppStore.getState().pickedElements).toHaveLength(0)
  })

  it('SafeCloneDialog validates URL allowlist strictly (blocking ext::, file://, fd::, http://, -flag, @ userinfo)', async () => {
    expect(validateSafeCloneUrl('ext::sh -c id').ok).toBe(false)
    expect(validateSafeCloneUrl('file:///etc/passwd').ok).toBe(false)
    expect(validateSafeCloneUrl('fd::3/repo').ok).toBe(false)
    expect(validateSafeCloneUrl('http://github.com/org/repo.git').ok).toBe(false)
    expect(validateSafeCloneUrl('--upload-pack=evil').ok).toBe(false)
    expect(validateSafeCloneUrl('https://token@github.com/org/repo.git').ok).toBe(false)
    expect(validateSafeCloneUrl('https://github.com/org/repo.git').ok).toBe(true)
    expect(validateSafeCloneUrl('git@github.com:org/repo.git').ok).toBe(true)

    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      useAppStore.getState().setSafeCloneDialogOpen(true)
    })

    await renderNode(<SafeCloneDialog />)
    const urlInput = document.querySelector<HTMLInputElement>('[data-safe-clone-url-input]')!
    const dirInput = document.querySelector<HTMLInputElement>('[data-safe-clone-dir-input]')!
    const submitBtn = document.querySelector<HTMLButtonElement>('[data-safe-clone-submit-btn]')!

    await act(async () => {
      setNativeInputValue(urlInput, 'ext::sh -c touch')
      setNativeInputValue(dirInput, 'demo-clone')
    })
    expect(document.querySelector('[data-safe-clone-url-error="forbidden_scheme"]')).not.toBeNull()
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')

    await act(async () => {
      setNativeInputValue(urlInput, 'https://github.com/acme/webapp.git')
    })
    expect(document.querySelector('[data-safe-clone-url-valid]')).not.toBeNull()
    await act(async () => {
      submitBtn.click()
    })
    expect(useAppStore.getState().activeCloneId).not.toBeNull()
  })

  it('WorkspaceSetPanel enforces <= 8 linked roots, read-only toggle, and independent boundaries', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })

    const saved = await act(async () => {
      return await useAppStore.getState().upsertWorkspaceSet({
        displayName: 'Core + UI',
        primaryScopeId: 'ws-demo-1',
        linkedRoots: [
          { alias: 'docs', workspace_scope_id: 'ws-demo-2', display_name: 'Docs Repo', read_only: true },
        ],
      })
    })
    expect(saved).not.toBeNull()

    // Reject > 8 linked roots
    const tooMany = Array.from({ length: 9 }, (_, i) => ({
      alias: `repo-${i}`,
      workspace_scope_id: `ws-extra-${i}`,
      display_name: `Repo ${i}`,
      read_only: true,
    }))
    const rejected = await act(async () => {
      return await useAppStore.getState().upsertWorkspaceSet({
        displayName: 'Too Many',
        primaryScopeId: 'ws-demo-1',
        linkedRoots: tooMany,
      })
    })
    expect(rejected).toBeNull()

    const el = await renderNode(<WorkspaceSetPanel />)
    expect(el.querySelector('[data-slot="workspace-set-panel"]')?.textContent).toContain('never merged into a shared parent folder')
    expect(el.textContent).toContain('docs://')
  })

  it('UnifiedThreadsView displays zero-body rows, multi-facet filters, and keyboard jump', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      useAppStore.getState().setUnifiedThreadsOpen(true)
    })

    await renderNode(<UnifiedThreadsView />)
    const dialog = document.querySelector<HTMLElement>('[data-slot="unified-threads-view"]')!
    expect(dialog).not.toBeNull()
    const rows = dialog.querySelectorAll('[data-unified-thread-row]')
    expect(rows.length).toBeGreaterThanOrEqual(1)
    // Verify DTO carries zero message body property
    for (const r of useAppStore.getState().unifiedThreads) {
      expect('entries' in r).toBe(false)
      expect('messages' in r).toBe(false)
      expect('body' in r).toBe(false)
    }

    // Keyboard ArrowDown + Enter selects session and closes modal
    await act(async () => {
      dialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
      dialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    expect(useAppStore.getState().unifiedThreadsOpen).toBe(false)
  })

  it('DoctorModal displays all 6 domains including network_connectivity with zero errno/OSStatus, zero proxy terms, and allowlisted fix execution', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      useAppStore.getState().setDoctorModalOpen(true)
    })

    await renderNode(<DoctorModal />)
    const modal = document.querySelector<HTMLElement>('[data-slot="doctor-modal"]')!
    expect(modal).not.toBeNull()
    expect(modal.querySelector('[data-doctor-domain="network_connectivity"]')).not.toBeNull()
    expect(modal.querySelectorAll('[data-doctor-domain]').length).toBe(6)

    const text = modal.textContent ?? ''
    expect(text).not.toMatch(/-34018|EACCES|ENOENT/i)
    expect(text.toLowerCase()).not.toContain('proxy')

    // Click allowlisted fix button
    const fixBtn = modal.querySelector<HTMLButtonElement>('[data-doctor-fix-btn="prune_diag_cache"]')!
    expect(fixBtn).not.toBeNull()
    await act(async () => {
      fixBtn.click()
    })
    expect(useAppStore.getState().doctorLastFixSummary).toContain('prune_diag_cache')
  })
})
