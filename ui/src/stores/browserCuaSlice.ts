// Extracted Browser Sidecar & CUA Emergency Stop slice (D1 slimming, <= 580L).
// Preserves generation fencing, fail-closed teardown/quarantine, Blob chunking, and CUA stop invariants.
import {
  MAX_BROWSER_FRAME_CHUNK_BYTES,
  type BrowserAnnotationDraft, type BrowserDiagnosticsSnapshot, type BrowserFrameSummary,
  type BrowserInputAction, type BrowserNavigationAction, type BrowserSessionLifecycleState,
  type BrowserViewport, type CommandRequest, type CuaControlAction, type CuaEmergencyStopAck, type CuaGlobalSnapshot,
  type CuaRunSnapshot, type FrameId, type ImagePoint, type ProtocolError, type SafeU64,
  type SessionId, type SessionSummary, type Sha256Hex,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { clampBrowserViewport } from '@/lib/browserViewport'
import {
  formatProtocolErrorMessage,
  isFileUrlBlockedError,
  isFileUrlString,
} from '@/lib/formatProtocolError'
import { setBrowserScreencast, type BrowserStatusEventV45 } from '@/lib/v45AdditiveProtocol'
import { normalizeProtocolError, type CuaStopTriggerSource, type HexClient, type StreamSubscriptionHandle } from '@/transport'

export type BrowserNavKeyCompat =
  | 'arrow_down'
  | 'arrow_up'
  | 'arrow_left'
  | 'arrow_right'
  | 'enter'
  | 'escape'
  | 'tab'
  | 'space'
  | 'backspace'

export type BrowserInputActionCompat =
  | BrowserInputAction
  | { kind: 'key_press'; frame_id: FrameId; key: BrowserNavKeyCompat }

const MAX_BROWSER_FRAME_TOTAL_BYTES = 16 * 1024 * 1024
const EMPTY_FRAME_SELF_HEAL_MAX_RETRIES = 2
const EMPTY_FRAME_SELF_HEAL_COOLDOWN_MS = 250
export const MAX_PENDING_REVOKE_BLOBS = 1 as const
export const BROWSER_INACTIVE_RELEASE_MS = 15_000 as const
type BrowserCloseOutcome = 'pending' | 'confirmed' | 'not_closed_preemptive' | 'unknown' | 'quarantined'

function matchesImageMagicBytes(mimeType: 'image/png' | 'image/jpeg', firstChunk: Uint8Array): boolean {
  if (mimeType === 'image/png') {
    return (
      firstChunk.byteLength >= 4 &&
      firstChunk[0] === 0x89 &&
      firstChunk[1] === 0x50 &&
      firstChunk[2] === 0x4e &&
      firstChunk[3] === 0x47
    )
  }
  return firstChunk.byteLength >= 2 && firstChunk[0] === 0xff && firstChunk[1] === 0xd8
}

function isDocumentHiddenNow(): boolean {
  return typeof document !== 'undefined' && document.visibilityState === 'hidden'
}

export async function preDecodeBlobUrl(blobUrl: string): Promise<void> {
  if (typeof Image !== 'function' || isDocumentHiddenNow()) return
  const img = new Image()
  try {
    img.src = blobUrl
    if (typeof img.decode === 'function') {
      await img.decode()
    }
  } catch {
    // Best-effort pre-decode; <img onError> handles genuinely broken blobs.
  } finally {
    img.src = ''
  }
}

interface BrowserAttempt {
  gen: number; sessionId: SessionId; client: HexClient
  openRpcDispatched: boolean; openSettled: boolean; openSucceeded: boolean; openErrorCode: string | null
  closeRequested: boolean; closeOutcome: BrowserCloseOutcome; observedConfirmedCleanup: boolean; observedQuarantined: boolean
  finalCloseState: BrowserSessionLifecycleState; skipInitialCapture: boolean
  fullOpenPromise: Promise<void> | null; openPromise: Promise<void> | null; closePromise: Promise<void> | null; teardownPromise: Promise<void> | null
  sub: StreamSubscriptionHandle | null
}

function revokeBrowserBlobUrl(url: string | null | undefined): void {
  if (!url || typeof URL === 'undefined' || typeof URL.revokeObjectURL !== 'function') return
  try { URL.revokeObjectURL(url) } catch { /* best-effort */ }
}

function browserFrameKey(openGen: number, frame: BrowserFrameSummary): string {
  const id = frame.frame_id
  return `${openGen}|${id.session_id}|${id.target_generation}|${id.document_epoch}|${id.sequence}`
}

function isSameFrameId(a: FrameId | null | undefined, b: FrameId | null | undefined): boolean {
  return Boolean(
    a && b && a.session_id === b.session_id && a.target_generation === b.target_generation &&
    a.document_epoch === b.document_epoch && a.sequence === b.sequence,
  )
}

function decodeBase64Strict(raw: string): Uint8Array | null {
  if (typeof raw !== 'string') return null
  if (raw.length === 0) return new Uint8Array(0)
  if (raw.length % 4 !== 0 || !/^[A-Za-z0-9+/]*={0,2}$/.test(raw) || typeof atob !== 'function') return null
  try {
    const bin = atob(raw)
    const out = new Uint8Array(bin.length)
    for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i)
    return out
  } catch { return null }
}

async function computeChunksSha256Hex(chunks: readonly Uint8Array[], totalBytes: number): Promise<Sha256Hex | null> {
  if (typeof globalThis.crypto?.subtle?.digest !== 'function') return null
  try {
    const merged = new Uint8Array(totalBytes)
    let pos = 0
    for (const chunk of chunks) {
      merged.set(chunk, pos)
      pos += chunk.byteLength
    }
    const digest = await globalThis.crypto.subtle.digest('SHA-256', merged)
    const bytes = new Uint8Array(digest)
    let hex = ''
    for (let i = 0; i < bytes.length; i += 1) {
      hex += bytes[i].toString(16).padStart(2, '0')
    }
    return hex.length === 64 ? hex : null
  } catch {
    return null
  }
}

export interface BrowserCuaSlice {
  sidecarTab: 'browser' | 'git' | 'ide'; browserAnnotateMode: boolean; browserDevToolsOpen: boolean; browserUrl: string; browserSurfaceVisible: boolean
  browserSessionId: SessionId | null; browserAttemptGen: number; browserNavigatedInGen: number | null; browserClosingPending: boolean; browserLifecycle: BrowserSessionLifecycleState
  browserScreencastActive: boolean | null; browserFreezePending: boolean
  browserFrame: BrowserFrameSummary | null; browserFrameBlobUrl: string | null; browserFrameLoading: boolean
  browserFrameError: string | null; browserLastOpenError: string | null; browserNavigationNotice: string | null; browserFrameResetSeq: number
  browserDiagnostics: BrowserDiagnosticsSnapshot | null; browserLastDraft: BrowserAnnotationDraft | null
  cuaGlobalSnapshot: CuaGlobalSnapshot | null; cuaSnapshot: CuaRunSnapshot | null; cuaError: ProtocolError | null
  cuaAnnouncement: string; lastCuaStopAck: CuaEmergencyStopAck | null; lastCuaStopSource: CuaStopTriggerSource | null
  setBrowserAnnotateMode: (enabled: boolean) => void
  toggleBrowserDevTools: () => void
  setBrowserUrl: (url: string) => void
  setSidecarTab: (tab: 'browser' | 'git' | 'ide') => void
  setBrowserNavigationNotice: (notice: string | null) => void
  clearBrowserNavigationNotice: () => void
  setBrowserSurfaceVisible: (visible: boolean) => void
  openBrowserSession: (
    sessionId: SessionId,
    viewport?: BrowserViewport | null,
    options?: { deferInitialCapture?: boolean },
  ) => Promise<void>
  closeBrowserSession: (sessionId?: SessionId | null, expectedGen?: number | null) => Promise<void>
  setBrowserScreencastActive: (sessionId: SessionId, active: boolean) => Promise<boolean>
  freezeBrowserForAnnotation: (sessionId: SessionId) => Promise<BrowserFrameSummary | null>
  fetchBrowserFrameBlob: (sessionId: SessionId, frame: BrowserFrameSummary) => Promise<string | null>
  navigateBrowser: (sessionId: SessionId, action: BrowserNavigationAction) => Promise<boolean>
  captureBrowserFrame: (sessionId: SessionId, options?: { silent?: boolean }) => Promise<BrowserFrameSummary | null>
  refreshBrowserDiagnostics: (sessionId: SessionId) => Promise<void>
  annotateBrowserElement: (sessionId: SessionId, frameId: FrameId, point: ImagePoint, userNote: string) => Promise<BrowserAnnotationDraft | null>
  dispatchBrowserInput: (sessionId: SessionId, action: BrowserInputActionCompat) => Promise<boolean>
  registerBrowserFrameSurface: () => () => void
  ackBrowserFrameBlobRendered: (loadedUrl: string | null) => void
  releaseInactiveBrowserResources: () => void
  openUrlInBrowserSidecar: (url: string) => Promise<void>
  emergencyStopCua: () => Promise<{ ok: boolean; frozenMs?: SafeU64; ack?: CuaEmergencyStopAck; error?: ProtocolError }>
  applyCuaEmergencyStopAck: (ack: CuaEmergencyStopAck, source: CuaStopTriggerSource) => { ok: boolean; frozenMs?: SafeU64; ack?: CuaEmergencyStopAck; error?: ProtocolError }
  controlCuaRun: (action: CuaControlAction) => Promise<void>
  clearCuaError: () => void
  clearLastCuaStopAck: () => void
}

export interface BrowserCuaHostState extends BrowserCuaSlice {
  client: HexClient
  activeSessionId: SessionId | null
  sessions: SessionSummary[]
  daemonInstanceEpoch: SafeU64 | null
  sidecarOpen: boolean
  openWorkbenchTab: (kind: 'browser' | 'ide' | 'diff' | 'worktree' | 'terminal' | 'launcher' | 'artifact', title?: string) => void
  setBrushScreenshotRef?: (sha256: Sha256Hex | null) => void
  resetVisualOverlayState?: () => void
}

export interface BrowserSubRef {
  browserSub: StreamSubscriptionHandle | null
  browserSubSessionId: SessionId | null
}

export function createBrowserCuaSlice<T extends BrowserCuaHostState>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
  deps: { subRef: BrowserSubRef; pushErrorToast: (error: ProtocolError) => number },
) {
  let browserOpenGen = 0; let browserOpGen = 0; let browserFrameFetchToken = 0
  let screencastSeq = 0
  let desiredScreencast: { seq: number; active: boolean; floorFrameSeq: number; inFlight: boolean } | null = null
  let activeBrowserFrameFetchKey: string | null = null; let loadedBrowserFrameKey: string | null = null
  let currentBrowserAttempt: BrowserAttempt | null = null; let pendingBrowserTeardown: Promise<void> | null = null
  let inFlightInitialCapture: { gen: number; sessionId: SessionId; promise: Promise<void> } | null = null
  let activeNavigationCount = 0
  const unconfirmedBrowserCleanupBySession = new Map<SessionId, BrowserSessionLifecycleState>()
  const pendingRevokeBlobUrls = new Set<string>()
  let mountedBrowserSurfaceCount = 0
  const emptyFrameSelfHealByGen = new Map<number, { count: number; lastAtMs: number; timer: ReturnType<typeof setTimeout> | null }>()
  let pendingOpenUrlTarget: string | null = null
  let openUrlInFlight: Promise<void> | null = null

  const clearEmptyFrameSelfHealTimers = () => {
    for (const entry of emptyFrameSelfHealByGen.values()) {
      if (entry.timer !== null) clearTimeout(entry.timer)
    }
    emptyFrameSelfHealByGen.clear()
  }

  const flushPendingRevokeBlobs = (keepUrl?: string | null) => {
    const activeUrl = get().browserFrameBlobUrl
    for (const url of [...pendingRevokeBlobUrls]) {
      if (url === keepUrl || url === activeUrl) continue
      pendingRevokeBlobUrls.delete(url)
      revokeBrowserBlobUrl(url)
    }
  }

  const scheduleEmptyFrameSelfHeal = (sessionId: SessionId, openGen: number, client: HexClient) => {
    if (!get().browserSurfaceVisible || inFlightInitialCapture !== null) return
    const entry = emptyFrameSelfHealByGen.get(openGen) ?? { count: 0, lastAtMs: 0, timer: null }
    if (entry.count >= EMPTY_FRAME_SELF_HEAL_MAX_RETRIES || entry.timer !== null) return
    const elapsed = entry.lastAtMs > 0 ? Date.now() - entry.lastAtMs : EMPTY_FRAME_SELF_HEAL_COOLDOWN_MS
    const waitMs = Math.max(EMPTY_FRAME_SELF_HEAL_COOLDOWN_MS, EMPTY_FRAME_SELF_HEAL_COOLDOWN_MS - elapsed)
    entry.timer = setTimeout(() => {
      entry.timer = null
      if (openGen !== browserOpenGen || get().client !== client) return
      const cur = get()
      if (!cur.browserSurfaceVisible || inFlightInitialCapture !== null) return
      if (cur.browserLifecycle !== 'ready' || cur.browserSessionId !== sessionId) return
      if (activeNavigationCount > 0 || currentBrowserAttempt?.skipInitialCapture) return
      if (cur.browserFrame || cur.browserFrameBlobUrl) return
      if (entry.count >= EMPTY_FRAME_SELF_HEAL_MAX_RETRIES) return
      entry.count += 1
      entry.lastAtMs = Date.now()
      emptyFrameSelfHealByGen.set(openGen, entry)
      void get().captureBrowserFrame(sessionId, { silent: true })
    }, waitMs)
    emptyFrameSelfHealByGen.set(openGen, entry)
  }

  const dropSub = async (targetSub?: StreamSubscriptionHandle | null, matchSessionId?: SessionId | null) => {
    const sub = targetSub ?? (deps.subRef.browserSub && (!matchSessionId || deps.subRef.browserSubSessionId === matchSessionId) ? deps.subRef.browserSub : null)
    if (!sub) return
    if (deps.subRef.browserSub === sub) { deps.subRef.browserSub = null; deps.subRef.browserSubSessionId = null }
    await sub.unsubscribe().catch(() => {})
  }

  const invalidateBrowserSurface = (opts?: { clearFrame?: boolean; clearOpenError?: boolean; bumpOpenGen?: boolean; bumpResetSeq?: boolean }) => {
    browserFrameFetchToken += 1
    activeBrowserFrameFetchKey = null
    loadedBrowserFrameKey = null
    if (opts?.bumpOpenGen) { browserOpenGen += 1; browserOpGen += 1; screencastSeq += 1; desiredScreencast = null; clearEmptyFrameSelfHealTimers() }
    if (opts?.clearFrame) get().setBrushScreenshotRef?.(null)
    const curBlob = get().browserFrameBlobUrl
    set((s) => ({
      browserFrameBlobUrl: null, browserFrameLoading: false, browserFrameError: null,
      browserFreezePending: opts?.bumpOpenGen ? false : s.browserFreezePending,
      browserFrame: opts?.clearFrame ? null : s.browserFrame,
      browserScreencastActive: opts?.bumpOpenGen ? null : s.browserScreencastActive,
      browserNavigatedInGen: opts?.bumpOpenGen ? null : s.browserNavigatedInGen,
      browserLastOpenError: opts?.clearOpenError ? null : s.browserLastOpenError,
      browserNavigationNotice: opts?.clearOpenError || opts?.bumpOpenGen ? null : s.browserNavigationNotice,
      browserFrameResetSeq: opts?.bumpResetSeq ? s.browserFrameResetSeq + 1 : s.browserFrameResetSeq,
    }) as Partial<T>)
    revokeBrowserBlobUrl(curBlob)
    flushPendingRevokeBlobs(null)
  }

  const resetBrowserState = () => {
    if (currentBrowserAttempt) currentBrowserAttempt.closeRequested = true
    currentBrowserAttempt = null
    pendingBrowserTeardown = null
    inFlightInitialCapture = null
    activeNavigationCount = 0
    pendingOpenUrlTarget = null
    openUrlInFlight = null
    unconfirmedBrowserCleanupBySession.clear()
    clearEmptyFrameSelfHealTimers()
    set({ browserSurfaceVisible: true } as Partial<T>)
    invalidateBrowserSurface({ clearFrame: true, clearOpenError: true, bumpOpenGen: true, bumpResetSeq: true })
  }

  const shouldFetchBrowserFrame = (openGen: number, frame: BrowserFrameSummary): boolean => {
    if (frame.png_byte_len <= 0) return false
    const key = browserFrameKey(openGen, frame)
    return activeBrowserFrameFetchKey !== key && !(loadedBrowserFrameKey === key && Boolean(get().browserFrameBlobUrl))
  }

  const markAttemptResult = (attempt: BrowserAttempt, outcome: BrowserCloseOutcome, finalState: BrowserSessionLifecycleState) => {
    attempt.closeOutcome = outcome
    attempt.finalCloseState = finalState
  }

  const setAttemptBlocked = (attempt: BrowserAttempt, state: BrowserSessionLifecycleState) => {
    if (currentBrowserAttempt === attempt) currentBrowserAttempt = null
    set({ browserSessionId: null, browserLifecycle: state, browserScreencastActive: null, browserClosingPending: false } as Partial<T>)
  }

  const probeBrowserCleanupState = async (attempt: BrowserAttempt, client: HexClient, preserveReadyAsUnknown: boolean): Promise<void> => {
    try {
      const probe = await client.query({ op: 'get_browser_frame_summary', session_id: attempt.sessionId })
      if (probe.op === 'browser_frame_summary' && probe.state === 'closed') { markAttemptResult(attempt, 'confirmed', 'closed'); return }
      markAttemptResult(attempt, probe.op === 'browser_frame_summary' && preserveReadyAsUnknown && probe.state === 'ready' ? 'unknown' : 'quarantined', 'quarantined_cleanup_unconfirmed')
    } catch { markAttemptResult(attempt, 'quarantined', 'quarantined_cleanup_unconfirmed') }
  }

  const runRawBrowserCloseRpc = async (attempt: BrowserAttempt, client: HexClient): Promise<BrowserCloseOutcome> => {
    try {
      const res = await client.command({ op: 'close_browser_session', session_id: attempt.sessionId })
      if (res.op === 'browser_session_closed') {
        if (res.state === 'closed' && res.cleanup === 'confirmed') { attempt.observedConfirmedCleanup = true; markAttemptResult(attempt, 'confirmed', 'closed') }
        else { attempt.observedQuarantined = true; markAttemptResult(attempt, 'quarantined', 'quarantined_cleanup_unconfirmed') }
        return attempt.closeOutcome
      }
      attempt.closeOutcome = 'unknown'
      return 'unknown'
    } catch (err) {
      if (normalizeProtocolError(err).code === 'browser_unavailable') { markAttemptResult(attempt, 'not_closed_preemptive', 'closed'); return 'not_closed_preemptive' }
      attempt.closeOutcome = 'unknown'
      return 'unknown'
    }
  }

  const teardownBrowserAttempt = (attempt: BrowserAttempt, clientOverride?: HexClient): Promise<void> => {
    if (attempt.closeRequested) return attempt.teardownPromise ?? attempt.closePromise ?? pendingBrowserTeardown ?? Promise.resolve()
    attempt.closeRequested = true
    const isCurrent = currentBrowserAttempt === attempt
    if (isCurrent) {
      browserOpenGen += 1
      browserOpGen += 1
      invalidateBrowserSurface({ clearFrame: true, clearOpenError: true, bumpResetSeq: true })
      get().resetVisualOverlayState?.()
    }
    const dropAttemptSub = () => { const sub = attempt.sub; attempt.sub = null; return dropSub(sub, attempt.sessionId) }

    if (!attempt.openRpcDispatched) {
      attempt.observedConfirmedCleanup = true
      markAttemptResult(attempt, 'confirmed', 'closed')
      if (isCurrent) {
        currentBrowserAttempt = null
        set({ browserSessionId: null, browserLifecycle: 'closed', browserClosingPending: false, browserFrame: null, browserLastDraft: null, browserDiagnostics: null } as Partial<T>)
      }
      attempt.teardownPromise = dropAttemptSub()
      return attempt.teardownPromise
    }

    if (isCurrent) set({ browserLifecycle: 'closing', browserClosingPending: true, browserFrame: null, browserLastDraft: null, browserDiagnostics: null } as Partial<T>)
    const targetClient = clientOverride ?? attempt.client
    const closePromise = runRawBrowserCloseRpc(attempt, targetClient).then(() => {})
    attempt.closePromise = closePromise
    const prevTeardown = pendingBrowserTeardown

    const teardown: Promise<void> = (async () => {
      await Promise.allSettled([prevTeardown ?? Promise.resolve(), closePromise, attempt.openPromise ?? Promise.resolve()])
      const reconcileUnknown = async () => {
        if (attempt.observedQuarantined || attempt.openErrorCode === 'unknown_side_effect_in_flight') markAttemptResult(attempt, 'quarantined', 'quarantined_cleanup_unconfirmed')
        else if (attempt.observedConfirmedCleanup) markAttemptResult(attempt, 'confirmed', 'closed')
        else await probeBrowserCleanupState(attempt, targetClient, attempt.openSucceeded)
      }
      if (attempt.observedQuarantined) markAttemptResult(attempt, 'quarantined', 'quarantined_cleanup_unconfirmed')
      else if (attempt.observedConfirmedCleanup) markAttemptResult(attempt, 'confirmed', 'closed')
      else if (attempt.closeOutcome === 'not_closed_preemptive') {
        if (attempt.openSucceeded) {
          const newerDispatched = Boolean(currentBrowserAttempt && currentBrowserAttempt.gen !== attempt.gen && currentBrowserAttempt.openRpcDispatched)
          if (get().client === targetClient && !newerDispatched) {
            const comp = await runRawBrowserCloseRpc(attempt, targetClient)
            if (comp === 'unknown' || comp === 'not_closed_preemptive') await reconcileUnknown()
          } else markAttemptResult(attempt, 'quarantined', 'quarantined_cleanup_unconfirmed')
        } else if (attempt.openErrorCode === 'unknown_side_effect_in_flight') markAttemptResult(attempt, 'quarantined', 'quarantined_cleanup_unconfirmed')
        else markAttemptResult(attempt, 'confirmed', 'closed')
      } else if (attempt.closeOutcome === 'unknown') await reconcileUnknown()

      await dropAttemptSub()
      if (pendingBrowserTeardown === attempt.teardownPromise) pendingBrowserTeardown = null
      if (attempt.closeOutcome === 'confirmed') unconfirmedBrowserCleanupBySession.delete(attempt.sessionId)
      else unconfirmedBrowserCleanupBySession.set(attempt.sessionId, attempt.finalCloseState)
      if (!currentBrowserAttempt || currentBrowserAttempt.gen === attempt.gen) setAttemptBlocked(attempt, attempt.finalCloseState)
    })()
    attempt.teardownPromise = teardown
    pendingBrowserTeardown = teardown
    return teardown
  }

  const runReadyOp = async <R>(sessionId: SessionId, fallback: R, fn: (client: HexClient, openGen: number) => Promise<R>, toastOnErr = true): Promise<R> => {
    const state = get()
    if (!sessionId || state.browserLifecycle !== 'ready' || state.browserSessionId !== sessionId) return fallback
    const { client } = state
    const openGen = browserOpenGen
    try {
      const result = await fn(client, openGen)
      return openGen === browserOpenGen && get().client === client ? result : fallback
    } catch (err) {
      if (toastOnErr && openGen === browserOpenGen && get().client === client) deps.pushErrorToast(normalizeProtocolError(err))
      return fallback
    }
  }

  const applyCuaGlobalSnapshot = (snapshot: CuaGlobalSnapshot) => {
    set((s) => {
      const preferred = (s.activeSessionId ? snapshot.active_runs.find((r) => r.session_id === s.activeSessionId) : undefined) ?? snapshot.active_runs[0] ?? null
      const bySession = new Map(snapshot.active_runs.map((r) => [r.session_id, r.state]))
      return {
        cuaGlobalSnapshot: snapshot,
        cuaSnapshot: snapshot.active_run_count > 0 ? preferred : null,
        sessions: s.sessions.map((sess) => ({ ...sess, active_cua_state: bySession.get(sess.session_id) ?? null })),
      } as Partial<T>
    })
  }

  const slice: BrowserCuaSlice = {
    sidecarTab: 'browser', browserAnnotateMode: false, browserDevToolsOpen: false,
    browserUrl: 'http://localhost:1420/demo-app', browserSurfaceVisible: true, browserSessionId: null, browserAttemptGen: 0, browserNavigatedInGen: null,
    browserClosingPending: false, browserLifecycle: 'closed', browserScreencastActive: null, browserFreezePending: false, browserFrame: null,
    browserFrameBlobUrl: null, browserFrameLoading: false, browserFrameError: null,
    browserLastOpenError: null, browserNavigationNotice: null, browserFrameResetSeq: 0, browserDiagnostics: null, browserLastDraft: null,
    cuaGlobalSnapshot: null, cuaSnapshot: null, cuaError: null, cuaAnnouncement: '',
    lastCuaStopAck: null, lastCuaStopSource: null,

    setBrowserAnnotateMode: (browserAnnotateMode) => set({ browserAnnotateMode } as Partial<T>),
    toggleBrowserDevTools: () => set((s) => ({ sidecarOpen: true, sidecarTab: 'browser', browserDevToolsOpen: !s.browserDevToolsOpen }) as Partial<T>),
    setBrowserUrl: (browserUrl) => set({ browserUrl } as Partial<T>),
    setSidecarTab: (sidecarTab) => set({ sidecarTab } as Partial<T>),
    setBrowserNavigationNotice: (browserNavigationNotice) => set({ browserNavigationNotice } as Partial<T>),
    clearBrowserNavigationNotice: () => set({ browserNavigationNotice: null } as Partial<T>),
    setBrowserSurfaceVisible: (visible) => {
      if (!visible) clearEmptyFrameSelfHealTimers()
      if (get().browserSurfaceVisible !== visible) {
        set({ browserSurfaceVisible: visible } as Partial<T>)
      }
    },

    openBrowserSession: async (sessionId, viewport = null, options) => {
      if (!sessionId?.trim()) return
      const { client, browserSessionId: prevSessionId, browserLifecycle } = get()
      const prevAttempt = currentBrowserAttempt
      // INV-V46-SEC4B-04 (Race 2C): Reuse in-flight open attempt for the same sessionId while opening
      // instead of tearing down / closing the warm launch.
      if (
        prevAttempt &&
        prevAttempt.sessionId === sessionId &&
        prevAttempt.client === client &&
        !prevAttempt.closeRequested &&
        !prevAttempt.openSettled &&
        browserLifecycle === 'opening' &&
        prevAttempt.fullOpenPromise
      ) {
        if (options?.deferInitialCapture) {
          prevAttempt.skipInitialCapture = true
        }
        return prevAttempt.fullOpenPromise
      }
      browserOpenGen += 1; browserOpGen += 1
      const openGen = browserOpenGen
      const attempt: BrowserAttempt = {
        gen: openGen, sessionId, client, openRpcDispatched: false, openSettled: false, openSucceeded: false,
        openErrorCode: null, closeRequested: false, closeOutcome: 'pending', observedConfirmedCleanup: false,
        observedQuarantined: false, finalCloseState: 'closed', skipInitialCapture: Boolean(options?.deferInitialCapture),
        fullOpenPromise: null, openPromise: null, closePromise: null, teardownPromise: null, sub: null,
      }
      const isStale = () => attempt.closeRequested || openGen !== browserOpenGen || get().client !== client
      currentBrowserAttempt = attempt
      invalidateBrowserSurface({ clearFrame: true, clearOpenError: true, bumpResetSeq: true })
      const clampedViewport = viewport ? clampBrowserViewport(viewport) : null
      set({
        browserAttemptGen: openGen, browserNavigatedInGen: null, browserSessionId: sessionId, browserLifecycle: 'opening',
        browserClosingPending: false, browserLastOpenError: null, browserLastDraft: null,
        browserDiagnostics: prevSessionId && prevSessionId !== sessionId ? null : get().browserDiagnostics,
      } as Partial<T>)

      const runOpen = async (): Promise<void> => {
        if (prevAttempt && !prevAttempt.closeRequested) void teardownBrowserAttempt(prevAttempt)
        const teardownToAwait = pendingBrowserTeardown
        if (teardownToAwait) await teardownToAwait.catch(() => {})
        if (isStale()) return

        const priorUnconfirmed = prevAttempt && prevAttempt.sessionId === sessionId && prevAttempt.openRpcDispatched && prevAttempt.closeOutcome !== 'confirmed'
        const unconfirmedState = unconfirmedBrowserCleanupBySession.get(sessionId)
        if (priorUnconfirmed || (Boolean(teardownToAwait) && unconfirmedState)) {
          setAttemptBlocked(attempt, (priorUnconfirmed ? prevAttempt.finalCloseState : unconfirmedState) ?? 'quarantined_cleanup_unconfirmed')
          return
        }
        if (unconfirmedState) {
          try {
            const probe = await client.query({ op: 'get_browser_frame_summary', session_id: sessionId })
            if (isStale()) return
            if (probe.op === 'browser_frame_summary' && probe.state === 'closed') unconfirmedBrowserCleanupBySession.delete(sessionId)
            else { unconfirmedBrowserCleanupBySession.set(sessionId, 'quarantined_cleanup_unconfirmed'); setAttemptBlocked(attempt, 'quarantined_cleanup_unconfirmed'); return }
          } catch {
            if (isStale()) return
            unconfirmedBrowserCleanupBySession.set(sessionId, 'quarantined_cleanup_unconfirmed')
            setAttemptBlocked(attempt, 'quarantined_cleanup_unconfirmed')
            return
          }
        }

        try {
          if (deps.subRef.browserSub) { await dropSub(deps.subRef.browserSub); if (isStale()) return }
          const sub = await client.subscribe(
            { kind: 'browser_status', session_id: sessionId },
            {
              onEvent: (payload) => {
                if (payload.channel !== 'browser_status' || payload.event.session_id !== sessionId) return
                const ev = payload.event as BrowserStatusEventV45
                const nextScreencast =
                  typeof ev.screencast_active === 'boolean' ? ev.screencast_active : undefined
                if (ev.state === 'quarantined_cleanup_unconfirmed' || ev.cleanup === 'unknown') attempt.observedQuarantined = true
                else if (ev.state === 'closed' && ev.cleanup === 'confirmed') { attempt.observedConfirmedCleanup = true; unconfirmedBrowserCleanupBySession.delete(sessionId) }
                if (attempt.closeRequested || openGen !== browserOpenGen || get().browserSessionId !== sessionId) return
                if (ev.state === 'closed' || ev.state === 'closing' || ev.state === 'quarantined_cleanup_unconfirmed') {
                  invalidateBrowserSurface({ clearFrame: true, bumpResetSeq: true }); set({ browserLifecycle: ev.state, browserScreencastActive: false } as Partial<T>); return
                }
                if (ev.state === 'ready') {
                  const ignoreStalePause =
                    nextScreencast === false &&
                    desiredScreencast?.active === true &&
                    (desiredScreencast.inFlight ||
                      !ev.latest_frame ||
                      ev.latest_frame.frame_id.sequence <= desiredScreencast.floorFrameSeq)
                  const effectiveScreencast = ignoreStalePause ? undefined : nextScreencast
                  if (effectiveScreencast === true && desiredScreencast?.active === true) {
                    desiredScreencast = { ...desiredScreencast, inFlight: false }
                  }
                  if (get().browserAnnotateMode) {
                    // Strict annotation frame-lock: ignore unsolicited browser_status frame pushes while annotating.
                    set({
                      browserLifecycle: 'ready',
                      ...(effectiveScreencast !== undefined ? { browserScreencastActive: effectiveScreencast } : {}),
                    } as Partial<T>)
                    return
                  }
                  if (!ev.latest_frame) {
                    // V43-TRACK-C (INV-V43-08) + V44 (INV-V44-08): Preserve double-buffered frame on transient empty push;
                    // if no frame is displayed yet, schedule bounded self-heal (<= 2 retries, 250ms cooldown).
                    set({
                      browserLifecycle: 'ready',
                      ...(effectiveScreencast !== undefined ? { browserScreencastActive: effectiveScreencast } : {}),
                    } as Partial<T>)
                    if (!get().browserFrame && !get().browserFrameBlobUrl && !attempt.skipInitialCapture && activeNavigationCount === 0) {
                      scheduleEmptyFrameSelfHeal(sessionId, openGen, client)
                    }
                    return
                  }
                  set({
                    browserLifecycle: 'ready',
                    browserFrame: ev.latest_frame,
                    ...(effectiveScreencast !== undefined ? { browserScreencastActive: effectiveScreencast } : {}),
                  } as Partial<T>)
                  if (shouldFetchBrowserFrame(openGen, ev.latest_frame)) void get().fetchBrowserFrameBlob(sessionId, ev.latest_frame)
                  return
                }
                set({
                  browserLifecycle: ev.state,
                  browserFrame: ev.latest_frame ?? null,
                  ...(nextScreencast !== undefined ? { browserScreencastActive: nextScreencast } : {}),
                } as Partial<T>)
              },
            },
            { sinceSeq: null },
          )
          if (isStale()) { await sub.unsubscribe().catch(() => {}); return }
          attempt.sub = sub; deps.subRef.browserSub = sub; deps.subRef.browserSubSessionId = sessionId

          let openRes!: Awaited<ReturnType<HexClient['command']>>
          let openErr: unknown = null; let openThrew = false
          attempt.openRpcDispatched = true
          attempt.openPromise = (async () => {
            try {
              openRes = await client.command({ op: 'open_browser_session', session_id: sessionId, viewport: clampedViewport })
              attempt.openSettled = true; attempt.openSucceeded = openRes.op === 'browser_session_opened'
            } catch (err) {
              attempt.openSettled = true; attempt.openSucceeded = false
              attempt.openErrorCode = normalizeProtocolError(err).code; openThrew = true; openErr = err
            }
          })()
          await attempt.openPromise
          if (isStale()) return
          // INV-V46-SEC4-04: On `conflict` during open_browser_session, probe get_browser_frame_summary first
          // to self-heal and hydrate `ready` when the session is already alive on the daemon.
          let selfHealed = false
          let selfHealedFrame: BrowserFrameSummary | null = null
          if (openThrew && normalizeProtocolError(openErr).code === 'conflict') {
            const probeRes = await client
              .query({ op: 'get_browser_frame_summary', session_id: sessionId })
              .catch(() => null)
            if (isStale()) return
            if (probeRes && probeRes.op === 'browser_frame_summary' && probeRes.state === 'ready') {
              selfHealed = true
              selfHealedFrame = probeRes.frame ?? null
              attempt.openSucceeded = true
              attempt.openErrorCode = null
              openThrew = false
              openErr = null
              unconfirmedBrowserCleanupBySession.delete(sessionId)
              set({
                browserLifecycle: 'ready',
                browserClosingPending: false,
                browserLastOpenError: null,
                browserNavigationNotice: null,
              } as Partial<T>)
            }
          }
          if (openThrew) throw openErr
          if (!selfHealed && openRes.op === 'browser_session_opened') {
            set({ browserLifecycle: openRes.state, browserLastOpenError: null, browserNavigationNotice: null } as Partial<T>)
          }
          if (get().browserLifecycle !== 'ready') return

          const opGenAtReady = browserOpGen
          const shouldSkipInitialCapture = () =>
            attempt.skipInitialCapture || browserOpGen !== opGenAtReady || activeNavigationCount > 0
          const [frameRes, diagRes] = await Promise.all([
            selfHealed
              ? Promise.resolve(null)
              : client.query({ op: 'get_browser_frame_summary', session_id: sessionId }).catch(() => null),
            client.query({ op: 'get_browser_diagnostics', session_id: sessionId, limit: 128 }).catch(() => null),
          ])
          if (isStale()) return
          let nextFrame = selfHealed
            ? selfHealedFrame
            : frameRes && frameRes.op === 'browser_frame_summary'
              ? (frameRes.frame ?? null)
              : null
          if (!nextFrame && get().browserLifecycle === 'ready' && !shouldSkipInitialCapture()) {
            // INV-V46-SEC4B-04 (Race 2B): Serialize/skip initial capture while first navigation is pending/in-flight.
            const capRun = (async () => {
              const capRes = await client.command({ op: 'capture_browser_frame', session_id: sessionId }).catch(() => null)
              if (isStale() || shouldSkipInitialCapture()) return
              if (capRes && capRes.op === 'browser_frame_captured') nextFrame = capRes.frame
            })()
            const captureSlot = { gen: openGen, sessionId, promise: capRun }
            inFlightInitialCapture = captureSlot
            try {
              await capRun
            } finally {
              if (inFlightInitialCapture === captureSlot) inFlightInitialCapture = null
            }
            if (isStale()) return
          }
          if (diagRes && diagRes.op === 'browser_diagnostics') {
            set({ browserDiagnostics: diagRes.diagnostics } as Partial<T>)
          }
          if (shouldSkipInitialCapture()) return
          const targetFrame = nextFrame ?? get().browserFrame
          set({ browserFrame: targetFrame } as Partial<T>)
          if (targetFrame && get().browserLifecycle === 'ready' && shouldFetchBrowserFrame(openGen, targetFrame)) {
            void get().fetchBrowserFrameBlob(sessionId, targetFrame)
          }
        } catch (err) {
          attempt.openSettled = true
          if (isStale()) return
          if (currentBrowserAttempt === attempt) currentBrowserAttempt = null
          const prevSub = attempt.sub; attempt.sub = null
          if (prevSub) void dropSub(prevSub)
          const error = normalizeProtocolError(err)
          invalidateBrowserSurface({ clearFrame: true, bumpResetSeq: true })
          set({ browserLifecycle: 'closed', browserClosingPending: false, browserLastOpenError: formatProtocolErrorMessage(error) } as Partial<T>)
          deps.pushErrorToast(error)
        }
      }
      attempt.fullOpenPromise = runOpen()
      return attempt.fullOpenPromise
    },

    closeBrowserSession: async (explicitSessionId = null, expectedGen = null) => {
      if (expectedGen !== null && (!currentBrowserAttempt || currentBrowserAttempt.gen !== expectedGen)) return
      if (explicitSessionId !== null && currentBrowserAttempt && currentBrowserAttempt.sessionId !== explicitSessionId) return
      if (!currentBrowserAttempt) {
        await dropSub(undefined, explicitSessionId ?? get().browserSessionId)
        if (!explicitSessionId || !get().browserSessionId || get().browserSessionId === explicitSessionId) {
          invalidateBrowserSurface({ clearFrame: true, clearOpenError: true, bumpResetSeq: true })
          get().resetVisualOverlayState?.()
          set({ browserSessionId: null, browserLifecycle: 'closed', browserClosingPending: false, browserFrame: null, browserLastDraft: null, browserDiagnostics: null } as Partial<T>)
        }
        return
      }
      return teardownBrowserAttempt(currentBrowserAttempt)
    },

    setBrowserScreencastActive: (sessionId, active) =>
      runReadyOp(
        sessionId,
        false,
        async (client, openGen) => {
          screencastSeq += 1
          const mySeq = screencastSeq
          const floorFrameSeq = get().browserFrame?.frame_id.sequence ?? -1
          desiredScreencast = { seq: mySeq, active, floorFrameSeq, inFlight: true }
          const res = await setBrowserScreencast(client, sessionId, active)
          if (openGen !== browserOpenGen || get().client !== client || mySeq !== screencastSeq) return false
          if (desiredScreencast?.seq === mySeq) {
            desiredScreencast = { ...desiredScreencast, inFlight: false }
          }
          if (res.conflict) return false
          if (res.supported) {
            set({ browserScreencastActive: res.active } as Partial<T>)
            return res.active === active
          }
          return true
        },
        false,
      ),

    freezeBrowserForAnnotation: (sessionId) =>
      runReadyOp(
        sessionId,
        null,
        async (client, openGen) => {
          set({ browserFreezePending: true } as Partial<T>)
          try {
            await get().setBrowserScreencastActive(sessionId, false)
            if (openGen !== browserOpenGen || get().client !== client) return null
            const captured = await get().captureBrowserFrame(sessionId)
            if (openGen !== browserOpenGen || get().client !== client) return null
            if (captured && captured.png_byte_len > 0 && get().browserLifecycle === 'ready') {
              await get().fetchBrowserFrameBlob(sessionId, captured)
            }
            return captured
          } finally {
            if (openGen === browserOpenGen && get().client === client) {
              set({ browserFreezePending: false } as Partial<T>)
            }
          }
        },
        false,
      ),

    fetchBrowserFrameBlob: async (sessionId, frame) => {
      const state = get(); const { client } = state
      if (state.browserLifecycle !== 'ready' || state.browserSessionId !== sessionId || frame.frame_id.session_id !== sessionId || frame.png_byte_len <= 0) return null
      const openGen = browserOpenGen; const epoch = state.daemonInstanceEpoch
      const fetchKey = browserFrameKey(openGen, frame)
      browserFrameFetchToken += 1; const fetchToken = browserFrameFetchToken
      activeBrowserFrameFetchKey = fetchKey
      // V43-TRACK-C (INV-V43-08): Double-buffered swap — keep previous Blob URL visible until new Blob is ready.
      set({ browserFrameLoading: true, browserFrameError: null } as Partial<T>)
      const isFenceValid = () => {
        const cur = get()
        return fetchToken === browserFrameFetchToken && openGen === browserOpenGen && cur.client === client &&
          cur.browserSessionId === sessionId && cur.browserLifecycle === 'ready' &&
          cur.daemonInstanceEpoch === epoch && isSameFrameId(cur.browserFrame?.frame_id, frame.frame_id)
      }
      const chunks: Uint8Array[] = []
      let offset = 0; let assembled = 0; let expectedTotal: number | null = null
      let expectedMime: 'image/png' | 'image/jpeg' | null = null
      const maxIter = Math.ceil(MAX_BROWSER_FRAME_TOTAL_BYTES / MAX_BROWSER_FRAME_CHUNK_BYTES) + 2
      const failFrame = () => new Error(i18n.t('browser.frameLoadFailed'))
      try {
        for (let iter = 0; iter < maxIter; iter += 1) {
          if (!isFenceValid()) return null
          const res = await client.query({ op: 'read_browser_frame_chunk', session_id: sessionId, sequence: frame.frame_id.sequence, offset, max_bytes: MAX_BROWSER_FRAME_CHUNK_BYTES })
          if (!isFenceValid()) return null
          const isValidMime = res.op === 'browser_frame_chunk' && (res.mime_type === 'image/png' || res.mime_type === 'image/jpeg')
          if (!isValidMime || res.session_id !== sessionId || res.sequence !== frame.frame_id.sequence || res.offset !== offset || !Number.isInteger(res.total_bytes) || res.total_bytes <= 0 || res.total_bytes > MAX_BROWSER_FRAME_TOTAL_BYTES) throw failFrame()
          const chunkMime: 'image/png' | 'image/jpeg' = res.mime_type === 'image/jpeg' ? 'image/jpeg' : 'image/png'
          if (expectedMime === null) expectedMime = chunkMime
          else if (chunkMime !== expectedMime) throw failFrame()
          if (expectedTotal === null) expectedTotal = res.total_bytes
          else if (res.total_bytes !== expectedTotal) throw failFrame()
          const bytes = decodeBase64Strict(res.data_base64)
          if (!bytes) throw failFrame()
          if (iter === 0 && !matchesImageMagicBytes(expectedMime, bytes)) throw failFrame()
          chunks.push(bytes); assembled += bytes.byteLength
          if (assembled > expectedTotal) throw failFrame()
          if (res.done) {
            if (assembled !== expectedTotal) throw failFrame()
            if (!isFenceValid()) return null
            const blobUrl = URL.createObjectURL(new Blob(chunks as BlobPart[], { type: expectedMime }))
            const [sha256Hex] = await Promise.all([
              computeChunksSha256Hex(chunks, assembled),
              preDecodeBlobUrl(blobUrl),
            ])
            if (!isFenceValid()) { revokeBrowserBlobUrl(blobUrl); return null }
            const latestPrev = get().browserFrameBlobUrl
            loadedBrowserFrameKey = fetchKey
            if (sha256Hex) get().setBrushScreenshotRef?.(sha256Hex)
            const deferRevoke = mountedBrowserSurfaceCount > 0 && !isDocumentHiddenNow()
            if (latestPrev && latestPrev !== blobUrl && deferRevoke) {
              pendingRevokeBlobUrls.add(latestPrev)
              while (pendingRevokeBlobUrls.size > MAX_PENDING_REVOKE_BLOBS) {
                const oldest = pendingRevokeBlobUrls.values().next().value
                if (!oldest || oldest === blobUrl) break
                pendingRevokeBlobUrls.delete(oldest)
                if (oldest !== latestPrev) revokeBrowserBlobUrl(oldest)
              }
            }
            set({ browserFrameBlobUrl: blobUrl, browserFrameLoading: false, browserFrameError: null } as Partial<T>)
            if (latestPrev && latestPrev !== blobUrl && !deferRevoke) {
              revokeBrowserBlobUrl(latestPrev)
              flushPendingRevokeBlobs(blobUrl)
            }
            return blobUrl
          }
          if (typeof res.next_offset !== 'number' || !Number.isInteger(res.next_offset) || res.next_offset <= offset || res.next_offset > expectedTotal || res.next_offset !== assembled) throw failFrame()
          offset = res.next_offset
        }
        throw failFrame()
      } catch (err) {
        if (!isFenceValid()) return null
        const pe = normalizeProtocolError(err)
        const isTransientEviction = pe.code === 'conflict' || pe.code === 'not_found'
        if (isTransientEviction && get().browserFrameBlobUrl) {
          // INV-V44-08: Preserve previous rendered frame on transient ring-buffer eviction (zero white flash).
          set({ browserFrameLoading: false, browserFrameError: null } as Partial<T>)
          return null
        }
        const msg = err instanceof Error && err.message === i18n.t('browser.frameLoadFailed') ? err.message : formatProtocolErrorMessage(pe)
        const prevBlob = get().browserFrameBlobUrl
        loadedBrowserFrameKey = null
        set({ browserFrameBlobUrl: null, browserFrameLoading: false, browserFrameError: msg } as Partial<T>)
        revokeBrowserBlobUrl(prevBlob)
        flushPendingRevokeBlobs(null)
        return null
      } finally {
        if (activeBrowserFrameFetchKey === fetchKey) activeBrowserFrameFetchKey = null
      }
    },

    navigateBrowser: async (sessionId, action) => {
      const state = get()
      if (state.browserLifecycle !== 'ready' || state.browserSessionId !== sessionId) return false
      const { client } = state; const openGen = browserOpenGen; browserOpGen += 1; const opGen = browserOpGen
      const prevFrame = state.browserFrame
      const isDirectNavigate = action.kind === 'navigate'
      const isFileUrl = isDirectNavigate && isFileUrlString(action.url)
      if (isFileUrl) {
        // INV-V46-SEC4-05: Non-destructive localized guidance for blocked file:// URLs —
        // never close, clear, or invalidate the ready browser session or current frame.
        set({ browserNavigationNotice: i18n.t('errors.browserFileUrlBlocked') } as Partial<T>)
        deps.pushErrorToast({
          code: 'validation_failed',
          message:
            'file:// URLs are blocked in the built-in browser for security; serve the page over http://127.0.0.1:<port>.',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
        return false
      }
      set({ browserNavigationNotice: null } as Partial<T>)
      if (isDirectNavigate) {
        invalidateBrowserSurface({ clearFrame: true, bumpResetSeq: true })
      }
      activeNavigationCount += 1
      clearEmptyFrameSelfHealTimers()
      const safeAction: BrowserNavigationAction = action.kind === 'set_viewport' ? { kind: 'set_viewport', viewport: clampBrowserViewport(action.viewport) } : action
      try {
        if (
          inFlightInitialCapture &&
          inFlightInitialCapture.sessionId === sessionId &&
          inFlightInitialCapture.gen === openGen
        ) {
          await inFlightInitialCapture.promise.catch(() => {})
          if (openGen !== browserOpenGen || opGen !== browserOpGen || get().client !== client) return false
        }
        await client.command({ op: 'navigate_browser', session_id: sessionId, action: safeAction })
        if (openGen !== browserOpenGen || opGen !== browserOpGen || get().client !== client) return false
        if (isDirectNavigate) set({ browserNavigatedInGen: openGen } as Partial<T>)
        const [frameRes, diagRes] = await Promise.all([
          client.query({ op: 'get_browser_frame_summary', session_id: sessionId }).catch(() => null),
          client.query({ op: 'get_browser_diagnostics', session_id: sessionId, limit: 128 }).catch(() => null),
        ])
        if (openGen !== browserOpenGen || opGen !== browserOpGen || get().client !== client) return false
        const summaryFrame = frameRes && frameRes.op === 'browser_frame_summary' ? (frameRes.frame ?? null) : null
        const streamFrame = isDirectNavigate ? get().browserFrame : null
        const nextFrame = summaryFrame && streamFrame ? (streamFrame.frame_id.sequence > summaryFrame.frame_id.sequence ? streamFrame : summaryFrame) : (summaryFrame ?? streamFrame ?? null)
        const nextDiag = diagRes && diagRes.op === 'browser_diagnostics' ? diagRes.diagnostics : get().browserDiagnostics
        if (!nextFrame) { invalidateBrowserSurface({ clearFrame: true, bumpResetSeq: !isDirectNavigate }); set({ browserFrame: null, browserDiagnostics: nextDiag } as Partial<T>); return true }
        set((s) => ({
          browserFrame: nextFrame,
          browserDiagnostics: nextDiag,
          browserFrameResetSeq: isDirectNavigate ? s.browserFrameResetSeq : s.browserFrameResetSeq + 1,
        }) as Partial<T>)
        if (get().browserLifecycle === 'ready' && shouldFetchBrowserFrame(openGen, nextFrame)) void get().fetchBrowserFrameBlob(sessionId, nextFrame)
        return true
      } catch (err) {
        if (openGen === browserOpenGen && get().client === client) {
          const pe = normalizeProtocolError(err)
          if (isFileUrlBlockedError(pe)) {
            set({ browserNavigationNotice: i18n.t('errors.browserFileUrlBlocked') } as Partial<T>)
          }
          if (isDirectNavigate && opGen === browserOpGen && prevFrame) {
            set({ browserFrame: prevFrame } as Partial<T>)
            if (prevFrame.png_byte_len > 0 && get().browserLifecycle === 'ready') {
              void get().fetchBrowserFrameBlob(sessionId, prevFrame)
            }
          }
          deps.pushErrorToast(pe)
        }
        return false
      } finally {
        activeNavigationCount = Math.max(0, activeNavigationCount - 1)
      }
    },

    captureBrowserFrame: (sessionId, options) =>
      runReadyOp(
        sessionId,
        null,
        async (client, openGen) => {
          const res = await client.command({ op: 'capture_browser_frame', session_id: sessionId })
          if (openGen !== browserOpenGen || get().client !== client || res.op !== 'browser_frame_captured') return null
          set({ browserFrame: res.frame } as Partial<T>)
          if (res.frame.png_byte_len > 0 && get().browserLifecycle === 'ready') void get().fetchBrowserFrameBlob(sessionId, res.frame)
          return res.frame
        },
        !options?.silent,
      ),

    refreshBrowserDiagnostics: async (sessionId) => {
      await runReadyOp(sessionId, undefined, async (client, openGen) => {
        const res = await client.query({ op: 'get_browser_diagnostics', session_id: sessionId, limit: 128 })
        if (openGen === browserOpenGen && get().client === client && res.op === 'browser_diagnostics') set({ browserDiagnostics: res.diagnostics } as Partial<T>)
      }, false)
    },

    annotateBrowserElement: (sessionId, frameId, point, userNote) =>
      runReadyOp(sessionId, null, async (client, openGen) => {
        const res = await client.command({ op: 'annotate_browser_element', session_id: sessionId, frame_id: frameId, point, user_note: userNote })
        if (openGen !== browserOpenGen || get().client !== client || res.op !== 'browser_element_annotated') return null
        set({ browserLastDraft: res.draft } as Partial<T>)
        return res.draft
      }),

    dispatchBrowserInput: (sessionId, action) =>
      runReadyOp(sessionId, false, async (client) => {
        const req = { op: 'dispatch_browser_input' as const, session_id: sessionId, action } as unknown as CommandRequest
        const res = await client.command(req)
        return res.op === 'browser_input_dispatched' ? res.dispatched : false
      }),

    registerBrowserFrameSurface: () => {
      mountedBrowserSurfaceCount += 1
      let active = true
      return () => {
        if (!active) return
        active = false
        mountedBrowserSurfaceCount = Math.max(0, mountedBrowserSurfaceCount - 1)
        if (mountedBrowserSurfaceCount === 0) {
          flushPendingRevokeBlobs(get().browserFrameBlobUrl)
        }
      }
    },

    ackBrowserFrameBlobRendered: (loadedUrl) => {
      flushPendingRevokeBlobs(loadedUrl)
    },

    releaseInactiveBrowserResources: () => {
      const curBlob = get().browserFrameBlobUrl
      loadedBrowserFrameKey = null
      activeBrowserFrameFetchKey = null
      set({
        browserFrameBlobUrl: null,
        browserFrameLoading: false,
        browserDiagnostics: null,
      } as Partial<T>)
      revokeBrowserBlobUrl(curBlob)
      flushPendingRevokeBlobs(null)
    },

    openUrlInBrowserSidecar: async (url) => {
      const targetUrl = url.trim()
      if (!targetUrl) return
      if (isFileUrlString(targetUrl)) {
        set({
          sidecarTab: 'browser',
          sidecarOpen: true,
          browserNavigationNotice: i18n.t('errors.browserFileUrlBlocked'),
        } as Partial<T>)
        get().openWorkbenchTab('browser')
        deps.pushErrorToast({
          code: 'validation_failed',
          message:
            'file:// URLs are blocked in the built-in browser for security; serve the page over http://127.0.0.1:<port>.',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
        return
      }
      set({ browserUrl: targetUrl, sidecarTab: 'browser', sidecarOpen: true, browserNavigationNotice: null } as Partial<T>)
      get().openWorkbenchTab('browser')
      pendingOpenUrlTarget = targetUrl
      if (openUrlInFlight) return openUrlInFlight
      let run: Promise<void> | null = null
      run = (async () => {
        try {
          while (pendingOpenUrlTarget !== null) {
            const nextUrl = pendingOpenUrlTarget
            pendingOpenUrlTarget = null
            const sid = get().activeSessionId
            if (!sid) break
            if (get().browserLifecycle !== 'ready' || get().browserSessionId !== sid) {
              await get().openBrowserSession(sid, null, { deferInitialCapture: true })
            }
            // If a newer URL arrived while opening, skip navigating to the stale URL.
            if (pendingOpenUrlTarget !== null) continue
            if (get().browserLifecycle === 'ready' && get().browserSessionId === sid) {
              await get().navigateBrowser(sid, { kind: 'navigate', url: nextUrl })
            }
          }
        } finally {
          if (openUrlInFlight === run) openUrlInFlight = null
        }
      })()
      openUrlInFlight = run
      return run
    },

    applyCuaEmergencyStopAck: (ack, source) => {
      const scopeLabel = ack.scope === 'local_cua_and_browser_write_leases' ? i18n.t('cua.scopeLocalAndBrowser') : i18n.t('cua.scopeSessionOnly')
      if (ack.outcome === 'stopped') {
        set((s) => ({ cuaError: null, lastCuaStopAck: ack, lastCuaStopSource: source, cuaSnapshot: s.cuaSnapshot ? { ...s.cuaSnapshot, state: ack.state } : s.cuaSnapshot, cuaAnnouncement: i18n.t('cua.stopAnnounce', { ms: ack.frozen_within_ms, scope: scopeLabel, count: ack.affected_run_count }) }) as Partial<T>)
        return { ok: true, frozenMs: ack.frozen_within_ms, ack }
      }
      if (ack.outcome === 'draining') {
        set({ cuaError: null, lastCuaStopAck: ack, lastCuaStopSource: source, cuaAnnouncement: i18n.t('cua.stopDrainingAnnounce', { scope: scopeLabel, count: ack.affected_run_count }) } as Partial<T>)
        return { ok: true, frozenMs: ack.frozen_within_ms, ack }
      }
      if (ack.outcome === 'quarantined') {
        set({ cuaError: null, lastCuaStopAck: ack, lastCuaStopSource: source, cuaAnnouncement: i18n.t('cua.stopQuarantinedAnnounce', { scope: scopeLabel, count: ack.affected_run_count, reason: ack.reason ?? i18n.t('cua.outcomeQuarantined') }) } as Partial<T>)
        return { ok: false, frozenMs: ack.frozen_within_ms, ack }
      }
      const reasonText = ack.reason || i18n.t('cua.outcomeRejected')
      const error: ProtocolError = { code: 'cua_unsupported', message: reasonText, retryable: false, recovery_action: { kind: 'none' } }
      set({ lastCuaStopAck: ack, lastCuaStopSource: source, cuaError: error, cuaAnnouncement: i18n.t('cua.stopFailedAnnounce', { message: reasonText }) } as Partial<T>)
      return { ok: false, ack, error }
    },

    emergencyStopCua: async () => {
      const { client, activeSessionId } = get()
      set({ cuaError: null } as Partial<T>)
      try {
        const res = await client.command({ op: 'emergency_stop_cua', session_id: activeSessionId })
        return res.op === 'cua_emergency_stopped' ? get().applyCuaEmergencyStopAck(res.ack, 'ui_button') : { ok: false }
      } catch (err) {
        const error = normalizeProtocolError(err)
        set({ cuaError: error, cuaAnnouncement: i18n.t('cua.stopFailedAnnounce', { message: error.message }) } as Partial<T>)
        return { ok: false, error }
      }
    },

    controlCuaRun: async (action) => {
      const { client, cuaSnapshot } = get()
      if (!cuaSnapshot) return
      set({ cuaError: null } as Partial<T>)
      try {
        const res = await client.command({ op: 'control_cua_run', cua_run_id: cuaSnapshot.cua_run_id, action })
        if (res.op === 'cua_control_ack') set({ cuaSnapshot: res.snapshot, lastCuaStopAck: null, lastCuaStopSource: null } as Partial<T>)
      } catch (err) { set({ cuaError: normalizeProtocolError(err) } as Partial<T>) }
    },

    clearCuaError: () => set({ cuaError: null } as Partial<T>),
    clearLastCuaStopAck: () => set({ lastCuaStopAck: null, lastCuaStopSource: null } as Partial<T>),
  }

  return { slice, invalidateBrowserSurface, resetBrowserState, applyCuaGlobalSnapshot }
}
