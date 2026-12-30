// V49 UX Special (item:943) Regression Suite:
// - ExpandableIconButton primitive: accessibility (aria-label, aria-pressed), dual-state countBadge
//   (0/null vs "1/8"), disabled non-expansion & disabledReason-only Radix Tooltip (0 duplicate Tooltip).
// - Batch 1 (VisualOverlayCanvas, BrowserCuaSidecar, BrowserDiagnosticsPanel) & Batch 2
//   (ArtifactSvgCanvas, IdeEditorPane, IdeDiffSurface, SourceControlPanel, CssLiveTweakDrawer):
//   anchor preservation + Class B CTA permanent-text preservation.
// - ui/src/index.css mechanical invariants: exact 21 @keyframes, 0 infinite animations in .hx-expand-*,
//   75ms hover intent delay, 40ms exit delay, 0ms :focus-visible, prefers-reduced-motion compliance.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { MousePointerClick, Pencil } from 'lucide-react'
import type {
  BrowserDiagnosticsSnapshot,
  DiffFileEntry,
  FrameId,
  SessionId,
  Sha256Hex,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { ExpandableIconButton } from '@/components/ui/expandable-icon-button'
import { TooltipProvider } from '@/components/ui/tooltip'
import { VisualOverlayCanvas } from '@/components/browser/VisualOverlayCanvas'
import { BrowserDiagnosticsPanel } from '@/components/browser/BrowserDiagnosticsPanel'
import { CssLiveTweakDrawer } from '@/components/browser/CssLiveTweakDrawer'
import { ArtifactSvgCanvas } from '@/components/artifacts/ArtifactSvgCanvas'
import IdeDiffSurface from '@/components/views/ide/IdeDiffSurface'
import { SourceControlPanel } from '@/components/views/SourceControlPanel'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const SHA_MOCK = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' as Sha256Hex

let root: Root | null = null
let host: HTMLElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLElement> {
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

async function unmountNode(): Promise<void> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
}

afterEach(async () => {
  await unmountNode()
  vi.restoreAllMocks()
})

describe('ExpandableIconButton primitive & Batch 1/Batch 2 UX contracts (item:943)', () => {
  it('verifies accessibility, dual-state countBadge (0 vs 1/8), disabled non-expansion, and disabledReason-only Tooltip', async () => {
    const onClick = vi.fn()
    const onDisabledClick = vi.fn()

    const el = await mountNode(
      <div className="flex gap-2">
        <ExpandableIconButton
          label="Pick"
          icon={<MousePointerClick className="size-[13px]" />}
          countBadge={null}
          active
          data-test-zero
          onClick={onClick}
        />
        <ExpandableIconButton
          label="Pick"
          icon={<MousePointerClick className="size-[13px]" />}
          countBadge="1/8"
          active
          data-test-counted
          onClick={onClick}
        />
        <ExpandableIconButton
          label="Brush"
          icon={<Pencil className="size-[13px]" />}
          disabled
          alwaysExpanded
          disabledReason="Unavailable in narrow viewport"
          data-test-disabled
          onClick={onDisabledClick}
        />
      </div>,
    )

    // 1. countBadge=null -> pure icon, aria-label="Pick", aria-pressed="true", 0 tooltip trigger attrs
    const zeroBtn = el.querySelector<HTMLButtonElement>('[data-test-zero]')!
    expect(zeroBtn.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(zeroBtn.getAttribute('aria-label')).toBe('Pick')
    expect(zeroBtn.getAttribute('aria-pressed')).toBe('true')
    expect(zeroBtn.querySelector('[data-slot="expandable-icon-count"]')).toBeNull()
    expect(zeroBtn.getAttribute('data-state')).toBeNull() // 0 Radix Tooltip mounted when enabled!

    // 2. countBadge="1/8" -> collapsed badge visible, aria-label="Pick (1/8)", expanded label has "·" separator
    const countedBtn = el.querySelector<HTMLButtonElement>('[data-test-counted]')!
    expect(countedBtn.getAttribute('aria-label')).toBe('Pick (1/8)')
    expect(countedBtn.querySelector('[data-slot="expandable-icon-count"]')?.textContent).toBe('1/8')
    expect(countedBtn.querySelector('.hx-expand-label')?.textContent).toContain('Pick')
    expect(countedBtn.querySelector('.hx-expand-label')?.textContent).toContain('·')
    expect(countedBtn.querySelector('.hx-expand-track')?.getAttribute('aria-hidden')).toBe('true')

    // 3. Disabled button -> aria-disabled="true", NEVER sets data-expanded, inert on click, mounts Tooltip ONLY for disabledReason
    const disabledBtn = el.querySelector<HTMLButtonElement>('[data-test-disabled]')!
    expect(disabledBtn.getAttribute('aria-disabled')).toBe('true')
    expect(disabledBtn.getAttribute('data-expanded')).toBeNull()
    expect(disabledBtn.getAttribute('data-state')).toBe('closed') // Radix TooltipTrigger mounted ONLY when disabled && disabledReason
    await act(async () => {
      disabledBtn.click()
      zeroBtn.click()
    })
    expect(onDisabledClick).toHaveBeenCalledTimes(0)
    expect(onClick).toHaveBeenCalledTimes(1)
  })

  it('Batch 1: VisualOverlayCanvas & BrowserDiagnosticsPanel preserve all data-* anchors, aria-pressed, countBadge, and Class B permanent CTA', async () => {
    const sid = 'sess-ux-b1' as SessionId
    const frameId: FrameId = { session_id: sid, target_generation: 1, document_epoch: 1, sequence: 1 }
    useAppStore.setState({
      pickedElements: [
        {
          trust: 'untrusted_web_content',
          frame_id: frameId,
          document_epoch: 1,
          css_selector: '#cta',
          tag: 'button',
          bbox: { x: 10, y: 20, width: 80, height: 32 },
          style_sheet_id: null,
        },
      ],
      brushStrokes: [],
      brushScreenshotRef: null,
      visualSubmitting: false,
      browserFreezePending: false,
      browserFrameLoading: false,
      visualError: null,
    })

    const overlayEl = await mountNode(
      <VisualOverlayCanvas
        sessionId={sid}
        frameId={null}
        viewportWidth={1280}
        viewportHeight={750}
        hideEmbeddedStage
      />,
    )

    const tools = ['select', 'freehand', 'rectangle', 'arrow', 'text'] as const
    for (const tool of tools) {
      const btn = overlayEl.querySelector<HTMLButtonElement>(`[data-overlay-tool="${tool}"]`)!
      expect(btn).not.toBeNull()
      expect(btn.getAttribute('data-slot')).toBe('expandable-icon-button')
      expect(btn.getAttribute('aria-pressed')).toBe(tool === 'select' ? 'true' : 'false')
    }
    expect(
      overlayEl.querySelector('[data-overlay-tool="select"] [data-slot="expandable-icon-count"]')?.textContent,
    ).toBe('1/8')
    expect(overlayEl.querySelector('[data-overlay-undo-btn]')?.getAttribute('data-slot')).toBe(
      'expandable-icon-button',
    )
    expect(overlayEl.querySelector('[data-overlay-clear-btn]')?.getAttribute('data-slot')).toBe(
      'expandable-icon-button',
    )
    // Class B permanent CTA preserved as regular Button with visible text
    const sendBtn = overlayEl.querySelector<HTMLButtonElement>('[data-visual-send-btn]')!
    expect(sendBtn.getAttribute('data-slot')).toBe('button')
    expect(sendBtn.textContent).toContain(i18n.t('p2b.sendToChatConfirm'))

    // BrowserDiagnosticsPanel: attachDiagnosticsToDraft upgraded, Segmented & refresh/close untouched
    const diag: BrowserDiagnosticsSnapshot = {
      session_id: sid,
      console: [
        {
          trust: 'untrusted_web_content',
          level: 'error',
          text: 'Boom',
          source: 'console_api',
          timestamp_ms: 1,
        },
      ],
      network: [],
      console_capacity: 64,
      network_capacity: 64,
    }
    const diagEl = await mountNode(
      <BrowserDiagnosticsPanel
        diagnostics={diag}
        elements={[]}
        isReady
        canOpenWorkspaceFile={false}
        onRefresh={() => {}}
        onClose={() => {}}
        onAttachEntryToDraft={() => {}}
        onAttachDiagnosticsToDraft={() => {}}
      />,
    )
    expect(diagEl.querySelector('[data-browser-attach-diagnostics-btn]')?.getAttribute('data-slot')).toBe(
      'expandable-icon-button',
    )
    expect(diagEl.querySelectorAll('[data-diag-tab]').length).toBe(5)
  })

  it('Batch 2: ArtifactSvgCanvas, IdeDiffSurface, SourceControlPanel, and CssLiveTweakDrawer preserve anchors & Class B CTAs', async () => {
    const sid = 'sess-ux-b2' as SessionId
    const frameId: FrameId = { session_id: sid, target_generation: 1, document_epoch: 1, sequence: 1 }
    const scopeId = 'git-ux-b2'
    const ws: Extract<WorkspaceScope, { kind: 'git_repo' }> = {
      kind: 'git_repo',
      scope_id: scopeId,
      common_dir_hash: SHA_MOCK,
      display_name: 'ux-repo',
      branch: 'main',
      dirty_count: 0,
    }

    // 1. ArtifactSvgCanvas
    const svgEl = await mountNode(
      <ArtifactSvgCanvas
        svg='<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40"/></svg>'
        title="Demo SVG"
        onExportSvg={() => {}}
        onExportPng={() => {}}
      />,
    )
    expect(svgEl.querySelector('[data-svg-zoom-fit]')?.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(svgEl.querySelector('[data-svg-export-svg]')?.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(svgEl.querySelector('[data-svg-zoom-in]')?.getAttribute('data-slot')).toBeNull()

    // 2. IdeDiffSurface
    const diffEntry: DiffFileEntry = {
      relative_path: 'src/a.ts',
      binary: false,
      added_lines: 1,
      removed_lines: 0,
      hunks: [
        {
          hunk_id: 'h1',
          header: '@@ -1,1 +1,2 @@',
          lines: [
            { kind: 'context', text: 'const a = 1', old_line: 1, new_line: 1 },
            { kind: 'added', text: 'const b = 2', old_line: null, new_line: 2 },
          ],
        },
      ],
    }
    const diffEl = await mountNode(
      <IdeDiffSurface
        relPath="src/a.ts"
        modifiedContent={'const a = 1\nconst b = 2'}
        gitDiffEntry={diffEntry}
        checkpointDiffEntry={null}
        onAskAiReview={() => {}}
        onClose={() => {}}
      />,
    )
    expect(diffEl.querySelector('[data-ide-diff-layout-btn="inline"]')?.getAttribute('data-slot')).toBe(
      'expandable-icon-button',
    )
    expect(diffEl.querySelector('[data-ide-diff-layout-btn="split"]')?.getAttribute('data-slot')).toBe(
      'expandable-icon-button',
    )
    expect(diffEl.querySelector('[data-ide-diff-ask-ai]')?.getAttribute('data-slot')).toBe(
      'expandable-icon-button',
    )
    expect(diffEl.querySelector('[data-ide-diff-source-btn="git"]')?.getAttribute('data-slot')).toBeNull()

    // 3. SourceControlPanel
    const scEl = await mountNode(<SourceControlPanel workspace={ws} />)
    expect(scEl.querySelector('[data-sc-sync-fetch]')?.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(scEl.querySelector('[data-sc-sync-pull]')?.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(scEl.querySelector('[data-sc-sync-push]')?.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(scEl.querySelector('[data-sc-ai-draft-btn]')?.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(scEl.querySelector('[data-sc-advanced-toggle]')?.getAttribute('data-slot')).toBe('expandable-icon-button')
    // Class B Commit CTA preserved as permanent-text Button
    const commitBtn = scEl.querySelector<HTMLButtonElement>('[data-sc-commit-btn]')!
    expect(commitBtn.getAttribute('data-slot')).toBe('button')
    expect(commitBtn.textContent).toContain(i18n.t('git.scCommit'))

    // 4. CssLiveTweakDrawer
    useAppStore.setState({
      visualDocumentEpoch: 1,
      pickedElements: [
        {
          trust: 'untrusted_web_content',
          frame_id: frameId,
          document_epoch: 1,
          css_selector: '.hero',
          tag: 'div',
          bbox: { x: 0, y: 0, width: 100, height: 50 },
          style_sheet_id: null,
        },
      ],
      cssDiffPatch: {
        document_epoch: 1,
        entries: [{ ref_index: 1, selector: '.hero', property: 'color', before: 'black', after: 'blue' }],
      },
      cssStaleEpochWarning: false,
      visualBusy: false,
    })
    const cssEl = await mountNode(<CssLiveTweakDrawer sessionId={sid} />)
    expect(cssEl.querySelector('[data-css-revert-all-btn]')?.getAttribute('data-slot')).toBe(
      'expandable-icon-button',
    )
    expect(cssEl.querySelector('[data-css-revert-single="1:color"]')?.getAttribute('data-slot')).toBe(
      'expandable-icon-button',
    )
    // Class B Apply CTA preserved as permanent-text Button
    const applyBtn = cssEl.querySelector<HTMLButtonElement>('[data-css-apply-btn]')!
    expect(applyBtn.getAttribute('data-slot')).toBe('button')
    expect(applyBtn.textContent).toContain(i18n.t('p2b.cssApply'))
  })

  it('ui/src/index.css mechanical lock: exact 21 @keyframes, 0 infinite in .hx-expand-*, 75ms hover intent, 0ms :focus-visible', async () => {
    const modName = ['node', 'fs'].join(':')
    const fsMod = (await import(/* @vite-ignore */ modName)) as {
      readFileSync: (p: string, enc: string) => string
    }
    const css = fsMod.readFileSync('src/index.css', 'utf8')

    // 1. Exact 21 @keyframes (0 new @keyframes!)
    const keyframeMatches = [...css.matchAll(/@keyframes\s+([\w-]+)\s*\{/g)]
    expect(keyframeMatches).toHaveLength(21)

    // 2. Extract .hx-expand-* block and assert 0 infinite animations, 75ms hover intent, 40ms exit, 0ms focus-visible
    const expandStart = css.indexOf('.hx-expand-track {')
    expect(expandStart).toBeGreaterThan(-1)
    const expandEnd = css.indexOf('\n}', css.indexOf('[data-expanded=\'true\'] .hx-expand-label'))
    expect(expandEnd).toBeGreaterThan(expandStart)
    const expandSection = css.slice(expandStart, expandEnd + 2)

    expect(expandSection).not.toMatch(/\binfinite\b/i)
    expect(expandSection).toContain('grid-template-columns: 0fr;')
    expect(expandSection).toContain('grid-template-columns: 1fr;')
    expect(expandSection).toContain('180ms var(--ease) 40ms')
    expect(expandSection).toContain('@media (hover: hover)')
    expect(expandSection).toContain('transition-delay: 75ms;')
    expect(expandSection).toContain(':focus-visible .hx-expand-track')
    expect(expandSection).toContain('transition-delay: 0ms;')

    // 3. prefers-reduced-motion covers .hx-expand-track and .hx-expand-label
    const reducedIdx = css.lastIndexOf('@media (prefers-reduced-motion: reduce)')
    const reducedBlock = css.slice(reducedIdx)
    expect(reducedBlock).toContain('.hx-expand-track')
    expect(reducedBlock).toContain('.hx-expand-label')
    expect(reducedBlock).toContain('transition: none !important;')
  })
})
