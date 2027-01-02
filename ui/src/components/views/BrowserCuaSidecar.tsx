// View 4: Wave 2A Built-in Debugging & CSP-Immune Visual Annotation Browser + Non-Preemptive CUA Sidecar
// (interaction.md §3.4 + UX-AUDIT-DEMO §3 + W2-QA-FIX-UI B1b/B1c).
// - Strict 48px (h-12) minimalist top bar: Back / Forward / Reload + URL + Annotate (alt+mod+E) +
//   DevTools diagnostics (alt+mod+I) + Full-width + Close (always calls close_browser_session).
// - Never fabricates a fake session ID ('sess-browser-default' is banned): pauses all browser RPCs
//   when no active real session exists.
// - Fetches real PNG frames via bounded `read_browser_frame_chunk` -> Blob URL bound exclusively to
//   `<img data-browser-frame-img>`, with 1:1 CSS viewport `<svg data-slot="browser-overlay">` projection.
// - Never renders hardcoded demo checkout previews in real Tauri mode or when session is closed/errored.
// - Optional secondary Git & PR tab ONLY when workspace.kind === 'git_repo' (100% hidden otherwise).
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type {
  BrowserAnnotationDraft,
  BrowserSessionLifecycleState,
  ElementAnnotation,
  FrameId,
  ImagePoint,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  BROWSER_INACTIVE_RELEASE_MS,
  type BrowserNavKeyCompat,
} from '@/stores/browserCuaSlice'
import { bindingFor, isComposingEvent } from '@/keymap'
import { toastOk } from '@/toast'
import {
  DEFAULT_BROWSER_VIEWPORT,
  downsampleDragPoints,
  frameCssDimensions,
  mapOverlayClickToCssPixel,
  mapOverlayPointToImagePointClamped,
} from '@/lib/browserViewport'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { formatProtocolErrorMessage, isFileUrlString } from '@/lib/formatProtocolError'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { ExpandableIconButton } from '@/components/ui/expandable-icon-button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Badge } from '@/components/ui/badge'
import { Card } from '@/components/ui/card'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'
import { Dot } from '@/components/ui/dot'
import { ShortcutKbd } from '@/components/ui/kbd'
import { InlineError } from '@/components/ui/inline-error'
import { Spinner } from '@/components/ui/spinner'
import { CuaStopAckStrip } from './CuaStopAckStrip'
import { WorktreeGitHubPanel } from './WorktreeGitHubPanel'
import {
  BrowserDiagnosticsPanel,
  type BrowserDiagnosticsElementItem,
} from '@/components/browser/BrowserDiagnosticsPanel'
import {
  VisualOverlayCanvas,
  VisualOverlaySvgLayer,
  type OverlayTool,
} from '@/components/browser/VisualOverlayCanvas'
import { CssLiveTweakDrawer } from '@/components/browser/CssLiveTweakDrawer'
import { CursorReplayBar } from '@/components/browser/CursorReplayBar'
import { countBrowserDiagnosticIssues } from '@/stores/adeP0Slice'

const WHEEL_THROTTLE_MS = 60

const BROWSER_NAV_KEY_MAP: Readonly<Record<string, BrowserNavKeyCompat>> = {
  ArrowDown: 'arrow_down',
  ArrowUp: 'arrow_up',
  ArrowLeft: 'arrow_left',
  ArrowRight: 'arrow_right',
  Enter: 'enter',
  Escape: 'escape',
  Tab: 'tab',
  ' ': 'space',
  Backspace: 'backspace',
}

interface DemoPreviewElement {
  id: string
  label: string
  cssSelector: string
  domSnippet: string
  bbox: { x: number; y: number; width: number; height: number }
}

interface OverlayPin {
  id: number
  /** Discrete integer CSS pixel index on the current frame (`[0, frameW - 1]`). */
  x: number
  /** Discrete integer CSS pixel index on the current frame (`[0, frameH - 1]`). */
  y: number
  bbox: { x: number; y: number; width: number; height: number }
  selector: string
  domSnippet: string
}

// Offline DemoTransport interactive target helpers ONLY (STRICTLY never rendered in real Tauri mode
// or when browserLifecycle !== 'ready').
const DEMO_PREVIEW_ELEMENTS: DemoPreviewElement[] = [
  {
    id: 'email-input',
    label: 'Receipt Email Field',
    cssSelector: 'input#billing-email',
    domSnippet: '<input id="billing-email" type="email" aria-invalid="true" />',
    bbox: { x: 48, y: 64, width: 260, height: 34 },
  },
  {
    id: 'checkout-btn',
    label: 'Primary Checkout CTA',
    cssSelector: 'button[data-testid="checkout-submit"]',
    domSnippet: '<button data-testid="checkout-submit" class="btn-primary">Pay $42.00</button>',
    bbox: { x: 48, y: 120, width: 180, height: 38 },
  },
  {
    id: 'error-banner',
    label: 'Payment Validation Alert',
    cssSelector: 'div[role="alert"].checkout-err',
    domSnippet: '<div role="alert" class="checkout-err">HTTP 422: coupon code expired</div>',
    bbox: { x: 48, y: 184, width: 320, height: 42 },
  },
]

function lifecycleBadgeMeta(
  state: BrowserSessionLifecycleState,
  opts: {
    annotateMode: boolean
    screencastActive: boolean | null
    shouldStreamLive: boolean
    isAboutBlankOrigin: boolean
  },
  t: (k: string) => string,
): { dot: 'on' | 'info' | 'warn' | 'err' | 'off'; label: string; streamState: 'live' | 'frozen' | 'paused' | 'other' } {
  switch (state) {
    case 'ready':
      if (opts.annotateMode) {
        return { dot: 'info', label: t('browser.streamFrozenAnnotating'), streamState: 'frozen' }
      }
      if (opts.screencastActive === false || (opts.screencastActive === null && !opts.shouldStreamLive && !opts.isAboutBlankOrigin)) {
        return { dot: 'warn', label: t('browser.streamPaused'), streamState: 'paused' }
      }
      return { dot: 'on', label: t('browser.stateReady'), streamState: 'live' }
    case 'opening':
      return { dot: 'info', label: t('browser.stateOpening'), streamState: 'other' }
    case 'closing':
      return { dot: 'warn', label: t('browser.stateClosing'), streamState: 'other' }
    case 'quarantined_cleanup_unconfirmed':
      return { dot: 'err', label: t('browser.stateQuarantined'), streamState: 'other' }
    case 'closed':
      return { dot: 'off', label: t('browser.stateClosed'), streamState: 'other' }
  }
}

export function BrowserCuaSidecar({ isVisible = true }: { isVisible?: boolean } = {}) {
  const { t } = useTranslation()
  const clientMode = useAppStore((s) => s.client.mode)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const snapshots = useAppStore((s) => s.snapshots)
  const sidecarTab = useAppStore((s) => s.sidecarTab)
  const setSidecarTab = useAppStore((s) => s.setSidecarTab)
  const browserUrl = useAppStore((s) => s.browserUrl)
  const setBrowserUrl = useAppStore((s) => s.setBrowserUrl)
  const annotateMode = useAppStore((s) => s.browserAnnotateMode)
  const toggleAnnotate = useAppStore((s) => s.toggleBrowserAnnotateMode)
  const setAnnotate = useAppStore((s) => s.setBrowserAnnotateMode)
  const devToolsOpen = useAppStore((s) => s.browserDevToolsOpen)
  const toggleDevTools = useAppStore((s) => s.toggleBrowserDevTools)
  const fullWidth = useAppStore((s) => s.sidecarFullWidth)
  const toggleFullWidth = useAppStore((s) => s.toggleSidecarFullWidth)
  const setSidecarOpen = useAppStore((s) => s.setSidecarOpen)
  const browserLifecycle = useAppStore((s) => s.browserLifecycle)
  const browserScreencastActive = useAppStore((s) => s.browserScreencastActive)
  const browserAttemptGen = useAppStore((s) => s.browserAttemptGen)
  const browserNavigatedInGen = useAppStore((s) => s.browserNavigatedInGen)
  const browserClosingPending = useAppStore((s) => s.browserClosingPending)
  const browserFrame = useAppStore((s) => s.browserFrame)
  const browserFrameBlobUrl = useAppStore((s) => s.browserFrameBlobUrl)
  const browserFrameLoading = useAppStore((s) => s.browserFrameLoading)
  const browserFrameError = useAppStore((s) => s.browserFrameError)
  const browserLastOpenError = useAppStore((s) => s.browserLastOpenError)
  const browserNavigationNotice = useAppStore((s) => s.browserNavigationNotice)
  const setBrowserNavigationNotice = useAppStore((s) => s.setBrowserNavigationNotice)
  const clearBrowserNavigationNotice = useAppStore((s) => s.clearBrowserNavigationNotice)
  const setBrowserSurfaceVisible = useAppStore((s) => s.setBrowserSurfaceVisible)
  const browserFrameResetSeq = useAppStore((s) => s.browserFrameResetSeq)
  const browserDiagnostics = useAppStore((s) => s.browserDiagnostics)
  const syncVisualDocumentEpoch = useAppStore((s) => s.syncVisualDocumentEpoch)
  const openBrowserSession = useAppStore((s) => s.openBrowserSession)
  const closeBrowserSession = useAppStore((s) => s.closeBrowserSession)
  const setBrowserScreencastActive = useAppStore((s) => s.setBrowserScreencastActive)
  const freezeBrowserForAnnotation = useAppStore((s) => s.freezeBrowserForAnnotation)
  const navigateBrowser = useAppStore((s) => s.navigateBrowser)
  const captureBrowserFrame = useAppStore((s) => s.captureBrowserFrame)
  const fetchBrowserFrameBlob = useAppStore((s) => s.fetchBrowserFrameBlob)
  const refreshBrowserDiagnostics = useAppStore((s) => s.refreshBrowserDiagnostics)
  const annotateBrowserElement = useAppStore((s) => s.annotateBrowserElement)
  const dispatchBrowserInput = useAppStore((s) => s.dispatchBrowserInput)
  const registerBrowserFrameSurface = useAppStore((s) => s.registerBrowserFrameSurface)
  const ackBrowserFrameBlobRendered = useAppStore((s) => s.ackBrowserFrameBlobRendered)
  const releaseInactiveBrowserResources = useAppStore((s) => s.releaseInactiveBrowserResources)
  const attachElementAnnotation = useAppStore((s) => s.attachElementAnnotation)
  const insertComposerText = useAppStore((s) => s.insertComposerText)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const cuaSnapshot = useAppStore((s) => s.cuaSnapshot)
  const cuaError = useAppStore((s) => s.cuaError)
  const lastCuaStopAck = useAppStore((s) => s.lastCuaStopAck)
  const lastCuaStopSource = useAppStore((s) => s.lastCuaStopSource)
  const emergencyStopCua = useAppStore((s) => s.emergencyStopCua)
  const controlCuaRun = useAppStore((s) => s.controlCuaRun)
  const clearCuaError = useAppStore((s) => s.clearCuaError)
  const clearLastCuaStopAck = useAppStore((s) => s.clearLastCuaStopAck)

  const workspace = activeSessionId
    ? (snapshots[activeSessionId]?.summary.workspace ?? { kind: 'unbound' as const })
    : { kind: 'unbound' as const }
  const isGitRepo = workspace.kind === 'git_repo'
  const effectiveTab: 'browser' | 'git' = isGitRepo && sidecarTab === 'git' ? 'git' : 'browser'
  const isReady = Boolean(activeSessionId) && browserLifecycle === 'ready'
  const isReopenBusy = browserLifecycle === 'opening' || browserLifecycle === 'closing' || browserClosingPending
  const isDemoMode = clientMode === 'demo'

  const [history, setHistory] = useState<string[]>([])
  const [historyIdx, setHistoryIdx] = useState(-1)
  const [urlDraft, setUrlDraft] = useState(browserUrl)
  const [loading, setLoading] = useState(false)
  const [stoppingCua, setStoppingCua] = useState(false)
  const [hoveredId, setHoveredId] = useState<string | null>(null)
  const [selectedEl, setSelectedEl] = useState<DemoPreviewElement | null>(null)
  const [pendingDraft, setPendingDraft] = useState<BrowserAnnotationDraft | null>(null)
  const [pins, setPins] = useState<OverlayPin[]>([])
  const [note, setNote] = useState('')
  const annotateNoteRef = useRef<HTMLInputElement | null>(null)
  const frameStageRef = useRef<HTMLDivElement | null>(null)
  const browserFrameRef = useRef(browserFrame)
  useLayoutEffect(() => {
    browserFrameRef.current = browserFrame
  }, [browserFrame])
  const lastWheelDispatchAtRef = useRef<number>(0)
  const liveOverlayDragRef = useRef<{
    pointerId: number
    startX: number
    startY: number
    moved: boolean
    startDocumentEpoch: number
    startTargetGeneration: number
    imagePoints: ImagePoint[]
    overlayPoints: Array<{ x: number; y: number }>
  } | null>(null)
  const [liveDragPreviewPoints, setLiveDragPreviewPoints] = useState<Array<{ x: number; y: number }>>([])
  const dragPreviewRafRef = useRef<number | null>(null)
  const suppressNextOverlayClickRef = useRef(false)
  const [pageInputDraft, setPageInputDraft] = useState('')
  const [replayCursorIdx, setReplayCursorIdx] = useState(0)
  const [overlayTool, setOverlayTool] = useState<OverlayTool>('select')
  const [overlayTextLabel, setOverlayTextLabel] = useState('')
  const [brokenBlobUrl, setBrokenBlobUrl] = useState<string | null>(null)
  const [documentHidden, setDocumentHidden] = useState<boolean>(
    () => typeof document !== 'undefined' && document.visibilityState === 'hidden',
  )
  const prevAnnotateModeRef = useRef(false)
  const lastScreencastKeyRef = useRef<string | null>(null)
  const releasedWhileHiddenRef = useRef(false)
  const openedSessionRef = useRef<{ sessionId: string; gen: number } | null>(null)

  useEffect(() => registerBrowserFrameSurface(), [registerBrowserFrameSurface])

  useEffect(() => {
    setBrowserSurfaceVisible(isVisible)
    return () => {
      setBrowserSurfaceVisible(false)
    }
  }, [isVisible, setBrowserSurfaceVisible])

  useEffect(() => {
    if (typeof document === 'undefined') return
    const onVis = () => {
      const hidden = document.visibilityState === 'hidden'
      setDocumentHidden(hidden)
      if (hidden) ackBrowserFrameBlobRendered(null)
    }
    document.addEventListener('visibilitychange', onVis)
    return () => document.removeEventListener('visibilitychange', onVis)
  }, [ackBrowserFrameBlobRendered])

  // INV-V47F6-07 (D16.3): Immediately revoke queued frame Blobs when Browser tab is hidden,
  // and release active frame Blob + diagnostics if left hidden for > 15s; re-hydrate on return.
  useEffect(() => {
    if (!isVisible) {
      ackBrowserFrameBlobRendered(null)
      const timer = setTimeout(() => {
        releasedWhileHiddenRef.current = true
        releaseInactiveBrowserResources()
      }, BROWSER_INACTIVE_RELEASE_MS)
      return () => clearTimeout(timer)
    }
    if (
      releasedWhileHiddenRef.current &&
      isReady &&
      activeSessionId &&
      browserFrame &&
      !browserFrameBlobUrl &&
      browserFrame.png_byte_len > 0
    ) {
      releasedWhileHiddenRef.current = false
      void fetchBrowserFrameBlob(activeSessionId, browserFrame)
    } else if (browserFrameBlobUrl) {
      releasedWhileHiddenRef.current = false
    }
    return undefined
  }, [
    isVisible,
    isReady,
    activeSessionId,
    browserFrame,
    browserFrameBlobUrl,
    ackBrowserFrameBlobRendered,
    releaseInactiveBrowserResources,
    fetchBrowserFrameBlob,
  ])

  // Lifecycle invariant (W2-QA-FIX-UI B1 + V481 §4):
  // - NEVER fabricate a fake session ID ('sess-browser-default' is banned by daemon UUIDv7 validation).
  // - Gate initial openBrowserSession on `isVisible` so opening directly into Diff (or switching
  //   away immediately) never races a hidden browser cold-launch.
  // - Preserve keepalive session when toggling `isVisible` false, and ALWAYS close_browser_session
  //   on unmount, activeSessionId switch, or activeSessionId -> null.
  useEffect(() => {
    if (!activeSessionId || !isVisible) return
    const cur = useAppStore.getState()
    if (
      cur.browserSessionId === activeSessionId &&
      (cur.browserLifecycle === 'opening' || cur.browserLifecycle === 'ready')
    ) {
      openedSessionRef.current = { sessionId: activeSessionId, gen: cur.browserAttemptGen }
      return
    }
    void openBrowserSession(activeSessionId, DEFAULT_BROWSER_VIEWPORT)
    openedSessionRef.current = {
      sessionId: activeSessionId,
      gen: useAppStore.getState().browserAttemptGen,
    }
  }, [activeSessionId, isVisible, openBrowserSession])

  useEffect(() => {
    if (!activeSessionId) {
      openedSessionRef.current = null
      void closeBrowserSession()
      return
    }
    return () => {
      const opened = openedSessionRef.current
      if (opened && opened.sessionId === activeSessionId) {
        openedSessionRef.current = null
        void closeBrowserSession(activeSessionId, opened.gen)
      }
    }
  }, [activeSessionId, closeBrowserSession])

  // Clear local overlay pins & pending annotation drafts whenever navigation, reopen, close,
  // or session switch invalidates the previous frame surface.
  const frameResetKey = `${browserFrameResetSeq}:${activeSessionId ?? ''}`
  const [syncedFrameResetKey, setSyncedFrameResetKey] = useState(frameResetKey)
  if (frameResetKey !== syncedFrameResetKey) {
    setSyncedFrameResetKey(frameResetKey)
    setPins([])
    setPendingDraft(null)
    setSelectedEl(null)
    setNote('')
    setLiveDragPreviewPoints([])
  }

  const cancelDragPreviewRaf = () => {
    if (dragPreviewRafRef.current !== null) {
      if (typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(dragPreviewRafRef.current)
      }
      dragPreviewRafRef.current = null
    }
  }

  useEffect(() => {
    liveOverlayDragRef.current = null
    cancelDragPreviewRaf()
  }, [frameResetKey, annotateMode])

  useEffect(() => () => cancelDragPreviewRaf(), [])

  useEffect(() => {
    if (devToolsOpen && activeSessionId && browserLifecycle === 'ready') {
      void refreshBrowserDiagnostics(activeSessionId)
    }
  }, [devToolsOpen, activeSessionId, browserLifecycle, refreshBrowserDiagnostics])

  const activeFrameDocEpoch = browserFrame?.frame_id.document_epoch ?? null
  useEffect(() => {
    if (activeFrameDocEpoch !== null) {
      syncVisualDocumentEpoch(activeFrameDocEpoch)
    }
  }, [activeFrameDocEpoch, syncVisualDocumentEpoch])

  const { width: viewportWidth, height: viewportHeight } = frameCssDimensions(browserFrame)

  const activeFrameId = (): FrameId | null => browserFrame?.frame_id ?? null

  const ensureReadySession = async (opts?: { deferInitialCapture?: boolean }): Promise<boolean> => {
    if (!activeSessionId) return false
    const cur = useAppStore.getState()
    if (cur.browserLifecycle === 'ready' && cur.browserSessionId === activeSessionId) {
      return true
    }
    await openBrowserSession(activeSessionId, DEFAULT_BROWSER_VIEWPORT, opts)
    const after = useAppStore.getState()
    return after.browserLifecycle === 'ready' && after.browserSessionId === activeSessionId
  }

  const navigate = async (raw: string) => {
    if (!activeSessionId) return
    const nextUrl = raw.trim() || 'http://localhost:1420/demo-app'
    const prevUrl = browserUrl
    const prevDraft = urlDraft
    if (isFileUrlString(nextUrl)) {
      if (isReady) {
        await navigateBrowser(activeSessionId, { kind: 'navigate', url: nextUrl })
      } else {
        setBrowserNavigationNotice(t('errors.browserFileUrlBlocked'))
      }
      setBrowserUrl(prevUrl)
      setUrlDraft(prevDraft)
      return
    }
    setBrowserUrl(nextUrl)
    setUrlDraft(nextUrl)
    setLoading(true)
    try {
      const ready = await ensureReadySession({ deferInitialCapture: true })
      if (!ready) {
        setBrowserUrl(prevUrl)
        setUrlDraft(prevDraft)
        return
      }
      const ok = await navigateBrowser(activeSessionId, { kind: 'navigate', url: nextUrl })
      if (ok) {
        const nextHist = [...history.slice(0, historyIdx + 1), nextUrl]
        setHistory(nextHist)
        setHistoryIdx(nextHist.length - 1)
      } else {
        setBrowserUrl(prevUrl)
        setUrlDraft(prevDraft)
      }
    } finally {
      setLoading(false)
    }
  }

  const goBack = async () => {
    if (!activeSessionId || !isReady || historyIdx <= 0) return
    const prevIdx = historyIdx
    const prevUrl = browserUrl
    const prevDraft = urlDraft
    const next = historyIdx - 1
    const ok = await navigateBrowser(activeSessionId, { kind: 'back' })
    if (ok) {
      setHistoryIdx(next)
      setBrowserUrl(history[next])
      setUrlDraft(history[next])
    } else {
      setHistoryIdx(prevIdx)
      setBrowserUrl(prevUrl)
      setUrlDraft(prevDraft)
    }
  }

  const goForward = async () => {
    if (!activeSessionId || !isReady || historyIdx >= history.length - 1) return
    const prevIdx = historyIdx
    const prevUrl = browserUrl
    const prevDraft = urlDraft
    const next = historyIdx + 1
    const ok = await navigateBrowser(activeSessionId, { kind: 'forward' })
    if (ok) {
      setHistoryIdx(next)
      setBrowserUrl(history[next])
      setUrlDraft(history[next])
    } else {
      setHistoryIdx(prevIdx)
      setBrowserUrl(prevUrl)
      setUrlDraft(prevDraft)
    }
  }

  const reload = async () => {
    if (!activeSessionId) return
    setLoading(true)
    try {
      const ready = await ensureReadySession({ deferInitialCapture: true })
      if (!ready) return
      await navigateBrowser(activeSessionId, { kind: 'reload' })
    } finally {
      setLoading(false)
    }
  }

  const recordPinFromDraft = (draft: BrowserAnnotationDraft, fallbackCssX: number, fallbackCssY: number) => {
    const b = draft.annotation.bbox
    const pinX = Math.max(0, Math.min(viewportWidth - 1, Math.floor(Number.isFinite(draft.page_x) ? draft.page_x : fallbackCssX)))
    const pinY = Math.max(0, Math.min(viewportHeight - 1, Math.floor(Number.isFinite(draft.page_y) ? draft.page_y : fallbackCssY)))
    setPins((prev) => [
      ...prev.slice(-8),
      {
        id: prev.length + 1,
        x: pinX,
        y: pinY,
        bbox: {
          x: b.x ?? Math.max(0, pinX - 40),
          y: b.y ?? Math.max(0, pinY - 16),
          width: b.width ?? 120,
          height: b.height ?? 36,
        },
        selector: draft.annotation.css_selector,
        domSnippet: draft.annotation.dom_snippet,
      },
    ])
  }

  const releaseOverlayPointerCapture = (target: SVGSVGElement, pointerId: number) => {
    try {
      if (!target.hasPointerCapture || target.hasPointerCapture(pointerId)) {
        target.releasePointerCapture?.(pointerId)
      }
    } catch {
      // Synthetic PointerEvents in test DOM may not track active pointer capture.
    }
  }

  const handleOverlayPointerDown = (e: React.PointerEvent<SVGSVGElement>) => {
    if (annotateMode) return
    suppressNextOverlayClickRef.current = false
    cancelDragPreviewRaf()
    if (e.button !== 0) {
      liveOverlayDragRef.current = null
      setLiveDragPreviewPoints([])
      return
    }
    e.preventDefault()
    const frame = browserFrameRef.current
    if (!activeSessionId || !isReady || !frame) {
      liveOverlayDragRef.current = null
      setLiveDragPreviewPoints([])
      return
    }
    const startPoint = mapOverlayPointToImagePointClamped(
      e.clientX,
      e.clientY,
      e.currentTarget.getBoundingClientRect(),
      { width: viewportWidth, height: viewportHeight },
    )
    if (!startPoint) {
      liveOverlayDragRef.current = null
      setLiveDragPreviewPoints([])
      return
    }
    try {
      e.currentTarget.setPointerCapture?.(e.pointerId)
    } catch {
      // Synthetic PointerEvents in test DOM may not support active pointer capture.
    }
    liveOverlayDragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      moved: false,
      startDocumentEpoch: frame.frame_id.document_epoch,
      startTargetGeneration: frame.frame_id.target_generation,
      imagePoints: [startPoint],
      overlayPoints: [{ x: Math.floor(startPoint.x ?? 0), y: Math.floor(startPoint.y ?? 0) }],
    }
    setLiveDragPreviewPoints([])
  }

  const handleOverlayPointerMove = (e: React.PointerEvent<SVGSVGElement>) => {
    if (annotateMode) return
    const drag = liveOverlayDragRef.current
    if (!drag || drag.pointerId !== e.pointerId) return
    if (!drag.moved && Math.hypot(e.clientX - drag.startX, e.clientY - drag.startY) >= 4) {
      drag.moved = true
      suppressNextOverlayClickRef.current = true
    }
    if (!drag.moved) return
    const pt = mapOverlayPointToImagePointClamped(
      e.clientX,
      e.clientY,
      e.currentTarget.getBoundingClientRect(),
      { width: viewportWidth, height: viewportHeight },
    )
    if (!pt) return
    const last = drag.imagePoints[drag.imagePoints.length - 1]
    if (!last || last.x !== pt.x || last.y !== pt.y || last.width !== pt.width || last.height !== pt.height) {
      drag.imagePoints.push(pt)
      drag.overlayPoints.push({ x: Math.floor(pt.x ?? 0), y: Math.floor(pt.y ?? 0) })
      if (typeof requestAnimationFrame === 'function') {
        if (dragPreviewRafRef.current === null) {
          dragPreviewRafRef.current = requestAnimationFrame(() => {
            dragPreviewRafRef.current = null
            const activeDrag = liveOverlayDragRef.current
            if (activeDrag && activeDrag.moved) {
              setLiveDragPreviewPoints([...activeDrag.overlayPoints])
            }
          })
        }
      } else {
        setLiveDragPreviewPoints([...drag.overlayPoints])
      }
    }
  }

  const handleOverlayPointerUp = (e: React.PointerEvent<SVGSVGElement>) => {
    const drag = liveOverlayDragRef.current
    if (!drag || drag.pointerId !== e.pointerId) return
    cancelDragPreviewRaf()
    liveOverlayDragRef.current = null
    setLiveDragPreviewPoints([])
    releaseOverlayPointerCapture(e.currentTarget, e.pointerId)
    if (annotateMode || !drag.moved) return

    suppressNextOverlayClickRef.current = true
    const latestFrame = browserFrameRef.current
    if (!activeSessionId || !isReady || !latestFrame) return
    if (
      latestFrame.frame_id.document_epoch !== drag.startDocumentEpoch ||
      latestFrame.frame_id.target_generation !== drag.startTargetGeneration
    ) {
      return
    }
    const endPoint = mapOverlayPointToImagePointClamped(
      e.clientX,
      e.clientY,
      e.currentTarget.getBoundingClientRect(),
      { width: viewportWidth, height: viewportHeight },
    )
    if (endPoint) {
      drag.imagePoints.push(endPoint)
    }
    const points = downsampleDragPoints(drag.imagePoints)
    if (points.length < 2) return
    frameStageRef.current?.focus({ preventScroll: true })
    void dispatchBrowserInput(activeSessionId, {
      kind: 'drag',
      frame_id: latestFrame.frame_id,
      points,
    })
  }

  const handleOverlayPointerCancel = (e: React.PointerEvent<SVGSVGElement>) => {
    const drag = liveOverlayDragRef.current
    if (!drag || drag.pointerId !== e.pointerId) return
    cancelDragPreviewRaf()
    liveOverlayDragRef.current = null
    suppressNextOverlayClickRef.current = false
    setLiveDragPreviewPoints([])
    releaseOverlayPointerCapture(e.currentTarget, e.pointerId)
  }

  const handleOverlayClick = async (e: React.MouseEvent<SVGSVGElement>) => {
    if (!annotateMode && suppressNextOverlayClickRef.current) {
      suppressNextOverlayClickRef.current = false
      return
    }
    const frameId = activeFrameId()
    if (!activeSessionId || !isReady || !frameId) return

    const hit = mapOverlayClickToCssPixel(
      e.clientX,
      e.clientY,
      e.currentTarget.getBoundingClientRect(),
      { width: viewportWidth, height: viewportHeight },
    )
    // Strictly reject letterboxing, out-of-bounds, and right/bottom boundary clicks (0 RPCs).
    if (!hit) return

    // Wire ImagePoint uses pixel-center (+0.5) to eliminate IEEE-754 downward floor drift
    // in `hex-browser/src/engine.rs`, while UI pins retain discrete integer CSS pixel indices.
    const point: ImagePoint = {
      x: hit.cssX + 0.5,
      y: hit.cssY + 0.5,
      width: hit.width,
      height: hit.height,
    }

    if (annotateMode) {
      const draft = await annotateBrowserElement(activeSessionId, frameId, point, note)
      if (draft) {
        setPendingDraft(draft)
        setSelectedEl({
          id: `pin-${draft.timestamp_ms}`,
          label: draft.name ?? draft.tag,
          cssSelector: draft.annotation.css_selector,
          domSnippet: draft.annotation.dom_snippet,
          bbox: {
            x: draft.annotation.bbox.x ?? hit.cssX,
            y: draft.annotation.bbox.y ?? hit.cssY,
            width: draft.annotation.bbox.width ?? 180,
            height: draft.annotation.bbox.height ?? 38,
          },
        })
        setNote('')
        recordPinFromDraft(draft, hit.cssX, hit.cssY)
      }
    } else {
      frameStageRef.current?.focus({ preventScroll: true })
      await dispatchBrowserInput(activeSessionId, {
        kind: 'click',
        frame_id: frameId,
        point,
      })
    }
  }

  const handleStageWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    const frameId = activeFrameId()
    if (annotateMode || !activeSessionId || !isReady || !frameId) return
    const now = Date.now()
    if (now - lastWheelDispatchAtRef.current < WHEEL_THROTTLE_MS) return
    lastWheelDispatchAtRef.current = now
    const rect = e.currentTarget.getBoundingClientRect()
    const hit =
      rect.width > 0 && rect.height > 0
        ? mapOverlayClickToCssPixel(e.clientX, e.clientY, rect, { width: viewportWidth, height: viewportHeight })
        : null
    const point: ImagePoint = hit
      ? { x: hit.cssX + 0.5, y: hit.cssY + 0.5, width: hit.width, height: hit.height }
      : {
          x: Math.floor(viewportWidth / 2) + 0.5,
          y: Math.floor(viewportHeight / 2) + 0.5,
          width: viewportWidth,
          height: viewportHeight,
        }
    void dispatchBrowserInput(activeSessionId, {
      kind: 'scroll',
      frame_id: frameId,
      point,
      delta_x: Number.isFinite(e.deltaX) ? e.deltaX : 0,
      delta_y: Number.isFinite(e.deltaY) ? e.deltaY : 0,
    })
  }

  const handleStageKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const frameId = activeFrameId()
    if (annotateMode || !activeSessionId || !isReady || !frameId) return
    if (isComposingEvent(e) || e.metaKey || e.ctrlKey || e.altKey) return
    const mappedKey = BROWSER_NAV_KEY_MAP[e.key]
    if (!mappedKey) return
    e.preventDefault()
    e.stopPropagation()
    void dispatchBrowserInput(activeSessionId, {
      kind: 'key_press',
      frame_id: frameId,
      key: mappedKey,
    })
  }

  const handleDemoElementClick = async (el: DemoPreviewElement) => {
    const frameId = activeFrameId()
    if (!activeSessionId || !isReady || !frameId || !isDemoMode) return
    const cssX = Math.max(0, Math.min(viewportWidth - 1, Math.floor(el.bbox.x + el.bbox.width / 2)))
    const cssY = Math.max(0, Math.min(viewportHeight - 1, Math.floor(el.bbox.y + el.bbox.height / 2)))
    const point: ImagePoint = {
      x: cssX + 0.5,
      y: cssY + 0.5,
      width: viewportWidth,
      height: viewportHeight,
    }
    if (annotateMode) {
      setSelectedEl(el)
      setNote('')
      const draft = await annotateBrowserElement(activeSessionId, frameId, point, '')
      if (draft) {
        setPendingDraft(draft)
        recordPinFromDraft(draft, cssX, cssY)
      }
    } else {
      frameStageRef.current?.focus({ preventScroll: true })
      await dispatchBrowserInput(activeSessionId, {
        kind: 'click',
        frame_id: frameId,
        point,
      })
    }
  }

  const insertAnnotation = () => {
    if (!selectedEl && !pendingDraft) return
    const frameId = activeFrameId()
    const annotation: ElementAnnotation = pendingDraft
      ? {
          ...pendingDraft.annotation,
          user_note: note.trim() || pendingDraft.annotation.user_note,
        }
      : {
          trust: 'untrusted_web_content',
          url: browserUrl,
          css_selector: selectedEl!.cssSelector,
          fallback_locator: selectedEl!.label,
          dom_snippet: selectedEl!.domSnippet,
          bbox: selectedEl!.bbox,
          viewport_dpr: typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1,
          cropped_png_ref: null,
          user_note: note.trim() || selectedEl!.label,
          document_epoch: frameId?.document_epoch ?? 1,
          frame_seq: frameId?.sequence ?? 1,
        }
    // Strictly inserts untrusted web reference into View 1 composer; NEVER auto-sends.
    attachElementAnnotation(annotation)
    setActiveView('chat')
    setSelectedEl(null)
    setPendingDraft(null)
    setNote('')
    setAnnotate(false)
    toastOk(t('browser.annotateInserted'))
  }

  const sendDevToolsToAgent = (summary: string, selector: string, snippet: string) => {
    const frameId = activeFrameId()
    const annotation: ElementAnnotation = {
      trust: 'untrusted_web_content',
      url: browserUrl,
      css_selector: selector,
      fallback_locator: 'devtools-entry',
      dom_snippet: snippet,
      bbox: { x: 0, y: 0, width: 0, height: 0 },
      viewport_dpr: 1,
      cropped_png_ref: null,
      user_note: summary,
      document_epoch: frameId?.document_epoch ?? 1,
      frame_seq: frameId?.sequence ?? 1,
    }
    attachElementAnnotation(annotation)
    insertComposerText(t('browser.diagnosePrefix', { summary }))
    setActiveView('chat')
    toastOk(t('browser.devtoolsSent'))
  }

  const handleCloseSidecar = () => {
    setSidecarOpen(false)
  }

  const trimmedOrigin = browserFrame?.origin?.trim() ?? ''
  const hasNavigatedInGen = browserNavigatedInGen === browserAttemptGen
  const isInitialAboutBlankLanding =
    !hasNavigatedInGen &&
    (!browserFrame ||
      !trimmedOrigin ||
      trimmedOrigin === 'about:blank' ||
      trimmedOrigin === 'null')
  const shouldStreamLive = Boolean(
    isReady && activeSessionId && !annotateMode && isVisible && !documentHidden && !isInitialAboutBlankLanding,
  )

  // INV-V45-09 + INV-V46-UI-03: Entering annotation mode serially pauses screencast, captures a crisp PNG,
  // and finishes Blob/SHA-256 hydration under `browserFreezePending` so brush/pick never drift.
  useEffect(() => {
    const wasAnnotating = prevAnnotateModeRef.current
    prevAnnotateModeRef.current = annotateMode
    if (annotateMode && !wasAnnotating && isReady && activeSessionId && !isInitialAboutBlankLanding) {
      lastScreencastKeyRef.current = `${activeSessionId}:${browserAttemptGen}:0`
      void freezeBrowserForAnnotation(activeSessionId)
    }
  }, [annotateMode, isReady, activeSessionId, browserAttemptGen, isInitialAboutBlankLanding, freezeBrowserForAnnotation])

  // INV-V45-10 + INV-V46-UI-03: Declarative live-stream synchronizer with static-page unfreeze retry (120ms):
  // - Only caches `lastScreencastKeyRef` after the RPC succeeds (never poisons on transient conflict)
  // - Hiding/switching away from browser tab stops screencast (0% background CPU)
  useEffect(() => {
    if (!isReady || !activeSessionId) {
      lastScreencastKeyRef.current = null
      return
    }
    const syncKey = `${activeSessionId}:${browserAttemptGen}:${shouldStreamLive ? '1' : '0'}`
    if (lastScreencastKeyRef.current === syncKey) return
    if (
      !shouldStreamLive &&
      ((isInitialAboutBlankLanding && browserScreencastActive !== true) ||
        browserScreencastActive === false)
    ) {
      lastScreencastKeyRef.current = syncKey
      return
    }
    let cancelled = false
    let retryTimer: ReturnType<typeof setTimeout> | null = null
    const runSync = async (allowRetry: boolean) => {
      const ok = await setBrowserScreencastActive(activeSessionId, shouldStreamLive)
      if (cancelled) return
      if (ok) {
        lastScreencastKeyRef.current = syncKey
        return
      }
      if (allowRetry) {
        retryTimer = setTimeout(() => {
          retryTimer = null
          if (!cancelled) void runSync(false)
        }, 120)
      }
    }
    void runSync(true)
    return () => {
      cancelled = true
      if (retryTimer !== null) clearTimeout(retryTimer)
    }
  }, [
    isReady,
    activeSessionId,
    browserAttemptGen,
    shouldStreamLive,
    isInitialAboutBlankLanding,
    browserScreencastActive,
    setBrowserScreencastActive,
  ])

  const lifecycleMeta = lifecycleBadgeMeta(
    browserLifecycle,
    {
      annotateMode,
      screencastActive: browserScreencastActive,
      shouldStreamLive,
      isAboutBlankOrigin: isInitialAboutBlankLanding,
    },
    t,
  )
  const diagnosticIssueCount = countBrowserDiagnosticIssues(browserDiagnostics)
  const diagElements: BrowserDiagnosticsElementItem[] =
    pins.length > 0
      ? pins.map((pin) => ({
          id: `pin-${pin.id}`,
          label: t('browser.annotatedPinLabel', { n: pin.id }),
          selector: pin.selector,
          domSnippet: pin.domSnippet,
        }))
      : isDemoMode && isReady
        ? DEMO_PREVIEW_ELEMENTS.map((el) => ({
            id: el.id,
            label: el.label,
            selector: el.cssSelector,
            domSnippet: el.domSnippet,
          }))
        : []

  const handleOpenDiagnosticFileInIde = (relPath: string, line?: number) => {
    if (!activeSessionId || workspace.kind === 'unbound') return
    void openWorkspaceFile(activeSessionId, workspace.scope_id, relPath, line)
  }

  const handleAttachDiagnosticsToDraft = (formattedBlock: string) => {
    // INV-ADE-15: inserts bounded untrusted diagnostic data ONLY into composer draft.
    // Strictly 0 sendMessage calls, 0 tool invocations, 0 auto-approvals.
    insertComposerText(formattedBlock)
    setActiveView('chat')
    toastOk(t('browser.devtoolsSent'))
  }

  const headerOriginLabel =
    trimmedOrigin || (browserNavigatedInGen === browserAttemptGen ? browserUrl : 'about:blank')
  const isFrameImgBroken = Boolean(browserFrameBlobUrl && brokenBlobUrl === browserFrameBlobUrl)

  const handleVisualBundleSentToDraft = () => {
    const st = useAppStore.getState()
    const elemCount = st.pickedElements.length
    const strokeCount = st.brushStrokes.length
    const cssCount = st.cssDiffPatch?.entries?.length ?? 0
    const frameId = st.browserFrame?.frame_id ?? activeFrameId()
    const firstEl = st.pickedElements[0]
    const summaryText = t('browser.visualBundleSentDraft', {
      url: trimmedOrigin || browserUrl,
      elements: elemCount,
      strokes: strokeCount,
      css: cssCount,
    })
    const annotation: ElementAnnotation = {
      trust: 'untrusted_web_content',
      url: trimmedOrigin || browserUrl,
      css_selector: firstEl?.css_selector ?? 'body',
      fallback_locator: firstEl ? `${firstEl.tag}#1` : 'visual-overlay-bundle',
      dom_snippet: firstEl ? `<${firstEl.tag}>${firstEl.css_selector}</${firstEl.tag}>` : '',
      bbox: firstEl?.bbox ?? { x: 0, y: 0, width: viewportWidth, height: viewportHeight },
      viewport_dpr: typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1,
      cropped_png_ref: st.brushScreenshotRef ?? null,
      user_note: summaryText,
      document_epoch: st.visualDocumentEpoch ?? frameId?.document_epoch ?? 1,
      frame_seq: frameId?.sequence ?? 1,
    }
    attachElementAnnotation(annotation)
    insertComposerText(summaryText)
    setActiveView('chat')
    toastOk(t('browser.annotateInserted'))
  }

  return (
    <section
      data-slot="browser-sidecar"
      aria-label={t('browser.title')}
      className="flex h-full min-w-0 flex-col bg-page text-ink"
    >
      {/* Strict 48px (h-12) minimalist top bar */}
      <header
        data-slot="browser-topbar"
        className="flex h-12 shrink-0 items-center gap-1.5 border-b border-line bg-surface px-2.5"
      >
        <IconButton
          label={t('browser.back')}
          size="sm"
          disabled={!isReady || historyIdx <= 0}
          onClick={() => void goBack()}
        >
          <Icon name="arrow-left" size={14} />
        </IconButton>
        <IconButton
          label={t('browser.forward')}
          size="sm"
          disabled={!isReady || historyIdx >= history.length - 1}
          onClick={() => void goForward()}
        >
          <Icon name="arrow-right" size={14} />
        </IconButton>
        <IconButton
          label={t('browser.reload')}
          size="sm"
          disabled={!activeSessionId}
          loading={loading}
          onClick={() => void reload()}
        >
          <Icon name="refresh" size={14} />
        </IconButton>

        <form
          className="min-w-0 flex-1"
          onSubmit={(e) => {
            e.preventDefault()
            void navigate(urlDraft)
          }}
        >
          <Input
            data-browser-url-input
            aria-label={t('browser.urlPlaceholder')}
            disabled={!activeSessionId}
            value={urlDraft}
            onChange={(e) => setUrlDraft(e.target.value)}
            placeholder={t('browser.urlPlaceholder')}
            className="h-7 font-mono text-[12px]"
          />
        </form>

        <IconButton
          label={t('browser.annotate')}
          action="toggleElementAnnotate"
          size="sm"
          on={annotateMode}
          disabled={!isReady}
          data-browser-annotate-toggle
          onClick={toggleAnnotate}
        >
          <Icon name="crosshair" size={14} />
        </IconButton>
        <div className="relative inline-flex shrink-0">
          <IconButton
            label={t('browser.devtools')}
            action="toggleDevTools"
            size="sm"
            on={devToolsOpen}
            disabled={!activeSessionId}
            data-browser-devtools-toggle
            onClick={toggleDevTools}
          >
            <Icon name="terminal" size={14} />
          </IconButton>
          {diagnosticIssueCount > 0 && activeSessionId && (
            <span
              data-browser-diagnostics-badge
              className="pointer-events-none absolute -top-1 -right-1 inline-flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-red-tint px-1 font-mono text-[9.5px] font-semibold text-red-ink tabular-nums"
            >
              {diagnosticIssueCount > 99 ? '99+' : diagnosticIssueCount}
            </span>
          )}
        </div>
        <IconButton
          label={fullWidth ? t('browser.exitFullWidth') : t('browser.fullWidth')}
          action="toggleSidecarFullWidth"
          size="sm"
          on={fullWidth}
          onClick={toggleFullWidth}
        >
          <Icon name={fullWidth ? 'columns' : 'expand'} size={14} />
        </IconButton>
        <IconButton
          label={t('common.close')}
          action="toggleBrowserSidecar"
          size="sm"
          data-browser-close-btn
          onClick={handleCloseSidecar}
        >
          <Icon name="close" size={14} />
        </IconButton>
      </header>

      {/* Optional View 4 tab switcher — 100% hidden unless workspace.kind === 'git_repo' */}
      {isGitRepo && (
        <div
          data-slot="sidecar-mode-bar"
          className="flex shrink-0 items-center justify-between border-b border-line-soft bg-page px-3 py-1.5"
        >
          <Segmented
            value={effectiveTab}
            onValueChange={(v) => setSidecarTab(v === 'git' ? 'git' : 'browser')}
            aria-label={t('browser.title')}
          >
            <SegmentedItem value="browser" data-sidecar-tab="browser">
              {t('browser.tabBrowser')}
            </SegmentedItem>
            <SegmentedItem value="git" data-sidecar-tab="git">
              {t('browser.tabGit')}
            </SegmentedItem>
          </Segmented>
          <span className="truncate font-mono text-[11px] text-ink-3" data-sidecar-workspace-name>
            {readableWorkspaceName(workspace, t('chat.workspaceBoundLabel'))}
          </span>
        </div>
      )}

      {/* Sidecar Non-Preemptive CUA Status & Four-State Emergency Stop Receipt (P1-4 exclusive CUA host when open) */}
      {((cuaSnapshot && cuaSnapshot.state !== 'idle') || lastCuaStopAck || cuaError) && (
        <div
          data-slot="sidecar-cua-bar"
          className={[
            'flex shrink-0 flex-col gap-2 border-b border-line bg-surface px-3 py-2',
            cuaSnapshot?.state === 'human_takeover' ? 'ring-1 ring-primary ring-inset' : '',
          ].join(' ')}
        >
          {cuaSnapshot && cuaSnapshot.state !== 'idle' && (
            <div className="flex flex-wrap items-center gap-2 text-[12px]">
              <Icon
                name={cuaSnapshot.target.kind === 'builtin_browser' ? 'web' : 'computer'}
                size={13}
                className="text-ink-2"
              />
              <Badge variant="neutral" data-sidecar-cua-state={cuaSnapshot.state}>
                <Dot
                  tone={
                    cuaSnapshot.state === 'running_background' || cuaSnapshot.state === 'human_takeover'
                      ? 'info'
                      : cuaSnapshot.state === 'paused_for_decision'
                        ? 'warn'
                        : cuaSnapshot.state === 'aborted'
                          ? 'err'
                          : 'on'
                  }
                  pulse={cuaSnapshot.state === 'running_background' || cuaSnapshot.state === 'human_takeover'}
                />
                {cuaSnapshot.state === 'running_background'
                  ? t('cua.stateRunning')
                  : cuaSnapshot.state === 'paused_for_decision'
                    ? t('cua.statePaused')
                    : cuaSnapshot.state === 'human_takeover'
                      ? t('cua.stateTakeover')
                      : cuaSnapshot.state === 'aborted'
                        ? t('cua.stateAborted')
                        : t('cua.stateCompleted')}
              </Badge>
              <span className="min-w-0 flex-1 truncate text-ink-2">{cuaSnapshot.status_summary}</span>
              <div className="flex shrink-0 items-center gap-1.5">
                {cuaSnapshot.state === 'running_background' && (
                  <Button
                    size="xs"
                    variant="danger"
                    loading={stoppingCua}
                    data-sidecar-cua-stop
                    onClick={async () => {
                      if (stoppingCua) return
                      setStoppingCua(true)
                      try {
                        await emergencyStopCua()
                      } finally {
                        setStoppingCua(false)
                      }
                    }}
                  >
                    <Icon name="pause" size={12} />
                    {t('cua.emergencyStop')}
                    <ShortcutKbd binding={bindingFor('pauseCua')} />
                  </Button>
                )}
                {cuaSnapshot.state === 'paused_for_decision' && (
                  <>
                    <Button size="xs" variant="primary" onClick={() => void controlCuaRun('resume')}>
                      {t('cua.resume')}
                    </Button>
                    <Button size="xs" onClick={() => void controlCuaRun('take_over')}>
                      {t('cua.takeOver')}
                    </Button>
                    <Button size="xs" variant="ghost" className="text-red-ink" onClick={() => void controlCuaRun('terminate')}>
                      {t('cua.terminate')}
                    </Button>
                  </>
                )}
                {cuaSnapshot.state === 'human_takeover' && (
                  <>
                    <Button size="xs" variant="primary" onClick={() => void controlCuaRun('hand_back_to_agent')}>
                      {t('cua.handBack')}
                    </Button>
                    <Button size="xs" variant="ghost" className="text-red-ink" onClick={() => void controlCuaRun('terminate')}>
                      {t('cua.terminate')}
                    </Button>
                  </>
                )}
              </div>
            </div>
          )}

          {lastCuaStopAck && (
            <CuaStopAckStrip
              ack={lastCuaStopAck}
              source={lastCuaStopSource}
              onDismiss={clearLastCuaStopAck}
            />
          )}

          {cuaError && (
            <InlineError
              data-sidecar-cua-error
              title={formatProtocolErrorMessage(cuaError)}
              code={cuaError.code}
              details={cuaError.details}
              actions={
                <Button size="xs" variant="ghost" onClick={clearCuaError}>
                  {t('common.close')}
                </Button>
              }
            />
          )}
        </div>
      )}

      {effectiveTab === 'git' && isGitRepo ? (
        <div className="min-h-0 flex-1 overflow-auto p-4">
          <WorktreeGitHubPanel workspace={workspace} />
        </div>
      ) : !activeSessionId ? (
        /* W2-QA-FIX-UI (B1): No active real session — pause all browser RPCs & show honest prompt */
        <div className="flex min-h-0 flex-1 items-center justify-center p-6" data-slot="browser-no-session">
          <Card className="flex max-w-[360px] flex-col items-center gap-3 p-5 text-center">
            <span className="grid size-10 place-items-center rounded-[var(--r-card)] bg-inset text-ink-2">
              <Icon name="web" size={18} />
            </span>
            <div className="text-[13.5px] font-semibold text-ink">{t('browser.noSessionTitle')}</div>
            <p className="text-[12px] leading-[1.5] text-ink-2">{t('browser.noSessionHint')}</p>
            <div className="flex flex-wrap items-center justify-center gap-2 pt-1">
              <Button
                size="xs"
                variant="primary"
                data-browser-start-chat-btn
                onClick={() => void createNewSession()}
              >
                <Icon name="plus" size={12} />
                {t('browser.startChatAction')}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                onClick={() => setActiveView('chat')}
              >
                {t('sidebar.navChat')}
              </Button>
            </div>
          </Card>
        </div>
      ) : (
        <>
          {/* Browser Frame & Host-Side Transparent SVG Overlay */}
          <div className="relative flex min-h-0 flex-1 flex-col overflow-auto p-4">
            <div className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2">
              <span className="flex items-center gap-1.5">
                <Icon name="web" size={14} className="text-ink-3" />
                <Badge
                  variant="neutral"
                  data-browser-lifecycle={browserLifecycle}
                  data-browser-stream-state={lifecycleMeta.streamState}
                >
                  <Dot tone={lifecycleMeta.dot} />
                  {lifecycleMeta.label}
                </Badge>
                {browserFrame && isReady && (
                  <span className="font-mono text-[11px] text-ink-3 tabular-nums" data-browser-frame-meta>
                    {t('browser.frameInfo', {
                      width: viewportWidth,
                      height: viewportHeight,
                      seq: browserFrame.frame_id.sequence,
                    })}
                  </span>
                )}
              </span>
              <div className="flex items-center gap-1.5">
                {annotateMode && isReady && (
                  <Badge variant="neutral">
                    <Dot tone="info" />
                    {t('browser.annotateActive')}
                  </Badge>
                )}
                {isReady && lifecycleMeta.streamState === 'paused' && !annotateMode && (
                  <ExpandableIconButton
                    size="xs"
                    variant="default"
                    label={t('browser.resumeStreamAction')}
                    icon={<Icon name="refresh" size={12} />}
                    data-browser-resume-stream-btn
                    onClick={() => void setBrowserScreencastActive(activeSessionId, true)}
                  />
                )}
                {isReady ? (
                  <ExpandableIconButton
                    size="xs"
                    variant="ghost"
                    label={t('browser.captureFrame')}
                    icon={<Icon name="refresh" size={12} />}
                    data-browser-capture-btn
                    onClick={() => void captureBrowserFrame(activeSessionId)}
                  />
                ) : (
                  <ExpandableIconButton
                    size="xs"
                    variant="default"
                    label={t('browser.reopenAction')}
                    icon={<Icon name="refresh" size={12} />}
                    data-browser-reopen-btn
                    disabled={isReopenBusy}
                    onClick={() => void openBrowserSession(activeSessionId, DEFAULT_BROWSER_VIEWPORT)}
                  />
                )}
              </div>
            </div>

            {annotateMode && isReady && (
              <p className="mb-3 text-[12px] text-accent-ink">{t('browser.overlayHint')}</p>
            )}

            <Card className="relative flex flex-col gap-3 p-4" data-browser-canvas>
              <div className="flex items-center justify-between border-b border-line-soft pb-2">
                <span className="truncate font-mono text-[11.5px] text-ink-3" data-browser-origin-label>
                  {headerOriginLabel}
                </span>
                <Badge variant="line" data-browser-preview-badge>
                  {t('browser.previewBadge')}
                </Badge>
              </div>

              {browserNavigationNotice && (
                <div
                  role="status"
                  data-browser-file-url-guidance
                  className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
                >
                  <span className="flex min-w-0 flex-1 items-start gap-1.5">
                    <Icon name="warn" size={13} className="mt-0.5 shrink-0 text-orange-ink" />
                    <span className="min-w-0 break-words leading-relaxed">{browserNavigationNotice}</span>
                  </span>
                  <Button
                    size="xs"
                    variant="ghost"
                    data-browser-dismiss-notice-btn
                    onClick={clearBrowserNavigationNotice}
                  >
                    {t('common.close')}
                  </Button>
                </div>
              )}

              {/* R3 real-machine QA tail fix: reopened session lands safely on about:blank while keeping prior URL in bar.
                  Never silently auto-navigate; show explicit gentle prompt to press Enter or click Load. */}
              {isReady &&
                isInitialAboutBlankLanding &&
                urlDraft.trim().length > 0 &&
                urlDraft.trim() !== 'about:blank' && (
                  <div
                    role="status"
                    data-browser-about-blank-hint
                    className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
                  >
                    <span className="flex min-w-0 items-center gap-1.5">
                      <Icon name="info" size={13} className="shrink-0 text-ink-3" />
                      <span className="truncate">{t('browser.newSessionReadyPressEnter')}</span>
                    </span>
                    <Button
                      size="xs"
                      variant="default"
                      data-browser-load-current-btn
                      onClick={() => void navigate(urlDraft)}
                    >
                      {t('browser.loadCurrentAddress')}
                    </Button>
                  </div>
                )}

              {!isReady ? (
                /* Honest non-ready state: zero hardcoded checkout previews, clear Reopen/Retry action */
                <div
                  data-slot="browser-empty-state"
                  className="flex min-h-[200px] flex-col items-center justify-center gap-2.5 rounded-[var(--r-sm)] bg-canvas px-4 py-8 text-center ring-1 ring-line"
                >
                  {browserLifecycle === 'opening' ? (
                    <>
                      <Spinner size={18} />
                      <div className="text-[13px] font-medium text-ink">{t('browser.stateOpening')}</div>
                    </>
                  ) : browserLifecycle === 'closing' || browserClosingPending ? (
                    <>
                      <Spinner size={18} />
                      <div className="text-[13px] font-medium text-ink">{t('browser.stateClosing')}</div>
                    </>
                  ) : (
                    <>
                      <Icon name="web" size={20} className="text-ink-3" />
                      <div className="text-[13px] font-medium text-ink">
                        {browserLastOpenError ?? t('browser.closedEmptyHint')}
                      </div>
                      <Button
                        size="xs"
                        variant="primary"
                        data-browser-reopen-btn
                        disabled={isReopenBusy}
                        onClick={() => void openBrowserSession(activeSessionId, DEFAULT_BROWSER_VIEWPORT)}
                      >
                        <Icon name="refresh" size={12} />
                        {t('browser.reopenAction')}
                      </Button>
                    </>
                  )}
                </div>
              ) : (
                <>
                  {/* Captured Real Frame (PNG/JPEG) + 1:1 CSS Viewport Host-Side Transparent SVG Overlay */}
                  <div
                    ref={frameStageRef}
                    tabIndex={0}
                    data-slot="browser-frame-stage"
                    onDragStart={(e) => e.preventDefault()}
                    onClick={() => {
                      if (!annotateMode) frameStageRef.current?.focus({ preventScroll: true })
                    }}
                    onWheel={handleStageWheel}
                    onKeyDown={handleStageKeyDown}
                    style={{ aspectRatio: `${viewportWidth} / ${viewportHeight}` }}
                    className="relative w-full overflow-hidden rounded-[var(--r-sm)] bg-canvas ring-1 ring-line outline-none select-none touch-none focus-visible:ring-2 focus-visible:ring-[var(--accent)]"
                  >
                    {browserFrameBlobUrl && !isFrameImgBroken ? (
                      <img
                        data-browser-frame-img
                        src={browserFrameBlobUrl}
                        alt={headerOriginLabel}
                        draggable={false}
                        onLoad={() => ackBrowserFrameBlobRendered(browserFrameBlobUrl)}
                        onError={() => {
                          setBrokenBlobUrl(browserFrameBlobUrl)
                          if (activeSessionId && browserFrame) {
                            void fetchBrowserFrameBlob(activeSessionId, browserFrame)
                          }
                        }}
                        className="block h-full w-full object-contain select-none"
                      />
                    ) : browserFrameLoading ? (
                      <div
                        data-slot="browser-frame-loading"
                        className="flex h-full w-full flex-col items-center justify-center gap-2 text-[12px] text-ink-2"
                      >
                        <Spinner size={18} />
                        <span>{t('browser.frameLoading')}</span>
                      </div>
                    ) : browserFrameError || isFrameImgBroken ? (
                      <div
                        data-slot="browser-frame-error"
                        className="flex h-full w-full flex-col items-center justify-center gap-2 px-4 text-center text-[12px] text-red-ink"
                      >
                        <Icon name="warn" size={18} />
                        <span>{browserFrameError ?? t('browser.frameLoadFailed')}</span>
                        {browserFrame && (
                          <Button
                            size="xs"
                            variant="default"
                            data-browser-retry-btn
                            onClick={() => {
                              setBrokenBlobUrl(null)
                              void fetchBrowserFrameBlob(activeSessionId, browserFrame)
                            }}
                          >
                            {t('common.retry')}
                          </Button>
                        )}
                      </div>
                    ) : (
                      <div
                        data-slot="browser-frame-empty"
                        className="flex h-full w-full flex-col items-center justify-center gap-2 px-4 text-center text-[12px] text-ink-3"
                      >
                        <span>{t('browser.frameEmpty')}</span>
                        <Button
                          size="xs"
                          variant="default"
                          onClick={() => void captureBrowserFrame(activeSessionId)}
                        >
                          {t('browser.captureFrame')}
                        </Button>
                      </div>
                    )}

                    {/* Transparent Host-Side SVG Annotation Overlay (strictly aligned with current frame CSS bounds) */}
                    {browserFrame && (
                      <svg
                        data-slot="browser-overlay"
                        data-annotate-active={annotateMode ? 'true' : 'false'}
                        viewBox={`0 0 ${viewportWidth} ${viewportHeight}`}
                        preserveAspectRatio="xMidYMid meet"
                        role="img"
                        aria-label={t('browser.overlayHint')}
                        onDragStart={(e) => e.preventDefault()}
                        onPointerDown={handleOverlayPointerDown}
                        onPointerMove={handleOverlayPointerMove}
                        onPointerUp={handleOverlayPointerUp}
                        onPointerCancel={handleOverlayPointerCancel}
                        onClick={(e) => void handleOverlayClick(e)}
                        className={[
                          'absolute inset-0 h-full w-full select-none touch-none',
                          annotateMode ? 'z-20 cursor-crosshair' : 'z-10 cursor-pointer',
                        ].join(' ')}
                      >
                        {!annotateMode && liveDragPreviewPoints.length >= 2 && (
                          <polyline
                            data-live-drag-preview
                            points={liveDragPreviewPoints.map((p) => `${p.x},${p.y}`).join(' ')}
                            fill="none"
                            stroke="var(--accent)"
                            strokeWidth={2}
                            strokeLinecap="round"
                            strokeLinejoin="round"
                            strokeOpacity={0.75}
                            pointerEvents="none"
                          />
                        )}
                        {pins.map((pin) => (
                          <g
                            key={pin.id}
                            data-overlay-pin={pin.id}
                            data-pin-x={pin.x}
                            data-pin-y={pin.y}
                          >
                            <rect
                              x={pin.bbox.x}
                              y={pin.bbox.y}
                              width={Math.min(pin.bbox.width, Math.max(1, viewportWidth - pin.bbox.x))}
                              height={Math.min(pin.bbox.height, Math.max(1, viewportHeight - pin.bbox.y))}
                              rx={6}
                              fill="var(--accent-tint)"
                              fillOpacity={0.35}
                              stroke="var(--accent)"
                              strokeWidth={2}
                            />
                            <circle cx={pin.x} cy={pin.y} r={12} fill="var(--accent-strong)" />
                            <text
                              x={pin.x}
                              y={pin.y + 4}
                              textAnchor="middle"
                              fontSize={11}
                              fontWeight={600}
                              fill="white"
                            >
                              {pin.id}
                            </text>
                          </g>
                        ))}
                      </svg>
                    )}

                    {/* V42-P1-1: Layer P2-B VisualOverlayCanvas SVG directly over <img data-browser-frame-img> */}
                    {annotateMode && browserFrame && activeSessionId && (
                      <VisualOverlaySvgLayer
                        sessionId={activeSessionId}
                        frameId={activeFrameId()}
                        viewportWidth={viewportWidth}
                        viewportHeight={viewportHeight}
                        tool={overlayTool}
                        textLabel={overlayTextLabel}
                        onTextLabelConsumed={() => setOverlayTextLabel('')}
                        replayCursorIndex={replayCursorIdx}
                        className="absolute inset-0 z-30 h-full w-full cursor-crosshair select-none"
                      />
                    )}
                  </div>

                  {/* Offline DemoTransport interactive element targets ONLY (NEVER rendered in real Tauri mode) */}
                  {isDemoMode && browserFrame && (
                    <div
                      data-slot="demo-preview-targets"
                      className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5"
                    >
                      {DEMO_PREVIEW_ELEMENTS.map((el) => {
                        const isHovered = annotateMode && hoveredId === el.id
                        const isSelected = selectedEl?.id === el.id
                        return (
                          <button
                            key={el.id}
                            type="button"
                            data-preview-element={el.id}
                            onMouseEnter={() => setHoveredId(el.id)}
                            onMouseLeave={() => setHoveredId((prev) => (prev === el.id ? null : prev))}
                            onClick={() => void handleDemoElementClick(el)}
                            className={[
                              'hx-focus flex flex-col items-start gap-0.5 rounded-[var(--r-sm)] bg-surface px-3 py-1.5 text-left transition-colors',
                              annotateMode ? 'cursor-crosshair' : 'cursor-pointer',
                              isHovered || isSelected ? 'ring-2 ring-primary' : 'ring-1 ring-line',
                            ].join(' ')}
                          >
                            <span className="text-[12.5px] font-medium text-ink">{el.label}</span>
                            <code className="font-mono text-[11px] text-ink-3">{el.cssSelector}</code>
                          </button>
                        )
                      })}
                    </div>
                  )}

                  {/* Interactive text input dispatch (active when ready and not annotating) */}
                  {!annotateMode && browserFrame && (
                    <form
                      className="flex items-center gap-1.5"
                      onSubmit={(e) => {
                        e.preventDefault()
                        const text = pageInputDraft.trim()
                        if (!text) return
                        void dispatchBrowserInput(activeSessionId, {
                          kind: 'insert_text',
                          frame_id: browserFrame.frame_id,
                          text,
                        })
                        setPageInputDraft('')
                      }}
                    >
                      <Input
                        data-browser-text-input
                        value={pageInputDraft}
                        onChange={(e) => setPageInputDraft(e.target.value)}
                        placeholder={t('browser.inputPlaceholder')}
                        aria-label={t('browser.inputPlaceholder')}
                        className="h-7 flex-1 text-[12px]"
                      />
                      <Button size="xs" type="submit" disabled={!pageInputDraft.trim()} data-browser-text-submit>
                        {t('browser.sendInput')}
                      </Button>
                    </form>
                  )}

                  {annotateMode && (selectedEl || pendingDraft) && (
                    <div
                      data-slot="annotate-popover"
                      className="mt-2 flex flex-col gap-2.5 rounded-[var(--r-card)] border border-line-strong bg-surface p-3 shadow-[var(--shadow-overlay)]"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <Badge variant="neutral">
                          <Dot tone="warn" />
                          {t('chat.untrustedBadge')}
                        </Badge>
                        <span className="truncate font-mono text-[11.5px] text-ink-2">
                          {pendingDraft?.annotation.css_selector ?? selectedEl?.cssSelector}
                        </span>
                      </div>
                      <pre className="overflow-x-auto rounded-[var(--r-xs)] bg-inset p-2 font-mono text-[11px] text-ink-2">
                        {pendingDraft?.annotation.dom_snippet ?? selectedEl?.domSnippet}
                      </pre>
                      <div className="relative">
                        <Input
                          ref={annotateNoteRef}
                          autoFocus
                          data-annotate-note-input
                          value={note}
                          onChange={(e) => setNote(e.target.value)}
                          onKeyDown={(e) => {
                            if (isComposingEvent(e)) return
                            if (e.key === 'Enter' && !e.shiftKey) {
                              e.preventDefault()
                              insertAnnotation()
                            } else if (e.key === 'Escape') {
                              e.preventDefault()
                              e.stopPropagation()
                              setSelectedEl(null)
                              setPendingDraft(null)
                              setNote('')
                            }
                          }}
                          placeholder={t('browser.annotateNotePlaceholder')}
                          aria-label={t('browser.annotateNotePlaceholder')}
                          className="pr-8"
                        />
                        <VoiceDictationControl
                          id="browser-element-annotation-note"
                          variant="compact-inline"
                          value={note}
                          onChange={setNote}
                          inputRef={annotateNoteRef}
                        />
                      </div>
                      <div className="flex justify-end gap-2">
                        <Button
                          size="xs"
                          variant="ghost"
                          onClick={() => {
                            setSelectedEl(null)
                            setPendingDraft(null)
                          }}
                        >
                          {t('common.cancel')}
                        </Button>
                        <Button size="xs" variant="primary" data-annotate-insert onClick={insertAnnotation}>
                          {t('browser.annotateInsert')}
                        </Button>
                      </div>
                    </div>
                  )}
                </>
              )}
            </Card>
          </div>

          {annotateMode && isReady && activeSessionId && (
            <div className="flex max-h-[42%] shrink-0 flex-col gap-2 overflow-y-auto px-3 pb-3" data-slot="browser-p2b-visual-workbench">
              <VisualOverlayCanvas
                sessionId={activeSessionId}
                frameId={activeFrameId()}
                viewportWidth={viewportWidth}
                viewportHeight={viewportHeight}
                replayCursorIndex={replayCursorIdx}
                tool={overlayTool}
                onToolChange={setOverlayTool}
                textLabel={overlayTextLabel}
                onTextLabelChange={setOverlayTextLabel}
                hideEmbeddedStage
                onSent={handleVisualBundleSentToDraft}
              />
              <CssLiveTweakDrawer sessionId={activeSessionId} />
              <CursorReplayBar
                activeIndex={replayCursorIdx}
                onActiveIndexChange={setReplayCursorIdx}
              />
            </div>
          )}

          {/* Live Diagnostics Drawer (backed by get_browser_diagnostics, P0-5) */}
          {devToolsOpen && (
            <BrowserDiagnosticsPanel
              diagnostics={browserDiagnostics}
              isReady={isReady}
              canOpenWorkspaceFile={Boolean(activeSessionId && workspace.kind !== 'unbound')}
              elements={diagElements}
              onRefresh={() => void refreshBrowserDiagnostics(activeSessionId)}
              onClose={toggleDevTools}
              onOpenFileInIde={handleOpenDiagnosticFileInIde}
              onAttachEntryToDraft={sendDevToolsToAgent}
              onAttachDiagnosticsToDraft={handleAttachDiagnosticsToDraft}
            />
          )}
        </>
      )}
    </section>
  )
}
