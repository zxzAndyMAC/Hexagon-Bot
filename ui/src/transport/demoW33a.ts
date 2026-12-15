// Wave 3.3A DemoTransport helpers: real `steer_turn`, CAS-guarded `revert_turn_hunk`,
// `send_message.diff_annotations` telemetry, and deterministic test hooks.
import {
  isSafeRelativeDiffPath,
  isValidSha256Hex,
  MAX_STEER_ATTACHMENT_TOKENS,
  MAX_STEER_TEXT_BYTES,
  type AgentBackendStatus,
  type BackendId,
  type CommandRequest,
  type CommandResponse,
  type DiffAnnotationRef,
  type SessionId,
  type Sha256Hex,
  type SteerCapability,
  type SteerDisposition,
  type StreamPayload,
  type StreamTopic,
  type TurnDiffSnapshot,
  type TurnId,
} from '@hexagon/protocol-ts'
import { ProtocolErrorException } from './client'
import { demoSha256Hex, makeDemoTurnDiff } from './demoW3Seed'

const utf8Encoder = new TextEncoder()

export interface DemoW33aHost {
  backends: AgentBackendStatus[]
  turnDiffs: Map<SessionId, TurnDiffSnapshot>
  nowMs: () => number
  requireSession: (id: SessionId) => unknown
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => void
  nextStreamSeq: () => number
}

export interface DemoSteerRecord {
  session_id: SessionId
  turn_id: TurnId
  text: string
  disposition: SteerDisposition
}

export class DemoW33aController {
  nextSteerDisposition: SteerDisposition | null = null
  nextSteerReason: string | null = null
  steerHistory: DemoSteerRecord[] = []
  sentDiffAnnotationsBySession: Record<SessionId, DiffAnnotationRef[][]> = {}
  private readonly host: DemoW33aHost

  constructor(host: DemoW33aHost) {
    this.host = host
  }

  setBackendSteerCapability(backendId: BackendId, capability: SteerCapability): void {
    const target = this.host.backends.find((b) => b.backend_id === backendId)
    if (target) {
      target.steer_capability = capability
    }
  }

  setNextSteerDisposition(disposition: SteerDisposition | null, reason: string | null = null): void {
    this.nextSteerDisposition = disposition
    this.nextSteerReason = reason
  }

  mutateTurnDiffFileSha(sessionId: SessionId, relPath: string, newSha?: Sha256Hex): Sha256Hex {
    const ts = this.host.nowMs()
    const cur = this.host.turnDiffs.get(sessionId) ?? makeDemoTurnDiff(sessionId, ts)
    const computedSha = newSha ?? demoSha256Hex(`external-edit:${sessionId}:${relPath}:${ts}`)
    const nextFiles = cur.files.map((f) =>
      f.relative_path === relPath ? { ...f, current_sha256: computedSha } : f,
    )
    this.host.turnDiffs.set(sessionId, { ...cur, files: nextFiles, generated_at_ms: ts })
    return computedSha
  }

  recordSentDiffAnnotations(sessionId: SessionId, annotations: DiffAnnotationRef[]): void {
    const prev = this.sentDiffAnnotationsBySession[sessionId] ?? []
    this.sentDiffAnnotationsBySession[sessionId] = [...prev, annotations.map((a) => ({ ...a }))]
  }

  handleCommand(req: CommandRequest): CommandResponse | null {
    const ts = this.host.nowMs()
    if (req.op === 'steer_turn') {
      this.host.requireSession(req.session_id)
      const trimmed = req.text.trim()
      if (!trimmed || utf8Encoder.encode(req.text).length > MAX_STEER_TEXT_BYTES) {
        throw new ProtocolErrorException({
          code: 'validation_failed',
          message: `steer_turn.text must be non-blank and <= ${MAX_STEER_TEXT_BYTES} UTF-8 bytes`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      if (trimmed.startsWith('/')) {
        throw new ProtocolErrorException({
          code: 'validation_failed',
          message: 'Slash commands cannot be injected via steer_turn',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      if ((req.attachment_tokens?.length ?? 0) > MAX_STEER_ATTACHMENT_TOKENS) {
        throw new ProtocolErrorException({
          code: 'validation_failed',
          message: `steer_turn.attachment_tokens exceeds max ${MAX_STEER_ATTACHMENT_TOKENS}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }

      const disposition: SteerDisposition = this.nextSteerDisposition ?? 'injected'
      const reason = this.nextSteerReason
      const steerSeq = this.host.nextStreamSeq()
      this.steerHistory.push({
        session_id: req.session_id,
        turn_id: req.turn_id,
        text: trimmed,
        disposition,
      })

      this.host.emit(
        (topic) => topic.kind === 'session_timeline' && topic.session_id === req.session_id,
        {
          channel: 'session_delta',
          delta: {
            kind: 'turn_steered',
            session_id: req.session_id,
            turn_id: req.turn_id,
            bot_id: 'bot-architect',
            attempt_epoch: 1,
            seq: steerSeq,
            disposition,
            preview: trimmed.slice(0, 120),
            timestamp_ms: ts,
          },
        },
      )

      return {
        op: 'turn_steered',
        session_id: req.session_id,
        turn_id: req.turn_id,
        disposition,
        steer_seq: steerSeq,
        reason,
      }
    }

    if (req.op === 'revert_turn_hunk') {
      this.host.requireSession(req.session_id)
      if (!isSafeRelativeDiffPath(req.rel_path) || !isValidSha256Hex(req.expected_sha256)) {
        throw new ProtocolErrorException({
          code: 'validation_failed',
          message: 'Invalid rel_path or expected_sha256 for revert_turn_hunk',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }

      const cur = this.host.turnDiffs.get(req.session_id) ?? makeDemoTurnDiff(req.session_id, ts)
      const fileIdx = cur.files.findIndex((f) => f.relative_path === req.rel_path)
      if (fileIdx < 0) {
        throw new ProtocolErrorException({
          code: 'not_found',
          message: `Diff file ${req.rel_path} not found`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }

      const file = cur.files[fileIdx]
      if (!file.current_sha256 || file.current_sha256 !== req.expected_sha256) {
        throw new ProtocolErrorException({
          code: 'conflict',
          message: 'File changed on disk since diff snapshot (SHA-256 mismatch)',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      if (!Number.isInteger(req.hunk_index) || req.hunk_index < 0 || req.hunk_index >= file.hunks.length) {
        throw new ProtocolErrorException({
          code: 'not_found',
          message: `Hunk index ${req.hunk_index} out of range for ${req.rel_path}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }

      const remainingHunks = file.hunks.filter((_, idx) => idx !== req.hunk_index)
      const newSha = demoSha256Hex(
        `hunk-reverted:${req.session_id}:${req.rel_path}:${req.hunk_index}:${file.current_sha256}:${ts}`,
      )
      const recomputeCounts = (hunks: typeof remainingHunks) => {
        let added = 0
        let removed = 0
        for (const h of hunks) {
          for (const ln of h.lines) {
            if (ln.kind === 'added') added += 1
            else if (ln.kind === 'removed') removed += 1
          }
        }
        return { added, removed }
      }

      const nextFiles = cur.files
        .map((f, idx) => {
          if (idx !== fileIdx) return f
          const counts = recomputeCounts(remainingHunks)
          return {
            ...f,
            added_lines: counts.added,
            removed_lines: counts.removed,
            current_sha256: newSha,
            hunks: remainingHunks,
          }
        })
        .filter((f) => f.hunks.length > 0)

      const totalAdded = nextFiles.reduce((acc, f) => acc + f.added_lines, 0)
      const totalRemoved = nextFiles.reduce((acc, f) => acc + f.removed_lines, 0)
      this.host.turnDiffs.set(req.session_id, {
        ...cur,
        files: nextFiles,
        total_added_lines: totalAdded,
        total_removed_lines: totalRemoved,
        generated_at_ms: ts,
      })

      return {
        op: 'turn_hunk_reverted',
        session_id: req.session_id,
        turn_id: req.turn_id,
        rel_path: req.rel_path,
        hunk_index: req.hunk_index,
        new_sha256: newSha,
        reverted_at_ms: ts,
      }
    }

    return null
  }
}
