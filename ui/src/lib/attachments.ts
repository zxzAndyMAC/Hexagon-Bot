// D38 Direct Native/Browser Multi-File & Folder Attachment Utilities + Safe ObjectURL Lifecycle.
// Unified contract limits: images (<=20 MiB, max 10), documents/code (<=10 MiB, 200 KiB text preview),
// folders (<=500 files / <=512 entries / <=32 KiB snapshot), avatar (<=2 MiB), max 20 total, dedup & non-silent skips.
import type { AttachmentKind, AttachmentToken, MessageAttachment, Sha256Hex } from '@hexagon/protocol-ts'
import { formatBytes } from './formatBytes'
import {
  createTrackedObjectUrl,
  getTrackedObjectUrlCount,
  revokeAllTrackedObjectUrls,
  revokeTrackedObjectUrl,
} from './objectUrlRegistry'
export {
  createTrackedObjectUrl,
  getTrackedObjectUrlCount,
  revokeAllTrackedObjectUrls,
  revokeTrackedObjectUrl,
}

export const MAX_IMAGE_BYTES = 20 * 1024 * 1024 // 20 MiB
export const MAX_IMAGES_PER_MESSAGE = 10
export const MAX_FILE_BYTES = 10 * 1024 * 1024 // 10 MiB (unified contract document cap)
export const MAX_TEXT_DOCUMENT_BYTES = 128 * 1024 // 128 KiB (D77 v1.1 non-PDF text/code attachment per-file & cumulative per-turn cap)
export const MAX_AVATAR_BYTES = 2 * 1024 * 1024 // 2 MiB
export const MAX_TEXT_PREVIEW_BYTES = 200 * 1024 // 200 KiB
export const MAX_FOLDER_FILES = 500
export const MAX_FOLDER_ENTRIES = 512
export const MAX_FOLDER_SNAPSHOT_BYTES = 32 * 1024 // 32 KiB
export const MAX_TOTAL_ATTACHMENTS = 20
export const MAX_FOLDER_SAMPLE_PATHS = 12

export interface RichComposerAttachment {
  id: string
  kind: 'image' | 'file' | 'folder'
  label: string
  fileName: string
  detail: string
  content: string
  mimeType: string
  sizeBytes: number
  /** Host-minted single-use staging token (sent via `SendMessage.attachment_tokens`, NEVER as inline `staged_asset`). */
  attachmentToken?: AttachmentToken
  /** Content-addressed SHA-256 attachment ID persisted in daemon SQLite `session_drafts`. */
  persistedAttachmentId?: string
  /** True when daemon `GetSessionDraft` detected the backing blob is missing or size-mismatched on disk. */
  missingOnDisk?: boolean
  /** Original protocol attachment kind (`image` | `document` | `folder`) when hydrated from daemon draft. */
  assetKind?: AttachmentKind
  width?: number
  height?: number
  folderFileCount?: number
  folderTruncated?: boolean
  /** Content-addressed preview thumbnail hash fetched lazily via `ReadAttachmentPreview`. */
  previewHash?: Sha256Hex | null
  previewDataUrl?: string
  isTextPreviewable?: boolean
  contentTruncated?: boolean
  virtualPath?: string
  folderMeta?: {
    fileCount: number
    totalBytes: number
    truncated: boolean
    filteredNoiseCount: number
    samplePaths: string[]
  }
}

export const NOISE_PATH_SEGMENTS = new Set([
  '.git',
  'node_modules',
  'target',
  'dist',
  'build',
  '.next',
  '__pycache__',
  '.DS_Store',
  'Thumbs.db',
])

const IMAGE_EXTENSIONS = new Set(['png', 'jpg', 'jpeg', 'webp', 'gif', 'svg', 'heic', 'heif'])

const TEXT_CODE_EXTENSIONS = new Set([
  'ts', 'tsx', 'js', 'jsx', 'mjs', 'cjs', 'rs', 'toml', 'json', 'jsonc', 'jsonl',
  'md', 'mdx', 'txt', 'log', 'yaml', 'yml', 'css', 'scss', 'less', 'html', 'htm',
  'xml', 'sh', 'bash', 'zsh', 'fish', 'py', 'rb', 'go', 'java', 'kt', 'kts',
  'swift', 'c', 'h', 'cc', 'cpp', 'hpp', 'cs', 'php', 'sql', 'graphql', 'gql',
  'proto', 'env', 'ini', 'cfg', 'conf', 'csv', 'tsv', 'dockerfile', 'makefile',
  'lock', 'gitignore', 'editorconfig', 'tf', 'tfvars', 'lua', 'zig', 'vue',
  'svelte', 'astro', 'prisma', 'tex', 'rst', 'gradle', 'properties', 'diff', 'patch',
])

const TEXT_FILENAMES_NO_EXT = new Set([
  'makefile', 'dockerfile', 'readme', 'license', 'changelog',
  'procfile', 'gemfile', 'rakefile', 'justfile', 'brewfile',
])

export type OutboundInlineAttachment = Exclude<MessageAttachment, { kind: 'staged_asset' }>

/**
 * Security & D40 contract: outbound `SendMessage.attachments` MUST NEVER carry
 * `MessageAttachment::StagedAsset` (daemon rejects inbound `staged_asset` fail-closed).
 */
export function filterOutboundInlineAttachments(
  attachments: readonly MessageAttachment[],
): OutboundInlineAttachment[] {
  return attachments.filter((att): att is OutboundInlineAttachment => att.kind !== 'staged_asset')
}

export function revokeAttachmentObjectUrls(attachments?: RichComposerAttachment[]): void {
  if (!attachments || attachments.length === 0) return
  for (const att of attachments) {
    revokeTrackedObjectUrl(att.previewDataUrl)
  }
}

export function getFileExtension(name: string): string {
  const base = name.split('/').pop() ?? name
  const dotIdx = base.lastIndexOf('.')
  if (dotIdx <= 0 || dotIdx === base.length - 1) return ''
  return base.slice(dotIdx + 1).toLowerCase()
}

export function isImageFile(file: Pick<File, 'name' | 'type'>): boolean {
  const mime = (file.type || '').toLowerCase()
  if (mime.startsWith('image/')) return true
  return IMAGE_EXTENSIONS.has(getFileExtension(file.name))
}

export function isPdfFile(file: Pick<File, 'name' | 'type'>): boolean {
  const mime = (file.type || '').toLowerCase()
  return mime === 'application/pdf' || getFileExtension(file.name) === 'pdf'
}

export function isTextOrCodeFile(file: Pick<File, 'name' | 'type'>): boolean {
  const mime = (file.type || '').toLowerCase()
  if (
    mime.startsWith('text/') ||
    mime === 'application/json' ||
    mime === 'application/ld+json' ||
    mime === 'application/xml' ||
    mime === 'application/javascript' ||
    mime === 'application/typescript' ||
    mime === 'application/x-yaml' ||
    mime === 'application/yaml' ||
    mime === 'application/toml' ||
    mime === 'application/sql' ||
    mime === 'application/x-sh'
  ) {
    return true
  }
  const base = (file.name.split('/').pop() ?? file.name).toLowerCase()
  if (base.startsWith('.env') || base === '.gitignore' || base === '.editorconfig' || base === '.prettierrc') {
    return true
  }
  if (TEXT_FILENAMES_NO_EXT.has(base)) return true
  return TEXT_CODE_EXTENSIONS.has(getFileExtension(base))
}

export function isNoiseSegment(segment: string): boolean {
  return NOISE_PATH_SEGMENTS.has(segment)
}

export interface FolderCandidate {
  kind: 'folder'
  name: string
  fileCount: number
  totalBytes: number
  truncated: boolean
  filteredNoiseCount: number
  samplePaths: string[]
}

export interface FileCandidate {
  kind: 'file'
  file: File
}

export type IncomingAttachmentCandidate = FileCandidate | FolderCandidate

interface WebkitEntry {
  readonly isFile: boolean
  readonly isDirectory: boolean
  readonly name: string
  readonly fullPath: string
}

interface WebkitFileEntry extends WebkitEntry {
  readonly isFile: true
  file: (success: (file: File) => void, error?: (err: unknown) => void) => void
}

interface WebkitDirectoryReader {
  readEntries: (success: (entries: WebkitEntry[]) => void, error?: (err: unknown) => void) => void
}

interface WebkitDirectoryEntry extends WebkitEntry {
  readonly isDirectory: true
  createReader: () => WebkitDirectoryReader
}

type DataTransferItemWithEntry = Omit<DataTransferItem, 'webkitGetAsEntry'> & {
  webkitGetAsEntry?: () => WebkitEntry | null
}

export interface DataTransferSnapshot {
  entries: WebkitEntry[]
  fallbackFiles: File[]
}

/** Synchronous snapshot inside onDrop before any await. */
export function snapshotDataTransfer(dt: DataTransfer | null): DataTransferSnapshot {
  const entries: WebkitEntry[] = []
  const fallbackFiles: File[] = []
  if (!dt) return { entries, fallbackFiles }

  if (dt.items && dt.items.length > 0) {
    for (const rawItem of Array.from(dt.items)) {
      if (rawItem.kind !== 'file') continue
      const item = rawItem as DataTransferItemWithEntry
      const entry = typeof item.webkitGetAsEntry === 'function' ? item.webkitGetAsEntry() : null
      if (entry) {
        entries.push(entry)
      } else {
        const f = rawItem.getAsFile()
        if (f) fallbackFiles.push(f)
      }
    }
  } else if (dt.files && dt.files.length > 0) {
    fallbackFiles.push(...Array.from(dt.files))
  }

  return { entries, fallbackFiles }
}

function readEntryFile(entry: WebkitFileEntry): Promise<File | null> {
  return new Promise((resolve) => {
    try {
      entry.file(
        (file) => resolve(file),
        () => resolve(null),
      )
    } catch {
      resolve(null)
    }
  })
}

async function readAllDirectoryEntries(reader: WebkitDirectoryReader): Promise<WebkitEntry[]> {
  const all: WebkitEntry[] = []
  while (true) {
    const batch = await new Promise<WebkitEntry[]>((resolve) => {
      try {
        reader.readEntries(
          (entries) => resolve(entries),
          () => resolve([]),
        )
      } catch {
        resolve([])
      }
    })
    if (batch.length === 0) break
    all.push(...batch)
  }
  return all
}

async function scanDirectoryEntry(rootEntry: WebkitDirectoryEntry): Promise<FolderCandidate> {
  let fileCount = 0
  let totalBytes = 0
  let truncated = false
  let filteredNoiseCount = 0
  const samplePaths: string[] = []

  const walk = async (dir: WebkitDirectoryEntry, relPrefix: string): Promise<void> => {
    if (truncated) return
    const reader = dir.createReader()
    const children = await readAllDirectoryEntries(reader)
    for (const child of children) {
      if (truncated) return
      if (isNoiseSegment(child.name)) {
        filteredNoiseCount += 1
        continue
      }
      const relPath = relPrefix ? `${relPrefix}/${child.name}` : child.name
      if (child.isDirectory) {
        await walk(child as WebkitDirectoryEntry, relPath)
      } else if (child.isFile) {
        if (fileCount >= MAX_FOLDER_FILES) {
          truncated = true
          return
        }
        const file = await readEntryFile(child as WebkitFileEntry)
        if (!file) continue
        fileCount += 1
        totalBytes += file.size
        if (samplePaths.length < MAX_FOLDER_SAMPLE_PATHS) {
          samplePaths.push(relPath)
        }
      }
    }
  }

  await walk(rootEntry, '')

  return {
    kind: 'folder',
    name: rootEntry.name || 'folder',
    fileCount,
    totalBytes,
    truncated,
    filteredNoiseCount,
    samplePaths,
  }
}

export async function collectFromDataTransferSnapshot(
  snapshot: DataTransferSnapshot,
): Promise<IncomingAttachmentCandidate[]> {
  const candidates: IncomingAttachmentCandidate[] = []
  for (const entry of snapshot.entries) {
    if (entry.isDirectory) {
      candidates.push(await scanDirectoryEntry(entry as WebkitDirectoryEntry))
    } else if (entry.isFile) {
      const file = await readEntryFile(entry as WebkitFileEntry)
      if (file) candidates.push({ kind: 'file', file })
    }
  }
  for (const file of snapshot.fallbackFiles) {
    candidates.push({ kind: 'file', file })
  }
  return candidates
}

export function collectFromFileList(files: FileList | File[] | null): IncomingAttachmentCandidate[] {
  if (!files) return []
  return Array.from(files).map((file) => ({ kind: 'file', file }))
}

export function collectFromFolderFileList(files: FileList | File[] | null): IncomingAttachmentCandidate[] {
  if (!files || files.length === 0) return []
  const grouped = new Map<
    string,
    { fileCount: number; totalBytes: number; truncated: boolean; filteredNoiseCount: number; samplePaths: string[] }
  >()
  for (const file of Array.from(files)) {
    const rel = (file as File & { webkitRelativePath?: string }).webkitRelativePath || file.name
    const segments = rel.split('/').filter(Boolean)
    const rootName = segments[0] || 'folder'
    const innerSegments = segments.slice(1)
    let bucket = grouped.get(rootName)
    if (!bucket) {
      bucket = { fileCount: 0, totalBytes: 0, truncated: false, filteredNoiseCount: 0, samplePaths: [] }
      grouped.set(rootName, bucket)
    }
    if (innerSegments.some((seg) => isNoiseSegment(seg)) || isNoiseSegment(file.name)) {
      bucket.filteredNoiseCount += 1
      continue
    }
    if (bucket.fileCount >= MAX_FOLDER_FILES) {
      bucket.truncated = true
      continue
    }
    bucket.fileCount += 1
    bucket.totalBytes += file.size
    const innerRel = innerSegments.join('/') || file.name
    if (bucket.samplePaths.length < MAX_FOLDER_SAMPLE_PATHS) {
      bucket.samplePaths.push(innerRel)
    }
  }
  return Array.from(grouped.entries()).map(([name, meta]) => ({
    kind: 'folder',
    name,
    ...meta,
  }))
}

export function extractClipboardImages(clipboardData: DataTransfer | null): File[] {
  if (!clipboardData?.items) return []
  const images: File[] = []
  let idx = 0
  for (const item of Array.from(clipboardData.items)) {
    if (item.kind !== 'file' || !item.type.toLowerCase().startsWith('image/')) continue
    const raw = item.getAsFile()
    if (!raw) continue
    idx += 1
    const trimmedName = raw.name?.trim() ?? ''
    if (!trimmedName) {
      const subtype = (raw.type.split('/')[1] || 'png').replace(/[^a-z0-9]/gi, '').toLowerCase()
      const ext = subtype === 'jpeg' ? 'jpg' : subtype || 'png'
      const ts = new Date().toISOString().replace(/[-:T.Z]/g, '').slice(0, 14)
      const suffix = idx > 1 ? `-${idx}` : ''
      images.push(
        new File([raw], `pasted-image-${ts}${suffix}.${ext}`, {
          type: raw.type || 'image/png',
          lastModified: raw.lastModified || Date.now(),
        }),
      )
    } else {
      images.push(raw)
    }
  }
  return images
}

export type SkipReason =
  | 'empty_file'
  | 'image_too_large'
  | 'file_too_large'
  | 'text_file_too_large'
  | 'max_images'
  | 'max_total'
  | 'duplicate'

export interface SkippedAttachment {
  name: string
  reason: SkipReason
  sizeBytes?: number
  maxBytes?: number
  cumulative?: boolean
}

export interface ProcessedAttachmentsResult {
  accepted: RichComposerAttachment[]
  skipped: SkippedAttachment[]
  truncatedFolders: string[]
}

function makeFileDedupeKey(name: string, sizeBytes: number): string {
  return `${name.trim().toLowerCase()}::${sizeBytes}`
}

function makeFolderDedupeKey(name: string): string {
  return name.trim().toLowerCase()
}

let attSeq = 0
function nextAttId(): string {
  attSeq += 1
  return `att_${Date.now()}_${attSeq}`
}

export async function processIncomingAttachments(
  candidates: IncomingAttachmentCandidate[],
  existingAttachments: RichComposerAttachment[],
  folderFilesUnitLabel: string,
  folderTruncatedLabel: string,
): Promise<ProcessedAttachmentsResult> {
  const accepted: RichComposerAttachment[] = []
  const skipped: SkippedAttachment[] = []
  const truncatedFolders: string[] = []

  let totalCount = existingAttachments.length
  let imageCount = existingAttachments.filter((a) => a.kind === 'image').length
  let textDocBytes = existingAttachments.reduce((sum, a) => {
    if (a.kind !== 'file') return sum
    const fileMeta = { name: a.fileName ?? a.label, type: a.mimeType ?? '' }
    if (isPdfFile(fileMeta) || !isTextOrCodeFile(fileMeta)) return sum
    return sum + (a.sizeBytes ?? 0)
  }, 0)

  const existingFileKeys = new Set<string>()
  const existingFolderKeys = new Set<string>()
  for (const att of existingAttachments) {
    if (att.kind === 'folder') {
      existingFolderKeys.add(makeFolderDedupeKey(att.fileName || att.label))
    } else {
      existingFileKeys.add(makeFileDedupeKey(att.fileName || att.label, att.sizeBytes))
    }
  }

  for (const candidate of candidates) {
    if (candidate.kind === 'folder') {
      const folderKey = makeFolderDedupeKey(candidate.name)
      if (existingFolderKeys.has(folderKey)) {
        skipped.push({ name: candidate.name, reason: 'duplicate' })
        continue
      }
      if (totalCount >= MAX_TOTAL_ATTACHMENTS) {
        skipped.push({ name: candidate.name, reason: 'max_total' })
        continue
      }
      const countPart = candidate.truncated
        ? `${candidate.fileCount}+ ${folderFilesUnitLabel}`
        : `${candidate.fileCount} ${folderFilesUnitLabel}`
      const sizePart = formatBytes(candidate.totalBytes)
      const detail = candidate.truncated
        ? `${countPart} · ${sizePart} · ${folderTruncatedLabel}`
        : `${countPart} · ${sizePart}`
      const previewLines = [
        `# ${candidate.name}/ (${detail})`,
        ...(candidate.samplePaths.length > 0
          ? candidate.samplePaths.map((p) => `- ${p}`)
          : ['- (empty after filtering build/system noise)']),
      ].join('\n')

      accepted.push({
        id: nextAttId(),
        kind: 'folder',
        label: candidate.name,
        fileName: candidate.name,
        mimeType: 'inode/directory',
        detail,
        content: previewLines,
        sizeBytes: candidate.totalBytes,
        folderMeta: {
          fileCount: candidate.fileCount,
          totalBytes: candidate.totalBytes,
          truncated: candidate.truncated,
          filteredNoiseCount: candidate.filteredNoiseCount,
          samplePaths: candidate.samplePaths,
        },
      })
      existingFolderKeys.add(folderKey)
      totalCount += 1
      if (candidate.truncated) truncatedFolders.push(candidate.name)
      continue
    }

    const { file } = candidate
    if (file.size === 0) {
      skipped.push({ name: file.name, reason: 'empty_file', sizeBytes: 0 })
      continue
    }
    const fileKey = makeFileDedupeKey(file.name, file.size)
    if (existingFileKeys.has(fileKey)) {
      skipped.push({ name: file.name, reason: 'duplicate', sizeBytes: file.size })
      continue
    }

    if (isImageFile(file)) {
      if (file.size > MAX_IMAGE_BYTES) {
        skipped.push({ name: file.name, reason: 'image_too_large', sizeBytes: file.size })
        continue
      }
      if (imageCount >= MAX_IMAGES_PER_MESSAGE) {
        skipped.push({ name: file.name, reason: 'max_images', sizeBytes: file.size })
        continue
      }
      if (totalCount >= MAX_TOTAL_ATTACHMENTS) {
        skipped.push({ name: file.name, reason: 'max_total', sizeBytes: file.size })
        continue
      }
      const previewUrl = createTrackedObjectUrl(file)
      accepted.push({
        id: nextAttId(),
        kind: 'image',
        label: file.name,
        fileName: file.name,
        mimeType: file.type || 'image/*',
        sizeBytes: file.size,
        detail: formatBytes(file.size),
        content: '[image]',
        previewDataUrl: previewUrl,
      })
      existingFileKeys.add(fileKey)
      imageCount += 1
      totalCount += 1
      continue
    }

    const isNonPdfTextDoc = !isPdfFile(file) && isTextOrCodeFile(file)
    if (isNonPdfTextDoc) {
      if (file.size > MAX_TEXT_DOCUMENT_BYTES) {
        skipped.push({
          name: file.name,
          reason: 'text_file_too_large',
          sizeBytes: file.size,
          maxBytes: MAX_TEXT_DOCUMENT_BYTES,
          cumulative: false,
        })
        continue
      }
      if (textDocBytes + file.size > MAX_TEXT_DOCUMENT_BYTES) {
        skipped.push({
          name: file.name,
          reason: 'text_file_too_large',
          sizeBytes: textDocBytes + file.size,
          maxBytes: MAX_TEXT_DOCUMENT_BYTES,
          cumulative: true,
        })
        continue
      }
    }

    if (file.size > MAX_FILE_BYTES) {
      skipped.push({ name: file.name, reason: 'file_too_large', sizeBytes: file.size, maxBytes: MAX_FILE_BYTES })
      continue
    }
    if (totalCount >= MAX_TOTAL_ATTACHMENTS) {
      skipped.push({ name: file.name, reason: 'max_total', sizeBytes: file.size })
      continue
    }

    let textContent = ''
    let isTextPreviewable = false
    let contentTruncated = false
    if (isTextOrCodeFile(file)) {
      try {
        const sliced = await file.slice(0, MAX_TEXT_PREVIEW_BYTES).text()
        if (!sliced.includes('\u0000')) {
          textContent = sliced
          isTextPreviewable = true
          contentTruncated = file.size > MAX_TEXT_PREVIEW_BYTES
        }
      } catch {
        isTextPreviewable = false
      }
    }

    accepted.push({
      id: nextAttId(),
      kind: 'file',
      label: file.name,
      fileName: file.name,
      mimeType: file.type || 'application/octet-stream',
      sizeBytes: file.size,
      detail: formatBytes(file.size),
      content: textContent,
      isTextPreviewable,
      contentTruncated,
      virtualPath: `attached/${file.name}`,
    })
    existingFileKeys.add(fileKey)
    if (isNonPdfTextDoc) textDocBytes += file.size
    totalCount += 1
  }

  return { accepted, skipped, truncatedFolders }
}
