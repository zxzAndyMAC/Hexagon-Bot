// ADE-CORE-P0 DemoTransport handlers (D1, <= 580L):
// - P0-10 Chunked 2 MiB IDE read/write + CAS conflict simulation (INV-ADE-26 / INV-ADE-27)
// - P0-4 Multi-tab raw ANSI PTY + 16 KiB input + exit code (INV-ADE-13)
// - P0-8 GitHub remote resolution, PR creation, failed check logs, PR watch
// - P0-3 Managed background processes & loopback port listing
// - P0-6 Plan approval permission mode transition
import {
  MAX_CHUNKED_FILE_BYTES,
  MAX_FILE_CHUNK_BYTES,
  MAX_GITHUB_AUTO_FIX_ATTEMPTS,
  MAX_GITHUB_CHECK_LOG_BYTES,
  MAX_MANAGED_PROCESSES_PER_SESSION,
  MAX_MANAGED_PROCESS_LOG_READ_BYTES,
  MAX_MANAGED_PROCESS_LOG_RING_BYTES,
  MAX_PTY_INPUT_BYTES,
  type CanonicalSessionSnapshot,
  type CommandRequest,
  type CommandResponse,
  type ManagedPortSummary,
  type ManagedProcessId,
  type ManagedProcessSummary,
  type PtySessionId,
  type PtySessionSummary,
  type QueryRequest,
  type QueryResponse,
  type SafeU64,
  type SessionId,
  type Sha256Hex,
  type StreamPayload,
  type StreamTopic,
  type WorkspaceScope,
  type WorkspaceUploadId,
  type WorktreeSummary,
} from '@hexagon/protocol-ts'
import { ProtocolErrorException } from './client'
import type { DemoWorkspaceFile } from './demoW3Seed'
import { demoBytesToBase64 } from './demoWorktreeBrowserHandlers'

const utf8Encoder = new TextEncoder()
const utf8Decoder = new TextDecoder('utf-8', { fatal: false })

// Standard FIPS 180-4 pure-JS SHA-256 (synchronous, zero WASM, works identically in browser & happy-dom).
const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
])

export function sha256HexBytes(data: Uint8Array): Sha256Hex {
  const bitLenHi = Math.floor((data.length * 8) / 0x1_0000_0000)
  const bitLenLo = (data.length * 8) >>> 0
  const padLen = ((data.length + 9 + 63) >> 6) << 6
  const buf = new Uint8Array(padLen)
  buf.set(data)
  buf[data.length] = 0x80
  const view = new DataView(buf.buffer)
  view.setUint32(padLen - 8, bitLenHi, false)
  view.setUint32(padLen - 4, bitLenLo, false)

  let h0 = 0x6a09e667; let h1 = 0xbb67ae85; let h2 = 0x3c6ef372; let h3 = 0xa54ff53a
  let h4 = 0x510e527f; let h5 = 0x9b05688c; let h6 = 0x1f83d9ab; let h7 = 0x5be0cd19
  const w = new Uint32Array(64)

  for (let off = 0; off < padLen; off += 64) {
    for (let i = 0; i < 16; i += 1) w[i] = view.getUint32(off + i * 4, false)
    for (let i = 16; i < 64; i += 1) {
      const s0 = ((w[i - 15] >>> 7) | (w[i - 15] << 25)) ^ ((w[i - 15] >>> 18) | (w[i - 15] << 14)) ^ (w[i - 15] >>> 3)
      const s1 = ((w[i - 2] >>> 17) | (w[i - 2] << 15)) ^ ((w[i - 2] >>> 19) | (w[i - 2] << 13)) ^ (w[i - 2] >>> 10)
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0
    }
    let a = h0; let b = h1; let c = h2; let d = h3
    let e = h4; let f = h5; let g = h6; let h = h7
    for (let i = 0; i < 64; i += 1) {
      const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7))
      const ch = (e & f) ^ (~e & g)
      const t1 = (h + S1 + ch + SHA256_K[i] + w[i]) >>> 0
      const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10))
      const maj = (a & b) ^ (a & c) ^ (b & c)
      const t2 = (S0 + maj) >>> 0
      h = g; g = f; f = e; e = (d + t1) >>> 0
      d = c; c = b; b = a; a = (t1 + t2) >>> 0
    }
    h0 = (h0 + a) >>> 0; h1 = (h1 + b) >>> 0; h2 = (h2 + c) >>> 0; h3 = (h3 + d) >>> 0
    h4 = (h4 + e) >>> 0; h5 = (h5 + f) >>> 0; h6 = (h6 + g) >>> 0; h7 = (h7 + h) >>> 0
  }
  return [h0, h1, h2, h3, h4, h5, h6, h7].map((x) => x.toString(16).padStart(8, '0')).join('')
}

export function decodeBase64ToBytes(raw: string): Uint8Array | null {
  if (raw.length === 0) return new Uint8Array(0)
  if (raw.length % 4 !== 0 || !/^[A-Za-z0-9+/]*={0,2}$/.test(raw)) return null
  try {
    const bin = atob(raw)
    const out = new Uint8Array(bin.length)
    for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i)
    return out
  } catch {
    return null
  }
}

interface PendingChunkUpload {
  uploadId: WorkspaceUploadId
  sessionId: SessionId
  workspaceScopeId: string
  relPath: string
  totalBytes: number
  expectedSha256: Sha256Hex | null
  buffer: Uint8Array
  receivedBytes: number
  expiresAtMs: SafeU64
}

interface DemoManagedProcessRecord {
  summary: ManagedProcessSummary
  logChunks: string[]
  logBytes: number
  droppedBytes: number
}

export interface DemoAdeP0State {
  uploads: Map<WorkspaceUploadId, PendingChunkUpload>
  processes: Map<ManagedProcessId, DemoManagedProcessRecord>
  fileCache: Map<string, { content: string; bytes: Uint8Array; sha256: Sha256Hex }>
  prWatchGen: number
}

export function createDemoAdeP0State(): DemoAdeP0State {
  return {
    uploads: new Map(),
    processes: new Map(),
    fileCache: new Map(),
    prWatchGen: 0,
  }
}

export interface DemoAdeP0Context {
  state: DemoAdeP0State
  workspaceFiles: DemoWorkspaceFile[]
  boundWorkspaces: Extract<WorkspaceScope, { kind: 'git_repo' } | { kind: 'directory' }>[]
  worktrees: WorktreeSummary[]
  ptySessions: Map<PtySessionId, PtySessionSummary>
  snapshots: Map<SessionId, CanonicalSessionSnapshot>
  streamDelayMs: number
  nextId: (prefix: string) => string
  nextStreamSeq: () => SafeU64
  nowMs: () => SafeU64
  schedule: (fn: () => void, ms: number) => void
  emit: (match: (t: StreamTopic) => boolean, payload: StreamPayload) => void
}

function fail(code: ProtocolErrorException['code'], message: string): never {
  throw new ProtocolErrorException({ code, message, retryable: false, recovery_action: { kind: 'none' } })
}

export function handleDemoAdeP0Query(ctx: DemoAdeP0Context, req: QueryRequest): QueryResponse | null {
  switch (req.op) {
    case 'read_workspace_file_chunk': {
      const found = ctx.workspaceFiles.find((f) => f.rel_path === req.rel_path)
      if (!found) fail('not_found', `Workspace file ${req.rel_path} not found`)
      let cached = ctx.state.fileCache.get(found.rel_path)
      if (!cached || cached.content !== found.content_utf8) {
        const bytes = utf8Encoder.encode(found.content_utf8)
        if (bytes.byteLength > MAX_CHUNKED_FILE_BYTES) {
          fail('validation_failed', `File exceeds 2 MiB limit (${bytes.byteLength} B > ${MAX_CHUNKED_FILE_BYTES} B)`)
        }
        cached = { content: found.content_utf8, bytes, sha256: sha256HexBytes(bytes) }
        ctx.state.fileCache.set(found.rel_path, cached)
      }
      const rawBytes = cached.bytes
      const realSha = cached.sha256
      found.sha256 = realSha
      const chunkMax = Math.max(1, Math.min(req.max_bytes, MAX_FILE_CHUNK_BYTES))
      if (req.offset_bytes < 0 || (rawBytes.byteLength > 0 && req.offset_bytes > rawBytes.byteLength)) {
        fail('validation_failed', 'Invalid chunk offset_bytes')
      }
      const end = Math.min(rawBytes.byteLength, req.offset_bytes + chunkMax)
      const slice = rawBytes.subarray(req.offset_bytes, end)
      return {
        op: 'workspace_file_chunk',
        session_id: req.session_id,
        workspace_scope_id: req.workspace_scope_id,
        rel_path: found.rel_path,
        chunk_base64: demoBytesToBase64(slice),
        offset_bytes: req.offset_bytes,
        chunk_bytes: slice.byteLength,
        total_bytes: rawBytes.byteLength,
        sha256: realSha,
        eof: end >= rawBytes.byteLength,
      }
    }

    case 'resolve_workspace_git_remote': {
      const ws = ctx.boundWorkspaces.find((b) => b.scope_id === req.workspace_scope_id)
      if (!ws || ws.kind !== 'git_repo') {
        return { op: 'workspace_git_remote', workspace_scope_id: req.workspace_scope_id, remote: null }
      }
      const repoName = ws.display_name.replace(/[^A-Za-z0-9._-]/g, '-') || 'workspace-repo'
      return {
        op: 'workspace_git_remote',
        workspace_scope_id: req.workspace_scope_id,
        remote: { host: 'github.com', owner: 'demo-org', repo: repoName, remote_name: 'origin' },
      }
    }

    case 'fetch_git_hub_failed_check_logs': {
      const maxBytes = Math.min(req.max_bytes ?? MAX_GITHUB_CHECK_LOG_BYTES, MAX_GITHUB_CHECK_LOG_BYTES)
      const rawLog = `[ci] run #${req.run_id} (${req.repository})\nFAIL ui/src/checkout.test.tsx\n  AssertionError: expected status 200, got 422\n  Authorization: [REDACTED]\n`
      const truncated = utf8Encoder.encode(rawLog).byteLength > maxBytes
      return {
        op: 'git_hub_failed_check_logs',
        account_scope: req.account_scope,
        repository: req.repository,
        run_id: req.run_id,
        log_excerpt: truncated ? rawLog.slice(0, maxBytes) : rawLog,
        truncated,
        redacted: true,
        fetched_at_ms: ctx.nowMs(),
      }
    }

    case 'list_managed_processes': {
      const procs = [...ctx.state.processes.values()]
        .filter((p) => p.summary.session_id === req.session_id)
        .map((p) => ({ ...p.summary }))
      return {
        op: 'managed_process_list',
        session_id: req.session_id,
        processes: procs,
        max_per_session: MAX_MANAGED_PROCESSES_PER_SESSION,
      }
    }

    case 'read_managed_process_log': {
      const proc = ctx.state.processes.get(req.proc_id)
      if (!proc || proc.summary.session_id !== req.session_id) {
        fail('not_found', `Managed process ${req.proc_id} not found for session`)
      }
      const fullText = proc.logChunks.join('')
      const bytes = utf8Encoder.encode(fullText)
      const maxRead = Math.min(req.max_bytes ?? MAX_MANAGED_PROCESS_LOG_READ_BYTES, MAX_MANAGED_PROCESS_LOG_READ_BYTES)
      const effectiveStart = Math.max(0, req.cursor - proc.droppedBytes)
      const slice = bytes.subarray(Math.min(effectiveStart, bytes.byteLength), Math.min(bytes.byteLength, effectiveStart + maxRead))
      const nextCursor = proc.droppedBytes + Math.min(bytes.byteLength, effectiveStart + slice.byteLength)
      return {
        op: 'managed_process_log',
        session_id: req.session_id,
        proc_id: req.proc_id,
        cursor: req.cursor,
        next_cursor: nextCursor,
        dropped_bytes: proc.droppedBytes,
        log_chunk: utf8Decoder.decode(slice),
        redacted: true,
        eof: nextCursor >= proc.droppedBytes + bytes.byteLength,
      }
    }

    case 'list_managed_ports': {
      const ts = ctx.nowMs()
      const ports: ManagedPortSummary[] = []
      for (const proc of ctx.state.processes.values()) {
        if (proc.summary.session_id !== req.session_id) continue
        if (proc.summary.status !== 'running' && proc.summary.status !== 'ready') continue
        for (const port of proc.summary.listening_ports ?? []) {
          ports.push({
            port,
            host: '127.0.0.1',
            protocol: 'http',
            session_id: req.session_id,
            proc_id: proc.summary.proc_id,
            run_ref_id: proc.summary.run_ref_id,
            observed_at_ms: ts,
          })
        }
      }
      return { op: 'managed_port_list', session_id: req.session_id, ports, scanned_at_ms: ts }
    }

    default:
      return null
  }
}

export function handleDemoAdeP0Command(
  ctx: DemoAdeP0Context,
  req: CommandRequest,
  ts: SafeU64,
): CommandResponse | null {
  switch (req.op) {
    case 'begin_workspace_file_write': {
      if (req.total_bytes > MAX_CHUNKED_FILE_BYTES) {
        fail('validation_failed', `File exceeds 2 MiB limit (${req.total_bytes} B > ${MAX_CHUNKED_FILE_BYTES} B)`)
      }
      const existing = ctx.workspaceFiles.find((f) => f.rel_path === req.rel_path)
      if (existing && req.expected_sha256) {
        const currentSha = existing.sha256 || sha256HexBytes(utf8Encoder.encode(existing.content_utf8))
        if (currentSha !== req.expected_sha256) {
          fail('conflict', 'File was modified externally on disk (SHA-256 mismatch)')
        }
      }
      const uploadId = ctx.nextId('upload')
      const expiresAtMs = ts + 120_000
      ctx.state.uploads.set(uploadId, {
        uploadId,
        sessionId: req.session_id,
        workspaceScopeId: req.workspace_scope_id,
        relPath: req.rel_path,
        totalBytes: req.total_bytes,
        expectedSha256: req.expected_sha256 ?? null,
        buffer: new Uint8Array(req.total_bytes),
        receivedBytes: 0,
        expiresAtMs,
      })
      return {
        op: 'workspace_file_write_begun',
        upload_id: uploadId,
        max_chunk_bytes: MAX_FILE_CHUNK_BYTES,
        expires_at_ms: expiresAtMs,
      }
    }

    case 'append_workspace_file_chunk': {
      const upload = ctx.state.uploads.get(req.upload_id)
      if (!upload || upload.sessionId !== req.session_id) {
        fail('not_found', `Chunk upload ${req.upload_id} not found`)
      }
      const decoded = decodeBase64ToBytes(req.chunk_base64)
      if (!decoded || decoded.byteLength < 1 || decoded.byteLength > MAX_FILE_CHUNK_BYTES) {
        fail('validation_failed', 'Invalid workspace file chunk payload')
      }
      if (req.offset_bytes !== upload.receivedBytes || req.offset_bytes + decoded.byteLength > upload.totalBytes) {
        fail('validation_failed', `Out-of-order or overflowing chunk at offset ${req.offset_bytes}`)
      }
      upload.buffer.set(decoded, req.offset_bytes)
      upload.receivedBytes += decoded.byteLength
      return {
        op: 'workspace_file_chunk_appended',
        upload_id: upload.uploadId,
        received_bytes: upload.receivedBytes,
      }
    }

    case 'commit_workspace_file_write': {
      const upload = ctx.state.uploads.get(req.upload_id)
      if (!upload || upload.sessionId !== req.session_id) {
        fail('not_found', `Chunk upload ${req.upload_id} not found`)
      }
      ctx.state.uploads.delete(req.upload_id)
      if (upload.receivedBytes !== upload.totalBytes) {
        fail('validation_failed', `Incomplete upload: received ${upload.receivedBytes} of ${upload.totalBytes} B`)
      }
      const actualSha = sha256HexBytes(upload.buffer)
      if (actualSha !== req.content_sha256) {
        fail('validation_failed', 'Uploaded content SHA-256 mismatch')
      }
      const existing = ctx.workspaceFiles.find((f) => f.rel_path === upload.relPath)
      const expectedCas = req.expected_sha256 ?? upload.expectedSha256
      if (existing && expectedCas && existing.sha256 !== expectedCas) {
        fail('conflict', 'File was modified externally on disk (SHA-256 mismatch)')
      }
      const nextContent = utf8Decoder.decode(upload.buffer)
      if (existing) {
        existing.content_utf8 = nextContent
        existing.sha256 = actualSha
        existing.git_status = 'M'
      } else {
        ctx.workspaceFiles.push({
          rel_path: upload.relPath,
          content_utf8: nextContent,
          sha256: actualSha,
          git_status: 'A',
        })
      }
      return {
        op: 'workspace_file_write_committed',
        rel_path: upload.relPath,
        sha256: actualSha,
        bytes_written: upload.totalBytes,
      }
    }

    case 'start_pty_session': {
      const ptyId = ctx.nextId('pty')
      const summary: PtySessionSummary = {
        pty_session_id: ptyId,
        session_id: req.session_id ?? null,
        workspace_scope_id: req.workspace_scope_id ?? null,
        dimensions: { ...req.dimensions },
        state: 'running',
        started_at_ms: ts,
        title: req.initial_label?.trim() || `zsh · ${ctx.ptySessions.size + 1}`,
        raw_ansi: true,
      }
      ctx.ptySessions.set(ptyId, summary)
      return { op: 'pty_session_started', pty: { ...summary } }
    }

    case 'write_pty_input': {
      const pty = ctx.ptySessions.get(req.pty_session_id)
      if (!pty || pty.state !== 'running') {
        fail('not_found', `PTY session ${req.pty_session_id} is not running`)
      }
      const rawBytes = utf8Encoder.encode(req.data).byteLength
      if (rawBytes > MAX_PTY_INPUT_BYTES) {
        fail('validation_failed', `PTY input exceeds ${MAX_PTY_INPUT_BYTES} B limit`)
      }
      const trimmed = req.data.replace(/[\r\n]+$/, '')
      const isFail = /\b(fail|false|exit\s+1)\b/i.test(trimmed)
      const isFlood = /\b(flood|backpressure)\b/i.test(trimmed)
      ctx.schedule(() => {
        const outSeq = ctx.nextStreamSeq()
        ctx.emit((t) => t.kind === 'pty_output' && t.pty_session_id === req.pty_session_id, {
          channel: 'pty_output',
          event: {
            kind: 'output_chunk',
            pty_session_id: req.pty_session_id,
            seq: outSeq,
            data: `\x1b[32m$\x1b[0m ${trimmed}\n${isFail ? '\x1b[31mcommand failed (exit 1)\x1b[0m' : `ok: ${trimmed}`}\n`,
            backpressure: isFlood ? { dropped_bytes: 16_384, truncated: true, coalesced_chunks: 12 } : null,
            timestamp_ms: ctx.nowMs(),
          },
        })
        const oscSeq = ctx.nextStreamSeq()
        ctx.emit((t) => t.kind === 'pty_output' && t.pty_session_id === req.pty_session_id, {
          channel: 'pty_output',
          event: {
            kind: 'osc7501',
            seq: oscSeq,
            event: {
              pty_session_id: req.pty_session_id,
              phase: 'command_completed',
              status_text: isFail ? 'Failed' : 'Completed',
              truncated: isFlood,
              exit_code: isFail ? 1 : 0,
              command_label: trimmed || 'shell',
              duration_ms: 42,
              observed_at_ms: ctx.nowMs(),
            },
          },
        })
      }, ctx.streamDelayMs)
      return {
        op: 'pty_input_accepted',
        pty_session_id: req.pty_session_id,
        accepted_bytes: rawBytes,
        lane: req.lane,
      }
    }

    case 'resize_pty_session': {
      const pty = ctx.ptySessions.get(req.pty_session_id)
      if (!pty) fail('not_found', `PTY session ${req.pty_session_id} not found`)
      pty.dimensions = { ...req.dimensions }
      return { op: 'pty_session_resized', pty_session_id: req.pty_session_id, dimensions: { ...req.dimensions } }
    }

    case 'terminate_pty_session': {
      const pty = ctx.ptySessions.get(req.pty_session_id)
      if (pty) pty.state = 'terminated'
      ctx.emit((t) => t.kind === 'pty_output' && t.pty_session_id === req.pty_session_id, {
        channel: 'pty_output',
        event: {
          kind: 'exited',
          pty_session_id: req.pty_session_id,
          seq: ctx.nextStreamSeq(),
          exit_code: null,
          cleanup: 'confirmed',
          timestamp_ms: ts,
        },
      })
      return { op: 'pty_session_terminated', pty_session_id: req.pty_session_id, cleanup: 'confirmed' }
    }

    case 'create_git_hub_pull_request': {
      const wt = ctx.worktrees.find((w) => w.worktree_id === req.worktree_id)
      const headRef = wt?.branch_name ?? 'feat/demo'
      if (wt && wt.branch_name === req.base_branch) {
        fail('validation_failed', 'Source worktree branch cannot match base_branch')
      }
      const ws = ctx.boundWorkspaces.find((b) => b.scope_id === req.workspace_scope_id)
      const repoSlug = `demo-org/${(ws?.display_name ?? 'workspace').replace(/[^A-Za-z0-9._-]/g, '-') || 'workspace-repo'}`
      const prNumber = 143
      return {
        op: 'git_hub_pull_request_created', workspace_scope_id: req.workspace_scope_id,
        worktree_id: req.worktree_id, repository: repoSlug, pr_number: prNumber,
        url: `https://github.com/${repoSlug}/pull/${prNumber}`, head_ref: headRef,
        base_ref: req.base_branch, draft: req.draft, created_at_ms: ts,
      }
    }

    case 'watch_git_hub_pull_request': {
      if (req.auto_fix_max_attempts > MAX_GITHUB_AUTO_FIX_ATTEMPTS) {
        fail('validation_failed', `auto_fix_max_attempts must be <= ${MAX_GITHUB_AUTO_FIX_ATTEMPTS}`)
      }
      ctx.state.prWatchGen += 1
      return {
        op: 'git_hub_pull_request_watched',
        session_id: req.session_id,
        account_scope: req.account_scope,
        repository: req.repository,
        pr_number: req.pr_number,
        auto_fix_max_attempts: req.auto_fix_max_attempts,
        watch_generation: ctx.state.prWatchGen,
        watched_at_ms: ts,
      }
    }

    case 'start_managed_process': {
      const activeForSession = [...ctx.state.processes.values()].filter(
        (p) => p.summary.session_id === req.session_id && (p.summary.status === 'starting' || p.summary.status === 'running' || p.summary.status === 'ready'),
      )
      if (activeForSession.length >= MAX_MANAGED_PROCESSES_PER_SESSION) {
        fail('validation_failed', `Session reached limit of ${MAX_MANAGED_PROCESSES_PER_SESSION} managed processes`)
      }
      const procId = ctx.nextId('proc')
      const port = req.port_hint ?? 3000
      const initialLog = `[proc] started: ${req.command}\nlistening on http://127.0.0.1:${port}\n`
      const summary: ManagedProcessSummary = {
        proc_id: procId,
        session_id: req.session_id,
        workspace_scope_id: req.workspace_scope_id,
        run_ref_id: ctx.nextId('runref'),
        command_preview: req.command.slice(0, 120),
        cwd_rel: req.cwd_rel ?? null,
        status: 'ready',
        port_hint: port,
        listening_ports: [port],
        exit_code: null,
        started_at_ms: ts,
        updated_at_ms: ts,
      }
      const logBytes = Math.min(utf8Encoder.encode(initialLog).byteLength, MAX_MANAGED_PROCESS_LOG_RING_BYTES)
      ctx.state.processes.set(procId, { summary, logChunks: [initialLog], logBytes, droppedBytes: 0 })
      return { op: 'managed_process_started', process: { ...summary }, initial_log: initialLog, ready: true }
    }

    case 'stop_managed_process': {
      const proc = ctx.state.processes.get(req.proc_id)
      if (!proc || proc.summary.session_id !== req.session_id) {
        fail('not_found', `Managed process ${req.proc_id} not found for session`)
      }
      proc.summary.status = 'terminated'
      proc.summary.listening_ports = []
      proc.summary.updated_at_ms = ts
      return {
        op: 'managed_process_stopped',
        session_id: req.session_id,
        proc_id: req.proc_id,
        cleanup: 'confirmed',
        stopped_at_ms: ts,
      }
    }

    case 'review_proposed_plan': {
      if (req.approved && req.transition_to_mode) {
        const snap = ctx.snapshots.get(req.session_id)
        if (snap) snap.summary.permission_mode = req.transition_to_mode
      }
      // Delegate actual plan card status update to W3 services handler
      return null
    }

    default:
      return null
  }
}
