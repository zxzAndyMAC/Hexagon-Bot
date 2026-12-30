// Wave 3.4B + D70 Strict Offline HTML Artifact Sandbox Frame (D42-2 / INV-D70-08).
// - Tauri mode: stages HTML via `stageArtifactPreview` -> `<iframe sandbox="allow-scripts" referrerPolicy="no-referrer" src="hex-artifact://localhost/...">`
// - Non-Tauri (Demo/browser/Vitest) mode: preserves existing Blob URL path verbatim.
// - Triple-verified postMessage (`event.source === iframe.contentWindow && event.origin === 'null' && channel === channelToken`)
// - 5 whitelisted channels: resize (16ms throttle + [120,4000] clamp), export_request (intent only),
//   link_click (strict https:// + 5s cooldown + AlertDialog default Cancel), theme_sync (zero reload),
//   activity (2000ms-throttled iframe user-activity heartbeat).
// - Tripwire: `load >= 2` immediately destroys iframe, revokes staged token or Blob URL, and falls back to source.
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ExternalLink, ShieldAlert } from 'lucide-react'
import { useAppStore } from '@/store'
import type { ArtifactExportKind } from '@/transport'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog'
import {
  ARTIFACT_HEIGHT_THROTTLE_MS,
  ARTIFACT_IFRAME_SANDBOX,
  buildSandboxedHtmlDocument,
  clampIframeHeight,
  generateChannelToken,
  LINK_COOLDOWN_MS,
  readHostThemeTokens,
  validateExternalHttpsHref,
} from './artifactCsp'

const VALID_EXPORT_KINDS = new Set<ArtifactExportKind>(['html', 'svg', 'png', 'md', 'csv', 'json'])
const ARTIFACT_PREVIEW_URL_PREFIX = 'hex-artifact://localhost/'
const MAX_TRACKED_REVOKED_TOKENS = 64

function zeroIframeBeforeTeardown(iframe: HTMLIFrameElement | null): void {
  if (!iframe) return
  try {
    iframe.src = 'about:blank'
  } catch {
    // ignore detached frame
  }
}

function isValidArtifactPreviewToken(token: unknown): token is string {
  return typeof token === 'string' && token.length > 0 && !/[\s/?#\\]/.test(token)
}

interface SandboxSession {
  channelToken: string
  frameSrc: string
  stagedToken: string | null
}

export interface SandboxHeightBounds {
  min: number
  max: number
  initial: number
  debounceMs: number
  deadbandPx: number
}

const DEFAULT_INLINE_HEIGHT_BOUNDS: SandboxHeightBounds = {
  min: 140,
  max: 460,
  initial: 240,
  debounceMs: 80,
  deadbandPx: 6,
}

function buildInlineAutoResizeSnippet(channelToken: string): string {
  const tokenJson = JSON.stringify(channelToken)
  return `<script>(function(){var T=${tokenJson};var ro=null;function report(){if(document.hidden)return;try{var b=document.body,d=document.documentElement;var h=Math.ceil(Math.max(b?b.scrollHeight:0,d?d.scrollHeight:0));if(h>0){window.parent.postMessage({channel:T,type:'resize',height:h},'*');}}catch(_){}}function teardown(){if(ro){try{ro.disconnect();}catch(_){}ro=null;}}window.addEventListener('load',report);window.addEventListener('pagehide',teardown);window.addEventListener('unload',teardown);if(typeof ResizeObserver!=='undefined'){try{ro=new ResizeObserver(report);if(document.body)ro.observe(document.body);}catch(_){}}setTimeout(report,60);})();</script>`
}

function injectInlineResizeReporter(htmlDoc: string, channelToken: string): string {
  const snippet = buildInlineAutoResizeSnippet(channelToken)
  const closeBodyIdx = htmlDoc.lastIndexOf('</body>')
  if (closeBodyIdx >= 0) {
    return `${htmlDoc.slice(0, closeBodyIdx)}${snippet}${htmlDoc.slice(closeBodyIdx)}`
  }
  return `${htmlDoc}${snippet}`
}

export interface ArtifactSandboxFrameProps {
  content: string
  revision: number
  title: string
  viewportMode: 'desktop' | 'mobile'
  isResizing: boolean
  onFallback: (reason: string) => void
  onExportRequest: (kind: ArtifactExportKind, filenameSuggested: string) => void
  variant?: 'workbench' | 'inline'
  heightBounds?: SandboxHeightBounds
  lightCanvasOverride?: boolean
  onHeightChange?: (height: number, overflowing: boolean) => void
  onReady?: () => void
  onActivity?: () => void
  onStageError?: (reason: string) => void
}

export function ArtifactSandboxFrame({
  content,
  revision,
  title,
  viewportMode,
  isResizing,
  onFallback,
  onExportRequest,
  variant = 'workbench',
  heightBounds,
  lightCanvasOverride = false,
  onHeightChange,
  onReady,
  onActivity,
  onStageError,
}: ArtifactSandboxFrameProps) {
  const { t } = useTranslation()
  const themePref = useAppStore((s) => s.themePref)
  const client = useAppStore((s) => s.client)
  const pushToast = useAppStore((s) => s.pushToast)

  const isInline = variant === 'inline'
  const inlineMin = heightBounds?.min ?? DEFAULT_INLINE_HEIGHT_BOUNDS.min
  const inlineMax = heightBounds?.max ?? DEFAULT_INLINE_HEIGHT_BOUNDS.max
  const inlineInitial = heightBounds?.initial ?? DEFAULT_INLINE_HEIGHT_BOUNDS.initial
  const inlineDebounceMs = heightBounds?.debounceMs ?? DEFAULT_INLINE_HEIGHT_BOUNDS.debounceMs
  const inlineDeadbandPx = heightBounds?.deadbandPx ?? DEFAULT_INLINE_HEIGHT_BOUNDS.deadbandPx
  const initialHeight = isInline ? inlineInitial : 420

  const iframeRef = useRef<HTMLIFrameElement | null>(null)
  const lastIframeElRef = useRef<HTMLIFrameElement | null>(null)
  const mountedRef = useRef(true)
  const loadCountsBySrcRef = useRef(new Map<string, number>())
  const lastHeightUpdateRef = useRef(0)
  const pendingHeightTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const currentHeightRef = useRef(initialHeight)
  const currentOverflowRef = useRef(false)
  const lastLinkClickAtRef = useRef(0)
  const blobUrlRef = useRef<string | null>(null)
  const activeSessionRef = useRef<SandboxSession | null>(null)
  const revokedTokensRef = useRef<Set<string>>(new Set())
  const retryCountRef = useRef(0)
  const onFallbackRef = useRef(onFallback)
  const onHeightChangeRef = useRef(onHeightChange)
  const onReadyRef = useRef(onReady)
  const onActivityRef = useRef(onActivity)
  const onStageErrorRef = useRef(onStageError)
  const lightCanvasOverrideRef = useRef(lightCanvasOverride)
  const fallbackSecurityMsgRef = useRef(t('artifacts.fallbackSecurityIntercept'))

  const [sandboxSession, setSandboxSession] = useState<SandboxSession | null>(null)
  const [destroyedSrc, setDestroyedSrc] = useState<string | null>(null)
  const [frameHeight, setFrameHeight] = useState(initialHeight)
  const [hasExplicitResize, setHasExplicitResize] = useState(false)
  const [pendingExternalUrl, setPendingExternalUrl] = useState<string | null>(null)
  const [openingExternal, setOpeningExternal] = useState(false)
  const [retryNonce, setRetryNonce] = useState(0)

  useEffect(() => {
    onFallbackRef.current = onFallback
  }, [onFallback])

  useEffect(() => {
    onHeightChangeRef.current = onHeightChange
  }, [onHeightChange])

  useEffect(() => {
    onReadyRef.current = onReady
  }, [onReady])

  useEffect(() => {
    onActivityRef.current = onActivity
  }, [onActivity])

  useEffect(() => {
    onStageErrorRef.current = onStageError
  }, [onStageError])

  useEffect(() => {
    lightCanvasOverrideRef.current = lightCanvasOverride
  }, [lightCanvasOverride])

  useEffect(() => {
    retryCountRef.current = 0
  }, [content, revision, client])

  useEffect(() => {
    fallbackSecurityMsgRef.current = t('artifacts.fallbackSecurityIntercept')
  }, [t])

  // Run before DOM detachment so WKWebView synchronously zeroes the live iframe before token/Blob revocation.
  useLayoutEffect(() => {
    return () => {
      zeroIframeBeforeTeardown(iframeRef.current ?? lastIframeElRef.current)
      lastIframeElRef.current = null
    }
  }, [])

  useEffect(() => {
    mountedRef.current = true
    const revokedTokens = revokedTokensRef.current
    return () => {
      mountedRef.current = false
      revokedTokens.clear()
    }
  }, [])

  const revokeStagedTokenOnce = (
    revokeFn: ((token: string) => Promise<void>) | undefined,
    token: string | null,
  ) => {
    if (!token || !revokeFn || revokedTokensRef.current.has(token)) return
    if (revokedTokensRef.current.size >= MAX_TRACKED_REVOKED_TOKENS) {
      const oldest = revokedTokensRef.current.values().next().value
      if (oldest !== undefined) revokedTokensRef.current.delete(oldest)
    }
    revokedTokensRef.current.add(token)
    void revokeFn(token).catch(() => {})
  }

  // StrictMode-safe preview lifecycle:
  // - Tauri mode (`client.stageArtifactPreview` present): stage via `hex-artifact://localhost/<token>` and revoke on cleanup/race/tripwire.
  // - Browser/Demo/Vitest mode: preserve Blob URL lifecycle verbatim.
  // Depends ONLY on [content, revision, client] so theme_sync NEVER rebuilds/restages or reloads the iframe.
  useEffect(() => {
    let cancelled = false
    if (pendingHeightTimerRef.current) {
      clearTimeout(pendingHeightTimerRef.current)
      pendingHeightTimerRef.current = null
    }
    const loadCountsBySrc = loadCountsBySrcRef.current
    const token = generateChannelToken()
    const rawTheme = readHostThemeTokens()
    const initialTheme =
      isInline && lightCanvasOverrideRef.current
        ? { mode: 'light' as const, tokens: { ...rawTheme.tokens, '--surface': '#ffffff', '--ink': '#18181b' } }
        : rawTheme
    const baseHtmlDoc = buildSandboxedHtmlDocument(content, token, initialTheme)
    const htmlDoc = isInline ? injectInlineResizeReporter(baseHtmlDoc, token) : baseHtmlDoc
    const stagePreview = client.stageArtifactPreview?.bind(client)
    const revokePreview = client.revokeArtifactPreview?.bind(client)

    if (stagePreview) {
      let stagedTokenForCleanup: string | null = null
      let cleanupFrameSrc: string | null = null
      void stagePreview(htmlDoc)
        .then((staged) => {
          const hasValidToken = Boolean(staged) && isValidArtifactPreviewToken(staged.token)
          const valid =
            hasValidToken &&
            typeof staged.url === 'string' &&
            staged.url === `${ARTIFACT_PREVIEW_URL_PREFIX}${staged.token}`
          if (!valid) {
            if (hasValidToken) {
              revokeStagedTokenOnce(revokePreview, staged.token)
            }
            if (!cancelled && mountedRef.current) {
              activeSessionRef.current = null
              setSandboxSession(null)
              if (isInline && onStageErrorRef.current) {
                onStageErrorRef.current(fallbackSecurityMsgRef.current)
              } else {
                onFallbackRef.current(fallbackSecurityMsgRef.current)
              }
            }
            return
          }
          if (cancelled || !mountedRef.current) {
            revokeStagedTokenOnce(revokePreview, staged.token)
            return
          }
          stagedTokenForCleanup = staged.token
          cleanupFrameSrc = staged.url
          loadCountsBySrc.delete(staged.url)
          const nextSession: SandboxSession = {
            channelToken: token,
            frameSrc: staged.url,
            stagedToken: staged.token,
          }
          activeSessionRef.current = nextSession
          setPendingExternalUrl(null)
          setOpeningExternal(false)
          setDestroyedSrc(null)
          setHasExplicitResize(false)
          currentHeightRef.current = initialHeight
          currentOverflowRef.current = false
          setFrameHeight(initialHeight)
          setSandboxSession(nextSession)
        })
        .catch(() => {
          if (cancelled || !mountedRef.current) return
          activeSessionRef.current = null
          setSandboxSession(null)
          if (isInline && retryCountRef.current < 1) {
            retryCountRef.current += 1
            setRetryNonce((n) => n + 1)
            return
          }
          if (isInline && onStageErrorRef.current) {
            onStageErrorRef.current(fallbackSecurityMsgRef.current)
          } else {
            onFallbackRef.current(fallbackSecurityMsgRef.current)
          }
        })

      return () => {
        cancelled = true
        if (pendingHeightTimerRef.current) {
          clearTimeout(pendingHeightTimerRef.current)
          pendingHeightTimerRef.current = null
        }
        const srcToClear = cleanupFrameSrc
        if (srcToClear) {
          loadCountsBySrc.delete(srcToClear)
        }
        activeSessionRef.current = null
        if (mountedRef.current && srcToClear) {
          setSandboxSession((cur) => (cur?.frameSrc === srcToClear ? null : cur))
        }
        if (stagedTokenForCleanup) {
          zeroIframeBeforeTeardown(iframeRef.current ?? lastIframeElRef.current)
          revokeStagedTokenOnce(revokePreview, stagedTokenForCleanup)
          stagedTokenForCleanup = null
        }
      }
    }

    const blob = new Blob([htmlDoc], { type: 'text/html;charset=utf-8' })
    const url = URL.createObjectURL(blob)
    blobUrlRef.current = url
    loadCountsBySrc.delete(url)
    const nextSession: SandboxSession = {
      channelToken: token,
      frameSrc: url,
      stagedToken: null,
    }
    activeSessionRef.current = nextSession
    queueMicrotask(() => {
      if (cancelled || !mountedRef.current) return
      setPendingExternalUrl(null)
      setOpeningExternal(false)
      setDestroyedSrc(null)
      setHasExplicitResize(false)
      currentHeightRef.current = initialHeight
      currentOverflowRef.current = false
      setFrameHeight(initialHeight)
      setSandboxSession(nextSession)
    })
    return () => {
      cancelled = true
      if (pendingHeightTimerRef.current) {
        clearTimeout(pendingHeightTimerRef.current)
        pendingHeightTimerRef.current = null
      }
      loadCountsBySrc.delete(url)
      if (blobUrlRef.current === url) {
        blobUrlRef.current = null
      }
      if (activeSessionRef.current?.frameSrc === url) {
        activeSessionRef.current = null
      }
      if (mountedRef.current) {
        setSandboxSession((cur) => (cur?.frameSrc === url ? null : cur))
      }
      zeroIframeBeforeTeardown(iframeRef.current ?? lastIframeElRef.current)
      URL.revokeObjectURL(url)
    }
  }, [content, revision, client, isInline, initialHeight, retryNonce])

  const channelToken = sandboxSession?.channelToken ?? null
  const activeFrameSrc =
    sandboxSession && destroyedSrc !== sandboxSession.frameSrc ? sandboxSession.frameSrc : null

  // Hot-sync D37 light/dark CSS tokens into iframe via postMessage (zero Blob rebuild / zero reload).
  useEffect(() => {
    if (!channelToken) return
    const syncTheme = () => {
      const win = iframeRef.current?.contentWindow
      if (!win) return
      const rawPayload = readHostThemeTokens()
      const payload =
        isInline && lightCanvasOverride
          ? {
              mode: 'light' as const,
              tokens: { ...rawPayload.tokens, '--surface': '#ffffff', '--ink': '#18181b' },
            }
          : rawPayload
      try {
        win.postMessage({ channel: channelToken, type: 'theme_sync', ...payload }, '*')
      } catch {
        // ignore detached frame
      }
    }
    syncTheme()
    if (typeof document === 'undefined' || typeof MutationObserver === 'undefined') return
    const observer = new MutationObserver(() => syncTheme())
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] })
    return () => observer.disconnect()
  }, [channelToken, themePref, isInline, lightCanvasOverride])

  // Strict triple-verified postMessage receiver.
  useEffect(() => {
    if (!channelToken) return
    const onMessage = (event: MessageEvent) => {
      const iframeWin = iframeRef.current?.contentWindow
      if (!iframeWin || event.source !== iframeWin) return
      if (event.origin !== 'null') return
      const data = event.data as Record<string, unknown> | null | undefined
      if (!data || typeof data !== 'object' || data.channel !== channelToken) return

      if (data.type === 'activity') {
        onActivityRef.current?.()
        return
      }

      if (data.type === 'resize') {
        if (isInline) {
          if (typeof data.height !== 'number' || !Number.isFinite(data.height) || data.height <= 0) return
          const rounded = Math.round(data.height)
          const clamped = Math.max(inlineMin, Math.min(inlineMax, rounded))
          const overflowing = rounded > inlineMax
          if (
            Math.abs(clamped - currentHeightRef.current) < inlineDeadbandPx &&
            overflowing === currentOverflowRef.current
          ) {
            return
          }
          if (pendingHeightTimerRef.current) clearTimeout(pendingHeightTimerRef.current)
          pendingHeightTimerRef.current = setTimeout(() => {
            pendingHeightTimerRef.current = null
            if (!mountedRef.current) return
            currentHeightRef.current = clamped
            currentOverflowRef.current = overflowing
            setHasExplicitResize(true)
            setFrameHeight(clamped)
            onHeightChangeRef.current?.(clamped, overflowing)
          }, inlineDebounceMs)
          return
        }
        const clamped = clampIframeHeight(data.height)
        if (clamped === null) return
        const now = Date.now()
        const elapsed = now - lastHeightUpdateRef.current
        if (elapsed >= ARTIFACT_HEIGHT_THROTTLE_MS) {
          lastHeightUpdateRef.current = now
          setHasExplicitResize(true)
          setFrameHeight(clamped)
        } else {
          if (pendingHeightTimerRef.current) clearTimeout(pendingHeightTimerRef.current)
          pendingHeightTimerRef.current = setTimeout(() => {
            pendingHeightTimerRef.current = null
            lastHeightUpdateRef.current = Date.now()
            setHasExplicitResize(true)
            setFrameHeight(clamped)
          }, ARTIFACT_HEIGHT_THROTTLE_MS - elapsed)
        }
        return
      }

      if (data.type === 'export_request') {
        const kind = data.kind as ArtifactExportKind
        if (!VALID_EXPORT_KINDS.has(kind)) return
        const suggested =
          typeof data.filenameSuggested === 'string' && data.filenameSuggested.trim()
            ? data.filenameSuggested.trim()
            : `${title || 'artifact'}.${kind}`
        // Security invariant: ignore any bytes in message; host exports host-owned content ONLY.
        onExportRequest(kind, suggested)
        return
      }

      if (data.type === 'link_click') {
        const safeHref = validateExternalHttpsHref(data.href)
        if (!safeHref) return
        const now = Date.now()
        if (now - lastLinkClickAtRef.current < LINK_COOLDOWN_MS) return
        lastLinkClickAtRef.current = now
        setPendingExternalUrl(safeHref)
      }
    }

    window.addEventListener('message', onMessage)
    return () => {
      window.removeEventListener('message', onMessage)
      if (pendingHeightTimerRef.current) {
        clearTimeout(pendingHeightTimerRef.current)
        pendingHeightTimerRef.current = null
      }
    }
  }, [channelToken, title, onExportRequest, isInline, inlineMin, inlineMax, inlineDebounceMs, inlineDeadbandPx])

  const handleLoad = (expectedSrc: string) => {
    if (activeSessionRef.current?.frameSrc !== expectedSrc) return
    const nextCount = (loadCountsBySrcRef.current.get(expectedSrc) ?? 0) + 1
    loadCountsBySrcRef.current.set(expectedSrc, nextCount)
    if (nextCount >= 2) {
      // Tripwire: same frame loaded >= 2 times -> destroy iframe, revoke staged token or Blob URL, fallback to source.
      const session = activeSessionRef.current
      const currentStagedToken = session?.stagedToken ?? null
      blobUrlRef.current = null
      activeSessionRef.current = null
      loadCountsBySrcRef.current.delete(expectedSrc)
      setDestroyedSrc(expectedSrc)
      zeroIframeBeforeTeardown(iframeRef.current ?? lastIframeElRef.current)
      if (currentStagedToken) {
        revokeStagedTokenOnce(client.revokeArtifactPreview?.bind(client), currentStagedToken)
      } else {
        URL.revokeObjectURL(expectedSrc)
      }
      onFallback(t('artifacts.fallbackSecurityIntercept'))
      return
    }
    const win = iframeRef.current?.contentWindow
    if (win && channelToken) {
      const rawPayload = readHostThemeTokens()
      const payload =
        isInline && lightCanvasOverride
          ? {
              mode: 'light' as const,
              tokens: { ...rawPayload.tokens, '--surface': '#ffffff', '--ink': '#18181b' },
            }
          : rawPayload
      try {
        win.postMessage({ channel: channelToken, type: 'theme_sync', ...payload }, '*')
      } catch {
        // ignore detached frame
      }
    }
    onReadyRef.current?.()
  }

  const handleFrameError = () => {
    if (!isInline) return
    if (retryCountRef.current < 1) {
      retryCountRef.current += 1
      setRetryNonce((n) => n + 1)
      return
    }
    onStageErrorRef.current?.(fallbackSecurityMsgRef.current)
  }

  const handleConfirmExternalLink = async () => {
    if (!pendingExternalUrl) return
    const target = pendingExternalUrl
    const capturedClient = client
    if (!capturedClient.openExternalHttps) {
      if (capturedClient.mode !== 'tauri') {
        pushToast({ tone: 'info', text: t('artifacts.externalLinkUnavailable') })
        setPendingExternalUrl(null)
        return
      }
      pushToast({ tone: 'err', text: t('artifacts.externalLinkUnavailable') })
      return
    }
    setOpeningExternal(true)
    try {
      await capturedClient.openExternalHttps(target)
      if (!mountedRef.current || useAppStore.getState().client !== capturedClient) return
      setPendingExternalUrl(null)
    } catch {
      if (!mountedRef.current || useAppStore.getState().client !== capturedClient) return
      pushToast({ tone: 'err', text: t('artifacts.externalLinkFailed') })
    } finally {
      if (mountedRef.current && useAppStore.getState().client === capturedClient) {
        setOpeningExternal(false)
      }
    }
  }

  return (
    <div
      data-slot="artifact-sandbox-container"
      data-sandbox-variant={variant}
      data-channel-token-bound="true"
      className={
        isInline
          ? 'flex w-full justify-center overflow-hidden'
          : 'flex h-full min-h-0 w-full justify-center overflow-auto bg-canvas/40 p-3'
      }
    >
      <div
        className={
          isInline
            ? [
                'flex w-full flex-col overflow-hidden',
                lightCanvasOverride ? 'bg-white/95' : 'bg-surface',
                isResizing ? 'pointer-events-none' : '',
              ].join(' ')
            : [
                'flex flex-col min-h-[120px] overflow-hidden rounded-[var(--r-card)] bg-surface shadow-[var(--shadow-card)] ring-1 ring-line transition-[width] duration-150',
                hasExplicitResize ? 'h-fit shrink-0' : 'h-full',
                viewportMode === 'mobile' ? 'w-[390px] max-w-full' : 'w-full',
                isResizing ? 'pointer-events-none' : '',
              ].join(' ')
        }
      >
        {activeFrameSrc && (
          <iframe
            key={activeFrameSrc}
            ref={(el) => {
              iframeRef.current = el
              if (el) lastIframeElRef.current = el
            }}
            data-slot="artifact-sandbox-iframe"
            title={title}
            sandbox={ARTIFACT_IFRAME_SANDBOX}
            referrerPolicy="no-referrer"
            src={activeFrameSrc}
            onLoad={() => handleLoad(activeFrameSrc)}
            onError={handleFrameError}
            style={{ height: `${frameHeight}px` }}
            className={[
              'block w-full border-0',
              isInline && lightCanvasOverride ? 'bg-white/95' : 'bg-surface',
              isInline || hasExplicitResize ? '' : 'min-h-0 flex-1',
              isResizing ? 'pointer-events-none' : '',
            ].join(' ')}
          />
        )}
      </div>

      <AlertDialog
        open={Boolean(pendingExternalUrl)}
        onOpenChange={(open) => {
          if (!open && !openingExternal) setPendingExternalUrl(null)
        }}
      >
        <AlertDialogContent busy={openingExternal} data-slot="artifact-external-link-dialog">
          <AlertDialogHeader>
            <AlertDialogTitle className="flex items-center gap-2">
              <ShieldAlert className="size-4 text-orange-ink" />
              <span>{t('artifacts.externalLinkTitle')}</span>
            </AlertDialogTitle>
            <AlertDialogDescription>{t('artifacts.externalLinkDesc')}</AlertDialogDescription>
          </AlertDialogHeader>
          {pendingExternalUrl && (
            <div
              data-artifact-pending-url
              className="mt-2 break-all rounded-[var(--r-sm)] bg-inset px-3 py-2 font-mono text-[11.5px] text-ink ring-1 ring-line-soft"
            >
              {pendingExternalUrl}
            </div>
          )}
          <AlertDialogFooter>
            <AlertDialogCancel data-artifact-link-cancel>{t('common.cancel')}</AlertDialogCancel>
            <AlertDialogAction
              variant="ink"
              loading={openingExternal}
              data-artifact-link-confirm
              onClick={() => void handleConfirmExternalLink()}
            >
              <ExternalLink className="size-3.5" />
              <span>{t('artifacts.openInBrowser')}</span>
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  )
}
