// Wave 3.4B Right Workbench Interactive Artifact Sandbox Slice (D42-2 / D40 anti-bloat).
// Manages previewable artifacts (MD / CSV / SVG / Mermaid / HTML), view mode, resizing guard,
// and fail-closed native export (`hex_export_artifact` in Tauri; Blob download with immediate revoke in Demo/Web).
import type { SessionId } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  normalizeProtocolError,
  ProtocolErrorException,
  type ArtifactExportEncoding,
  type ArtifactExportKind,
  type ExportArtifactResult,
} from '@/transport'
import type { W3Slice, W3SliceHost } from './w3Types'

export type ArtifactKind = 'markdown' | 'csv' | 'svg' | 'mermaid' | 'html'
export type ArtifactViewMode = 'preview' | 'source'

export interface ArtifactItem {
  id: string
  title: string
  kind: ArtifactKind
  content: string
  revision: number
  createdAtMs: number
  sessionId?: SessionId | null
  sourceLanguage?: string
}

export interface OpenArtifactInput {
  id?: string
  title: string
  kind: ArtifactKind
  content: string
  sessionId?: SessionId | null
  sourceLanguage?: string
}

export const ARTIFACTS_LRU_CAP = 2 as const

export interface ArtifactsSlice {
  artifacts: ArtifactItem[]
  activeArtifactId: string | null
  artifactViewMode: ArtifactViewMode
  artifactFallbackNotice: string | null
  isWorkbenchResizing: boolean
  inlineCollapsedByKey: Record<string, boolean>

  openArtifactPreview: (input: OpenArtifactInput) => ArtifactItem
  selectArtifact: (id: string) => void
  closeArtifactPreview: (id: string) => void
  clearCachedArtifacts: () => void
  setArtifactViewMode: (mode: ArtifactViewMode) => void
  triggerArtifactFallback: (reason: string) => void
  clearArtifactFallbackNotice: () => void
  setWorkbenchResizing: (resizing: boolean) => void
  setInlineArtifactCollapsed: (key: string, collapsed: boolean) => void
  exportArtifactFile: (opts: {
    kind: ArtifactExportKind
    filenameSuggested: string
    content: string
    encoding?: ArtifactExportEncoding
  }) => Promise<boolean>
  resetArtifactsTransient: () => void
}

const MIME_BY_EXPORT_KIND: Record<ArtifactExportKind, string> = {
  html: 'text/html;charset=utf-8',
  svg: 'image/svg+xml;charset=utf-8',
  png: 'image/png',
  md: 'text/markdown;charset=utf-8',
  csv: 'text/csv;charset=utf-8',
  json: 'application/json;charset=utf-8',
}

function base64ToUint8Array(base64: string): Uint8Array<ArrayBuffer> {
  const binary = atob(base64)
  const buf = new ArrayBuffer(binary.length)
  const bytes = new Uint8Array(buf)
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i)
  }
  return bytes
}

export function createArtifactsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): ArtifactsSlice {
  let seq = 0

  return {
    artifacts: [],
    activeArtifactId: null,
    artifactViewMode: 'preview',
    artifactFallbackNotice: null,
    isWorkbenchResizing: false,
    inlineCollapsedByKey: {},

    openArtifactPreview: (input) => {
      const now = Date.now()
      const existing = input.id ? get().artifacts.find((a) => a.id === input.id) : undefined
      const item: ArtifactItem = existing
        ? {
            ...existing,
            title: input.title,
            kind: input.kind,
            content: input.content,
            revision: existing.revision + 1,
            sessionId: input.sessionId ?? existing.sessionId,
            sourceLanguage: input.sourceLanguage ?? existing.sourceLanguage,
          }
        : {
            id: input.id ?? `art-${now}-${++seq}`,
            title: input.title,
            kind: input.kind,
            content: input.content,
            revision: 1,
            createdAtMs: now,
            sessionId: input.sessionId ?? get().activeSessionId,
            sourceLanguage: input.sourceLanguage,
          }

      set((s) => {
        const updatedList = existing
          ? [...s.artifacts.filter((a) => a.id !== item.id), item]
          : [...s.artifacts, item]
        const trimmed =
          updatedList.length > ARTIFACTS_LRU_CAP
            ? updatedList.slice(updatedList.length - ARTIFACTS_LRU_CAP)
            : updatedList
        return {
          artifacts: trimmed,
          activeArtifactId: item.id,
          artifactViewMode: 'preview',
          artifactFallbackNotice: null,
        } as Partial<T>
      })
      get().openWorkbenchTab('artifact', item.title)
      return item
    },

    selectArtifact: (id) => {
      set({
        activeArtifactId: id,
        artifactFallbackNotice: null,
      } as Partial<T>)
    },

    closeArtifactPreview: (id) => {
      set((s) => {
        const remaining = s.artifacts.filter((a) => a.id !== id)
        const nextActive =
          s.activeArtifactId === id ? remaining[remaining.length - 1]?.id ?? null : s.activeArtifactId
        return {
          artifacts: remaining,
          activeArtifactId: nextActive,
          artifactFallbackNotice: s.activeArtifactId === id ? null : s.artifactFallbackNotice,
        } as Partial<T>
      })
    },

    clearCachedArtifacts: () => {
      const patch: Partial<ArtifactsSlice> = {
        artifacts: [],
        activeArtifactId: null,
        artifactFallbackNotice: null,
      }
      set(patch as Partial<T>)
    },

    setArtifactViewMode: (mode) => {
      set((s) => ({
        artifactViewMode: mode,
        artifactFallbackNotice: mode === 'preview' ? null : s.artifactFallbackNotice,
      }) as Partial<T>)
    },

    triggerArtifactFallback: (reason) => {
      set({
        artifactViewMode: 'source',
        artifactFallbackNotice: reason,
      } as Partial<T>)
    },

    clearArtifactFallbackNotice: () => set({ artifactFallbackNotice: null } as Partial<T>),

    setWorkbenchResizing: (isWorkbenchResizing) => set({ isWorkbenchResizing } as Partial<T>),

    setInlineArtifactCollapsed: (key, collapsed) => {
      set((s) => {
        if (Boolean(s.inlineCollapsedByKey[key]) === collapsed) return {} as Partial<T>
        const next = { ...s.inlineCollapsedByKey }
        if (collapsed) next[key] = true
        else delete next[key]
        return { inlineCollapsedByKey: next } as Partial<T>
      })
    },

    exportArtifactFile: async ({ kind, filenameSuggested, content, encoding = 'utf8' }) => {
      const client = get().client
      if (client.mode === 'tauri') {
        if (!client.exportArtifact) {
          const pe = normalizeProtocolError(
            new ProtocolErrorException({
              code: 'unsupported',
              message: i18n.t('artifacts.exportBridgeUnavailable'),
              retryable: false,
              recovery_action: { kind: 'none' },
            }),
          )
          get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          return false
        }
        try {
          const res = await client.exportArtifact({ kind, filenameSuggested, content, encoding })
          if (res.saved) {
            const savedFilename = res.file_name?.trim() || filenameSuggested
            get().pushToast({ tone: 'ok', text: i18n.t('artifacts.exportSuccess', { filename: savedFilename }) })
          }
          return res.saved
        } catch (err) {
          const pe = normalizeProtocolError(err)
          if (pe.code !== 'user_cancelled') {
            get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
          }
          return false
        }
      }

      // Demo / Web mode: notify demo handler if present and trigger browser Blob download with immediate revoke.
      let demoRes: ExportArtifactResult | undefined
      try {
        demoRes = await client.exportArtifact?.({ kind, filenameSuggested, content, encoding })
      } catch {
        // ignore optional demo recorder error
      }
      const savedFilename = demoRes?.file_name?.trim() || filenameSuggested
      if (typeof document !== 'undefined' && typeof URL !== 'undefined' && typeof URL.createObjectURL === 'function') {
        const mime = MIME_BY_EXPORT_KIND[kind]
        const blobPart: BlobPart = encoding === 'base64' ? base64ToUint8Array(content) : content
        const blob = new Blob([blobPart], { type: mime })
        const url = URL.createObjectURL(blob)
        try {
          const a = document.createElement('a')
          a.href = url
          a.download = savedFilename
          a.style.display = 'none'
          document.body.appendChild(a)
          a.click()
          a.remove()
        } finally {
          URL.revokeObjectURL(url)
        }
      }
      get().pushToast({ tone: 'ok', text: i18n.t('artifacts.exportSuccess', { filename: savedFilename }) })
      return true
    },

    resetArtifactsTransient: () => {
      set({
        isWorkbenchResizing: false,
        artifactFallbackNotice: null,
        inlineCollapsedByKey: {},
      } as Partial<T>)
    },
  }
}
