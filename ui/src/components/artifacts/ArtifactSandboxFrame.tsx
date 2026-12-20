// Wave 3.4B Strict Offline HTML Artifact Sandbox Frame (D42-2).
// - `<iframe sandbox="allow-scripts" referrerPolicy="no-referrer" src={blobUrl}>`
// - Triple-verified postMessage (`event.source === iframe.contentWindow && event.origin === 'null' && channel === channelToken`)
// - 4 whitelisted channels: resize (16ms throttle + [120,4000] clamp), export_request (intent only),
//   link_click (strict https:// + 5s cooldown + AlertDialog default Cancel), theme_sync (zero Blob reload).
// - Tripwire: `load >= 2` on the same blobUrl immediately destroys iframe, revokes Blob URL, and falls back to source.
import { useEffect, useRef, useState } from 'react'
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

export interface ArtifactSandboxFrameProps {
  content: string
  revision: number
  title: string
  viewportMode: 'desktop' | 'mobile'
  isResizing: boolean
  onFallback: (reason: string) => void
  onExportRequest: (kind: ArtifactExportKind, filenameSuggested: string) => void
}

export function ArtifactSandboxFrame({
  content,
  revision,
  title,
  viewportMode,
  isResizing,
  onFallback,
  onExportRequest,
}: ArtifactSandboxFrameProps) {
  const { t } = useTranslation()
  const themePref = useAppStore((s) => s.themePref)
  const client = useAppStore((s) => s.client)
  const pushToast = useAppStore((s) => s.pushToast)

  const iframeRef = useRef<HTMLIFrameElement | null>(null)
  const mountedRef = useRef(true)
  const loadCountRef = useRef(0)
  const lastHeightUpdateRef = useRef(0)
  const pendingHeightTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const lastLinkClickAtRef = useRef(0)
  const blobUrlRef = useRef<string | null>(null)

  const [sandboxSession, setSandboxSession] = useState<{ channelToken: string; blobUrl: string } | null>(null)
  const [destroyedBlobUrl, setDestroyedBlobUrl] = useState<string | null>(null)
  const [frameHeight, setFrameHeight] = useState(420)
  const [pendingExternalUrl, setPendingExternalUrl] = useState<string | null>(null)
  const [openingExternal, setOpeningExternal] = useState(false)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  // StrictMode-safe Blob lifecycle: createObjectURL strictly inside useEffect and revoke in cleanup.
  // Depends ONLY on [content, revision] so theme_sync NEVER rebuilds the Blob or reloads the iframe.
  useEffect(() => {
    let cancelled = false
    loadCountRef.current = 0
    const token = generateChannelToken()
    const initialTheme = readHostThemeTokens()
    const htmlDoc = buildSandboxedHtmlDocument(content, token, initialTheme)
    const blob = new Blob([htmlDoc], { type: 'text/html;charset=utf-8' })
    const url = URL.createObjectURL(blob)
    blobUrlRef.current = url
    queueMicrotask(() => {
      if (cancelled || !mountedRef.current) return
      setPendingExternalUrl(null)
      setOpeningExternal(false)
      setDestroyedBlobUrl(null)
      setFrameHeight(420)
      setSandboxSession({ channelToken: token, blobUrl: url })
    })
    return () => {
      cancelled = true
      if (pendingHeightTimerRef.current) {
        clearTimeout(pendingHeightTimerRef.current)
        pendingHeightTimerRef.current = null
      }
      if (blobUrlRef.current === url) {
        blobUrlRef.current = null
      }
      URL.revokeObjectURL(url)
    }
  }, [content, revision])

  const channelToken = sandboxSession?.channelToken ?? null
  const activeBlobUrl =
    sandboxSession && destroyedBlobUrl !== sandboxSession.blobUrl ? sandboxSession.blobUrl : null

  // Hot-sync D37 light/dark CSS tokens into iframe via postMessage (zero Blob rebuild / zero reload).
  useEffect(() => {
    if (!channelToken) return
    const syncTheme = () => {
      const win = iframeRef.current?.contentWindow
      if (!win) return
      const payload = readHostThemeTokens()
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
  }, [channelToken, themePref])

  // Strict triple-verified postMessage receiver.
  useEffect(() => {
    if (!channelToken) return
    const onMessage = (event: MessageEvent) => {
      const iframeWin = iframeRef.current?.contentWindow
      if (!iframeWin || event.source !== iframeWin) return
      if (event.origin !== 'null') return
      const data = event.data as Record<string, unknown> | null | undefined
      if (!data || typeof data !== 'object' || data.channel !== channelToken) return

      if (data.type === 'resize') {
        const clamped = clampIframeHeight(data.height)
        if (clamped === null) return
        const now = Date.now()
        const elapsed = now - lastHeightUpdateRef.current
        if (elapsed >= ARTIFACT_HEIGHT_THROTTLE_MS) {
          lastHeightUpdateRef.current = now
          setFrameHeight(clamped)
        } else {
          if (pendingHeightTimerRef.current) clearTimeout(pendingHeightTimerRef.current)
          pendingHeightTimerRef.current = setTimeout(() => {
            pendingHeightTimerRef.current = null
            lastHeightUpdateRef.current = Date.now()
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
    return () => window.removeEventListener('message', onMessage)
  }, [channelToken, title, onExportRequest])

  const handleLoad = () => {
    loadCountRef.current += 1
    if (loadCountRef.current >= 2) {
      // Tripwire: same blobUrl loaded >= 2 times -> destroy iframe, revoke Blob URL, fallback to source.
      const currentUrl = blobUrlRef.current ?? sandboxSession?.blobUrl ?? null
      blobUrlRef.current = null
      setDestroyedBlobUrl(currentUrl)
      if (currentUrl) URL.revokeObjectURL(currentUrl)
      onFallback(t('artifacts.fallbackSecurityIntercept'))
      return
    }
    const win = iframeRef.current?.contentWindow
    if (win && channelToken) {
      try {
        win.postMessage({ channel: channelToken, type: 'theme_sync', ...readHostThemeTokens() }, '*')
      } catch {
        // ignore detached frame
      }
    }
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
      data-channel-token-bound="true"
      className="flex h-full min-h-0 w-full justify-center overflow-auto bg-canvas/40 p-3"
    >
      <div
        className={[
          'min-h-[120px] overflow-hidden rounded-[var(--r-card)] bg-surface shadow-[var(--shadow-card)] ring-1 ring-line transition-[width] duration-150',
          viewportMode === 'mobile' ? 'w-[390px] max-w-full' : 'w-full',
          isResizing ? 'pointer-events-none' : '',
        ].join(' ')}
      >
        {activeBlobUrl && (
          <iframe
            ref={iframeRef}
            data-slot="artifact-sandbox-iframe"
            title={title}
            sandbox={ARTIFACT_IFRAME_SANDBOX}
            referrerPolicy="no-referrer"
            src={activeBlobUrl}
            onLoad={handleLoad}
            style={{ height: `${frameHeight}px` }}
            className={[
              'block w-full border-0 bg-surface',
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
