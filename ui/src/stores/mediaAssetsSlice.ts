// Wave 3.2A Media Assets Slice: chunked ReadAvatar & ReadAttachmentPreview Blob URL cache
// with bounded LRU eviction & explicit revocation, UploadAvatar / DeleteAvatar / GenerateAvatar,
// and session-bound desktop attachment staging + batch cancellation (frozen R5 contract).
import {
  MAX_MEDIA_CHUNK_BYTES,
  type AttachmentToken,
  type AvatarCrop,
  type AvatarTarget,
  type SessionId,
  type Sha256Hex,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { formatBytes } from '@/lib/formatBytes'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { createTrackedObjectUrl, revokeTrackedObjectUrl } from '@/lib/objectUrlRegistry'
import type { RichComposerAttachment } from '@/lib/attachments'
import {
  normalizeProtocolError,
  type DesktopAttachmentBatch,
  type DesktopPickedAttachment,
} from '@/transport'
import { nextW3CommandId } from './storage'
import type { MediaAssetsSlice, W3Slice, W3SliceHost } from './w3Types'

const MAX_CACHED_BLOB_URLS = 48
export const MAX_CACHED_PREVIEW_BLOB_URLS = 16 as const

export interface MediaAssetsV47Extensions {
  clearPreviewBlobUrls: () => void
}

const BASE64_CHARS = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'

function base64ToBytes(b64: string): Uint8Array {
  if (!b64) return new Uint8Array(0)
  if (typeof atob === 'function') {
    const bin = atob(b64)
    const out = new Uint8Array(bin.length)
    for (let i = 0; i < bin.length; i += 1) {
      out[i] = bin.charCodeAt(i)
    }
    return out
  }
  const clean = b64.replace(/=+$/, '')
  const out = new Uint8Array(Math.floor((clean.length * 3) / 4))
  let p = 0
  for (let i = 0; i < clean.length; i += 4) {
    const c0 = BASE64_CHARS.indexOf(clean[i] ?? '')
    const c1 = BASE64_CHARS.indexOf(clean[i + 1] ?? '')
    const c2 = i + 2 < clean.length ? BASE64_CHARS.indexOf(clean[i + 2]) : 0
    const c3 = i + 3 < clean.length ? BASE64_CHARS.indexOf(clean[i + 3]) : 0
    const triple = (c0 << 18) | (c1 << 12) | (c2 << 6) | c3
    out[p++] = (triple >> 16) & 0xff
    if (i + 2 < clean.length) out[p++] = (triple >> 8) & 0xff
    if (i + 3 < clean.length) out[p++] = triple & 0xff
  }
  return out.subarray(0, p)
}

function concatChunks(chunks: Uint8Array[]): Uint8Array {
  const total = chunks.reduce((sum, c) => sum + c.byteLength, 0)
  const out = new Uint8Array(total)
  let offset = 0
  for (const chunk of chunks) {
    out.set(chunk, offset)
    offset += chunk.byteLength
  }
  return out
}

function mapPickedToRichAttachment(item: DesktopPickedAttachment): RichComposerAttachment {
  const kind: RichComposerAttachment['kind'] =
    item.asset_kind === 'image' ? 'image' : item.asset_kind === 'folder' ? 'folder' : 'file'
  return {
    id: `staged_${item.attachment_token}`,
    kind,
    label: item.display_name,
    fileName: item.display_name,
    mimeType: item.mime_type,
    sizeBytes: item.byte_len,
    detail: formatBytes(item.byte_len),
    content: '',
    attachmentToken: item.attachment_token,
  }
}

export function createMediaAssetsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): MediaAssetsSlice & MediaAssetsV47Extensions {
  const inFlightAvatars = new Map<Sha256Hex, Promise<string | null>>()
  const inFlightPreviews = new Map<Sha256Hex, Promise<string | null>>()
  const avatarLruOrder: Sha256Hex[] = []
  const previewLruOrder: Sha256Hex[] = []

  const notifyErr = (err: unknown) => {
    const pe = normalizeProtocolError(err)
    if (pe.code === 'user_cancelled') return pe
    get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
    return pe
  }

  const recordAvatarUrl = (hash: Sha256Hex, url: string) => {
    const existingIdx = avatarLruOrder.indexOf(hash)
    if (existingIdx >= 0) avatarLruOrder.splice(existingIdx, 1)
    avatarLruOrder.push(hash)
    const evicted: Sha256Hex[] = []
    while (avatarLruOrder.length > MAX_CACHED_BLOB_URLS) {
      const oldest = avatarLruOrder.shift()
      if (oldest) evicted.push(oldest)
    }
    set((s) => {
      const next = { ...s.avatarBlobUrlsByHash, [hash]: url }
      for (const oldHash of evicted) {
        const oldUrl = next[oldHash]
        if (oldUrl) revokeTrackedObjectUrl(oldUrl)
        delete next[oldHash]
      }
      return { avatarBlobUrlsByHash: next } as Partial<T>
    })
  }

  const recordPreviewUrl = (hash: Sha256Hex, url: string) => {
    const existingIdx = previewLruOrder.indexOf(hash)
    if (existingIdx >= 0) previewLruOrder.splice(existingIdx, 1)
    previewLruOrder.push(hash)
    const evicted: Sha256Hex[] = []
    while (previewLruOrder.length > MAX_CACHED_PREVIEW_BLOB_URLS) {
      const oldest = previewLruOrder.shift()
      if (oldest) evicted.push(oldest)
    }
    set((s) => {
      const next = { ...s.previewBlobUrlsByHash, [hash]: url }
      for (const oldHash of evicted) {
        const oldUrl = next[oldHash]
        if (oldUrl) revokeTrackedObjectUrl(oldUrl)
        delete next[oldHash]
      }
      return { previewBlobUrlsByHash: next } as Partial<T>
    })
  }

  return {
    avatarBlobUrlsByHash: {},
    previewBlobUrlsByHash: {},
    activeMediaBatchId: null,
    avatarBusy: false,
    rejectedAttachmentsBySession: {},

    setActiveMediaBatchId: (batchId) => {
      set({ activeMediaBatchId: batchId } as Partial<T>)
    },

    dismissRejectedAttachment: (sessionId, id) => {
      set((s) => ({
        rejectedAttachmentsBySession: {
          ...s.rejectedAttachmentsBySession,
          [sessionId]: (s.rejectedAttachmentsBySession[sessionId] ?? []).filter((r) => r.id !== id),
        },
      }) as Partial<T>)
    },

    cancelActiveMediaBatch: async () => {
      const batchId = get().activeMediaBatchId
      const client = get().client
      if (!batchId || !client.cancelMediaBatch) {
        set({ activeMediaBatchId: null } as Partial<T>)
        return
      }
      try {
        await client.cancelMediaBatch(batchId)
      } catch (err) {
        notifyErr(err)
      } finally {
        set({ activeMediaBatchId: null } as Partial<T>)
      }
    },

    loadAvatarUrl: async (avatarHash: Sha256Hex) => {
      const cached = get().avatarBlobUrlsByHash[avatarHash]
      if (cached) return cached
      const pending = inFlightAvatars.get(avatarHash)
      if (pending) return pending

      const targetClient = get().client
      let jobRef: Promise<string | null> | null = null
      const job = (async (): Promise<string | null> => {
        try {
          const chunks: Uint8Array[] = []
          let offset = 0
          let mimeType = 'image/png'
          let guard = 0
          let finished = false
          while (guard < 256) {
            guard += 1
            const res = await targetClient.query({
              op: 'read_avatar',
              avatar_hash: avatarHash,
              offset,
              max_bytes: MAX_MEDIA_CHUNK_BYTES,
            })
            if (get().client !== targetClient) return null
            if (res.op !== 'avatar_chunk') return null
            mimeType = res.mime_type || mimeType
            chunks.push(base64ToBytes(res.data_base64))
            if (res.done) {
              finished = true
              break
            }
            if (res.next_offset == null || res.next_offset <= offset) return null
            offset = res.next_offset
          }
          if (!finished || get().client !== targetClient) return null
          const blob = new Blob([concatChunks(chunks) as unknown as BlobPart], { type: mimeType })
          const url = createTrackedObjectUrl(blob)
          if (get().client !== targetClient) {
            revokeTrackedObjectUrl(url)
            return null
          }
          recordAvatarUrl(avatarHash, url)
          return url
        } catch {
          return null
        } finally {
          if (jobRef && inFlightAvatars.get(avatarHash) === jobRef) {
            inFlightAvatars.delete(avatarHash)
          }
        }
      })()

      jobRef = job
      inFlightAvatars.set(avatarHash, job)
      return job
    },

    loadAttachmentPreviewUrl: async (previewHash: Sha256Hex) => {
      const cached = get().previewBlobUrlsByHash[previewHash]
      if (cached) return cached
      const pending = inFlightPreviews.get(previewHash)
      if (pending) return pending

      const targetClient = get().client
      let jobRef: Promise<string | null> | null = null
      const job = (async (): Promise<string | null> => {
        try {
          const chunks: Uint8Array[] = []
          let offset = 0
          let mimeType = 'image/png'
          let guard = 0
          let finished = false
          while (guard < 256) {
            guard += 1
            const res = await targetClient.query({
              op: 'read_attachment_preview',
              preview_hash: previewHash,
              offset,
              max_bytes: MAX_MEDIA_CHUNK_BYTES,
            })
            if (get().client !== targetClient) return null
            if (res.op !== 'attachment_preview_chunk') return null
            mimeType = res.mime_type || mimeType
            chunks.push(base64ToBytes(res.data_base64))
            if (res.done) {
              finished = true
              break
            }
            if (res.next_offset == null || res.next_offset <= offset) return null
            offset = res.next_offset
          }
          if (!finished || get().client !== targetClient) return null
          const blob = new Blob([concatChunks(chunks) as unknown as BlobPart], { type: mimeType })
          const url = createTrackedObjectUrl(blob)
          if (get().client !== targetClient) {
            revokeTrackedObjectUrl(url)
            return null
          }
          recordPreviewUrl(previewHash, url)
          return url
        } catch {
          return null
        } finally {
          if (jobRef && inFlightPreviews.get(previewHash) === jobRef) {
            inFlightPreviews.delete(previewHash)
          }
        }
      })()

      jobRef = job
      inFlightPreviews.set(previewHash, job)
      return job
    },

    revokeCachedAvatarUrl: (avatarHash: Sha256Hex) => {
      const existing = get().avatarBlobUrlsByHash[avatarHash]
      if (!existing) return
      revokeTrackedObjectUrl(existing)
      const idx = avatarLruOrder.indexOf(avatarHash)
      if (idx >= 0) avatarLruOrder.splice(idx, 1)
      set((s) => {
        const next = { ...s.avatarBlobUrlsByHash }
        delete next[avatarHash]
        return { avatarBlobUrlsByHash: next } as Partial<T>
      })
    },

    clearPreviewBlobUrls: () => {
      const state = get()
      inFlightPreviews.clear()
      for (const url of Object.values(state.previewBlobUrlsByHash)) {
        revokeTrackedObjectUrl(url)
      }
      previewLruOrder.length = 0
      if (Object.keys(state.previewBlobUrlsByHash).length > 0) {
        set({ previewBlobUrlsByHash: {} } as Partial<T>)
      }
    },

    revokeAllMediaUrls: () => {
      const state = get()
      inFlightAvatars.clear()
      inFlightPreviews.clear()
      for (const url of Object.values(state.avatarBlobUrlsByHash)) {
        revokeTrackedObjectUrl(url)
      }
      for (const url of Object.values(state.previewBlobUrlsByHash)) {
        revokeTrackedObjectUrl(url)
      }
      avatarLruOrder.length = 0
      previewLruOrder.length = 0
      set({ avatarBlobUrlsByHash: {}, previewBlobUrlsByHash: {} } as Partial<T>)
    },

    pickAvatarImage: async () => {
      const client = get().client
      if (!client.pickAvatarImage) return null
      try {
        return await client.pickAvatarImage()
      } catch (err) {
        notifyErr(err)
        return null
      }
    },

    uploadAvatar: async (target: AvatarTarget, attachmentToken: AttachmentToken, crop?: AvatarCrop | null) => {
      set({ avatarBusy: true } as Partial<T>)
      try {
        const prevHash =
          target.kind === 'bot'
            ? get().bots.find((b) => b.bot_id === target.bot_id)?.avatar?.hash ?? null
            : get().groups.find((g) => g.group_id === target.group_id)?.avatar?.hash ?? null
        const res = await get().client.command({
          op: 'upload_avatar',
          target,
          attachment_token: attachmentToken,
          crop: crop ?? null,
        })
        set({ avatarBusy: false } as Partial<T>)
        if (res.op === 'avatar_updated') {
          set((s) => ({
            bots:
              target.kind === 'bot'
                ? s.bots.map((b) => (b.bot_id === target.bot_id ? { ...b, avatar: res.avatar } : b))
                : s.bots,
            groups:
              target.kind === 'group'
                ? s.groups.map((g) => (g.group_id === target.group_id ? { ...g, avatar: res.avatar } : g))
                : s.groups,
          }) as Partial<T>)
          if (prevHash && prevHash !== res.avatar.hash) {
            const after = get()
            const stillReferenced =
              after.bots.some((b) => b.avatar?.hash === prevHash) ||
              after.groups.some((g) => g.avatar?.hash === prevHash) ||
              after.connectors.some((c) => c.avatar_hash === prevHash)
            if (!stillReferenced) {
              get().revokeCachedAvatarUrl(prevHash)
            }
          }
          void get().loadAvatarUrl(res.avatar.hash)
          get().pushToast({ tone: 'ok', text: i18n.t('avatar.saved') })
          return res.avatar
        }
        return null
      } catch (err) {
        set({ avatarBusy: false } as Partial<T>)
        notifyErr(err)
        return null
      }
    },

    deleteAvatar: async (target: AvatarTarget) => {
      set({ avatarBusy: true } as Partial<T>)
      try {
        const prevHash =
          target.kind === 'bot'
            ? get().bots.find((b) => b.bot_id === target.bot_id)?.avatar?.hash ?? null
            : get().groups.find((g) => g.group_id === target.group_id)?.avatar?.hash ?? null
        const res = await get().client.command({ op: 'delete_avatar', target })
        set({ avatarBusy: false } as Partial<T>)
        if (res.op === 'avatar_deleted') {
          set((s) => ({
            bots:
              target.kind === 'bot'
                ? s.bots.map((b) => (b.bot_id === target.bot_id ? { ...b, avatar: null } : b))
                : s.bots,
            groups:
              target.kind === 'group'
                ? s.groups.map((g) => (g.group_id === target.group_id ? { ...g, avatar: null } : g))
                : s.groups,
          }) as Partial<T>)
          if (prevHash) {
            const after = get()
            const stillReferenced =
              after.bots.some((b) => b.avatar?.hash === prevHash) ||
              after.groups.some((g) => g.avatar?.hash === prevHash) ||
              after.connectors.some((c) => c.avatar_hash === prevHash)
            if (!stillReferenced) {
              get().revokeCachedAvatarUrl(prevHash)
            }
          }
          get().pushToast({ tone: 'ok', text: i18n.t('avatar.deletedToast') })
          return true
        }
        return false
      } catch (err) {
        set({ avatarBusy: false } as Partial<T>)
        notifyErr(err)
        return false
      }
    },

    generateAvatar: async (target: AvatarTarget, prompt?: string | null) => {
      set({ avatarBusy: true } as Partial<T>)
      try {
        const prevHash =
          target.kind === 'bot'
            ? get().bots.find((b) => b.bot_id === target.bot_id)?.avatar?.hash ?? null
            : get().groups.find((g) => g.group_id === target.group_id)?.avatar?.hash ?? null
        const res = await get().client.command({
          op: 'generate_avatar',
          command_id: nextW3CommandId('gen-avatar'),
          target,
          prompt: prompt ?? null,
        })
        set({ avatarBusy: false } as Partial<T>)
        if (res.op === 'avatar_updated') {
          set((s) => ({
            bots:
              target.kind === 'bot'
                ? s.bots.map((b) => (b.bot_id === target.bot_id ? { ...b, avatar: res.avatar } : b))
                : s.bots,
            groups:
              target.kind === 'group'
                ? s.groups.map((g) => (g.group_id === target.group_id ? { ...g, avatar: res.avatar } : g))
                : s.groups,
          }) as Partial<T>)
          if (prevHash && prevHash !== res.avatar.hash) {
            const after = get()
            const stillReferenced =
              after.bots.some((b) => b.avatar?.hash === prevHash) ||
              after.groups.some((g) => g.avatar?.hash === prevHash) ||
              after.connectors.some((c) => c.avatar_hash === prevHash)
            if (!stillReferenced) {
              get().revokeCachedAvatarUrl(prevHash)
            }
          }
          void get().loadAvatarUrl(res.avatar.hash)
          get().pushToast({ tone: 'ok', text: i18n.t('avatar.generatedToast') })
          return res.avatar
        }
        return null
      } catch (err) {
        set({ avatarBusy: false } as Partial<T>)
        notifyErr(err)
        return null
      }
    },

    stageDesktopAttachmentBatch: (batch: DesktopAttachmentBatch) => {
      set({ activeMediaBatchId: null } as Partial<T>)
      if (batch.rejected.length > 0) {
        const first = batch.rejected[0]
        const targetSid = batch.session_id ?? get().activeSessionId
        if (targetSid) {
          const notices = batch.rejected.map((r, idx) => ({
            id: `rej-${Date.now()}-${idx}-${r.index}`,
            code: r.code,
            message: r.message || i18n.t('attachments.rejectedSingle', { code: r.code }),
          }))
          set((s) => ({
            rejectedAttachmentsBySession: {
              ...s.rejectedAttachmentsBySession,
              [targetSid]: [...(s.rejectedAttachmentsBySession[targetSid] ?? []), ...notices].slice(-6),
            },
          }) as Partial<T>)
        }
        get().pushToast({
          tone: 'info',
          text:
            batch.rejected.length === 1
              ? first.message || i18n.t('attachments.rejectedSingle', { code: first.code })
              : i18n.t('attachments.skippedNotice', { count: batch.rejected.length }),
        })
      }
      if (batch.items.length === 0) return
      const targetSessionId = batch.session_id
      if (!targetSessionId) {
        get().pushToast({ tone: 'info', text: i18n.t('attachments.sessionRequired') })
        return
      }
      const existingTokens = new Set(
        (get().richAttachmentsBySession[targetSessionId] ?? [])
          .map((a) => a.attachmentToken)
          .filter((tok): tok is string => Boolean(tok)),
      )
      const mapped = batch.items
        .filter((it) => !existingTokens.has(it.attachment_token))
        .map(mapPickedToRichAttachment)
      if (mapped.length > 0) {
        get().addRichAttachments(targetSessionId, mapped)
      }
    },

    pickNativeComposerAttachments: async (sessionId: SessionId) => {
      const client = get().client
      if (!client.pickComposerAttachments) return false
      try {
        // Frozen R5 no-duplication rule: button pick consumes invoke return directly (never via hex://attachments).
        const batch = await client.pickComposerAttachments(sessionId)
        get().stageDesktopAttachmentBatch(batch)
        return batch.items.length > 0
      } catch (err) {
        set({ activeMediaBatchId: null } as Partial<T>)
        notifyErr(err)
        return false
      }
    },

    pasteNativeComposerImage: async (sessionId: SessionId) => {
      const client = get().client
      if (!client.pasteComposerImage) return false
      try {
        // Frozen R5 no-duplication rule: paste consumes invoke return directly.
        const batch = await client.pasteComposerImage(sessionId)
        get().stageDesktopAttachmentBatch(batch)
        return batch.items.length > 0
      } catch (err) {
        set({ activeMediaBatchId: null } as Partial<T>)
        notifyErr(err)
        return false
      }
    },
  }
}
