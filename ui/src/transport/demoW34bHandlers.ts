// Wave 3.4B Deterministic DemoTransport controller (D40 anti-bloat).
// Handles all w34b_ops queries/commands/streams plus native voice capture, artifact export, and external HTTPS open.
import {
  isValidVoiceLanguageHint,
  MAX_VOICE_DURATION_MS,
  type ActiveRunEntry,
  type CommandRequest,
  type CommandResponse,
  type QueryRequest,
  type QueryResponse,
  type StreamPayload,
  type StreamTopic,
  type SttEngineId,
  type SttModelStatus,
  type VoiceTranscriptionResult,
} from '@hexagon/protocol-ts'
import {
  ProtocolErrorException,
  type ExportArtifactArgs,
  type ExportArtifactResult,
  type SystemPermissionRow,
  type VoiceCaptureStarted,
  type VoiceLevelHandler,
  type VoiceStopAndTranscribeArgs,
} from './client'

export interface DemoW34bHostContext {
  nowMs: () => number
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => void
  getSystemPermissions: () => SystemPermissionRow[]
}

const MB = 1024 * 1024

function makeInitialSttModels(): SttModelStatus[] {
  return [
    {
      engine_id: 'sense_voice_small_local',
      display_name: 'SenseVoiceSmall (int8)',
      approx_bytes: 239 * MB,
      phase: { kind: 'not_installed' },
      worker_warm: false,
      idle_unload_in_secs: null,
      available_on_host: true,
    },
    {
      engine_id: 'whisper_large_v3_turbo_local',
      display_name: 'Whisper Large v3 Turbo (q5_0)',
      approx_bytes: 547 * MB,
      phase: { kind: 'not_installed' },
      worker_warm: false,
      idle_unload_in_secs: null,
      available_on_host: true,
    },
    {
      engine_id: 'apple_speech_analyzer',
      display_name: 'Apple SpeechAnalyzer',
      approx_bytes: 0,
      phase: { kind: 'ready', installed_bytes: 0 },
      worker_warm: false,
      idle_unload_in_secs: null,
      available_on_host: true,
    },
    {
      engine_id: 'groq_whisper_turbo',
      display_name: 'Groq Whisper Turbo',
      approx_bytes: 0,
      phase: { kind: 'ready', installed_bytes: 0 },
      worker_warm: false,
      idle_unload_in_secs: null,
      available_on_host: true,
    },
    {
      engine_id: 'bailian_asr',
      display_name: 'Alibaba Bailian ASR',
      approx_bytes: 0,
      phase: { kind: 'ready', installed_bytes: 0 },
      worker_warm: false,
      idle_unload_in_secs: null,
      available_on_host: true,
    },
    {
      engine_id: 'open_ai_transcribe',
      display_name: 'OpenAI gpt-4o-mini-transcribe',
      approx_bytes: 0,
      phase: { kind: 'ready', installed_bytes: 0 },
      worker_warm: false,
      idle_unload_in_secs: null,
      available_on_host: true,
    },
    {
      engine_id: 'doubao_asr',
      display_name: 'Volcengine Doubao ASR',
      approx_bytes: 0,
      phase: { kind: 'ready', installed_bytes: 0 },
      worker_warm: false,
      idle_unload_in_secs: null,
      available_on_host: true,
    },
  ]
}

export class DemoW34bController {
  private readonly host: DemoW34bHostContext
  private readonly models = new Map<SttEngineId, SttModelStatus>()
  private readonly downloadTimers = new Map<SttEngineId, ReturnType<typeof setTimeout>[]>()
  private readonly voiceLevelListeners = new Set<VoiceLevelHandler>()
  private activeRuns: ActiveRunEntry[] = []
  private captureTimer: ReturnType<typeof setInterval> | null = null
  private captureStartedAtMs = 0
  private capturing = false
  public downloadStepDelayMs = 40
  public demoTranscriptOverride: Partial<VoiceTranscriptionResult> | null = null
  public lastExportedArtifact: ExportArtifactArgs | null = null
  public lastOpenedExternalUrl: string | null = null

  constructor(host: DemoW34bHostContext) {
    this.host = host
    for (const m of makeInitialSttModels()) {
      this.models.set(m.engine_id, m)
    }
  }

  public setModelStatus(status: SttModelStatus): void {
    this.models.set(status.engine_id, { ...status })
    this.emitSttProgress(status)
  }

  public setActiveRuns(runs: ActiveRunEntry[]): void {
    this.activeRuns = runs.map((r) => ({ ...r }))
    this.host.emit(
      (topic) => topic.kind === 'active_runs',
      {
        channel: 'active_runs_changed',
        runs: this.activeRuns.map((r) => ({ ...r })),
        snapshot_at_ms: this.host.nowMs(),
      },
    )
  }

  public getActiveRuns(): ActiveRunEntry[] {
    return this.activeRuns.map((r) => ({ ...r }))
  }

  private emitSttProgress(status: SttModelStatus): void {
    this.host.emit(
      (topic) => topic.kind === 'stt_model_download',
      { channel: 'stt_model_progress', status: { ...status } },
    )
  }

  private clearDownloadTimers(engineId: SttEngineId): void {
    const timers = this.downloadTimers.get(engineId)
    if (timers) {
      for (const id of timers) clearTimeout(id)
      this.downloadTimers.delete(engineId)
    }
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    switch (req.op) {
      case 'list_stt_models':
        return {
          op: 'stt_model_list',
          models: [...this.models.values()].map((m) => ({ ...m })),
        }
      case 'list_active_runs':
        return {
          op: 'active_run_list',
          runs: this.activeRuns.map((r) => ({ ...r })),
          snapshot_at_ms: this.host.nowMs(),
        }
      default:
        return null
    }
  }

  handleCommand(req: CommandRequest): CommandResponse | null {
    switch (req.op) {
      case 'start_stt_model_download': {
        const model = this.models.get(req.engine_id)
        if (!model) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Unknown STT engine ${req.engine_id}`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        this.clearDownloadTimers(req.engine_id)
        const total = model.approx_bytes || 239 * MB
        const step1: SttModelStatus = {
          ...model,
          phase: { kind: 'downloading', downloaded_bytes: Math.round(total * 0.35), total_bytes: total },
        }
        this.models.set(req.engine_id, step1)
        this.emitSttProgress(step1)

        const d = Math.max(10, this.downloadStepDelayMs)
        const timers: ReturnType<typeof setTimeout>[] = []
        timers.push(
          setTimeout(() => {
            const cur = this.models.get(req.engine_id)
            if (!cur || cur.phase.kind !== 'downloading') return
            const next: SttModelStatus = {
              ...cur,
              phase: { kind: 'downloading', downloaded_bytes: Math.round(total * 0.8), total_bytes: total },
            }
            this.models.set(req.engine_id, next)
            this.emitSttProgress(next)
          }, d),
        )
        timers.push(
          setTimeout(() => {
            const cur = this.models.get(req.engine_id)
            if (!cur || cur.phase.kind !== 'downloading') return
            const next: SttModelStatus = { ...cur, phase: { kind: 'verifying' } }
            this.models.set(req.engine_id, next)
            this.emitSttProgress(next)
          }, d * 2),
        )
        timers.push(
          setTimeout(() => {
            const cur = this.models.get(req.engine_id)
            if (!cur || cur.phase.kind !== 'verifying') return
            const next: SttModelStatus = {
              ...cur,
              phase: { kind: 'ready', installed_bytes: total },
            }
            this.models.set(req.engine_id, next)
            this.downloadTimers.delete(req.engine_id)
            this.emitSttProgress(next)
          }, d * 3),
        )
        this.downloadTimers.set(req.engine_id, timers)
        return { op: 'stt_model_download_started', engine_id: req.engine_id }
      }

      case 'cancel_stt_model_download': {
        this.clearDownloadTimers(req.engine_id)
        const model = this.models.get(req.engine_id)
        if (model) {
          const next: SttModelStatus = { ...model, phase: { kind: 'not_installed' } }
          this.models.set(req.engine_id, next)
          this.emitSttProgress(next)
        }
        return { op: 'stt_model_download_cancelled', engine_id: req.engine_id }
      }

      case 'delete_stt_model': {
        this.clearDownloadTimers(req.engine_id)
        const model = this.models.get(req.engine_id)
        const freed = model && model.phase.kind === 'ready' ? model.phase.installed_bytes : 0
        if (model) {
          const next: SttModelStatus = {
            ...model,
            worker_warm: false,
            idle_unload_in_secs: null,
            phase: { kind: 'not_installed' },
          }
          this.models.set(req.engine_id, next)
          this.emitSttProgress(next)
        }
        return { op: 'stt_model_deleted', engine_id: req.engine_id, freed_bytes: freed }
      }

      case 'transcribe_voice':
        return {
          op: 'voice_transcribed',
          result: this.buildTranscript(req.engine_id, Boolean(req.ai_polish), 1_400),
        }

      case 'cancel_voice_transcription':
        return { op: 'voice_transcription_cancelled' }

      default:
        return null
    }
  }

  private buildTranscript(
    engineId: SttEngineId,
    aiPolish: boolean,
    durationMs: number,
  ): VoiceTranscriptionResult {
    const rawText = this.demoTranscriptOverride?.raw_text ?? 'refactor voice slice and check active runs'
    const polished =
      this.demoTranscriptOverride?.polished_text !== undefined
        ? this.demoTranscriptOverride.polished_text
        : aiPolish
          ? 'Refactor voiceSlice and verify ActiveRuns projection.'
          : null
    const usedPolish =
      this.demoTranscriptOverride?.used_polish !== undefined
        ? this.demoTranscriptOverride.used_polish
        : Boolean(aiPolish && polished)
    return {
      raw_text: rawText,
      polished_text: polished,
      used_polish: usedPolish,
      fallback_reason: this.demoTranscriptOverride?.fallback_reason ?? null,
      engine_id: this.demoTranscriptOverride?.engine_id ?? engineId,
      duration_ms: this.demoTranscriptOverride?.duration_ms ?? Math.max(250, durationMs),
      latency_ms: this.demoTranscriptOverride?.latency_ms ?? 180,
    }
  }

  async startVoiceCapture(): Promise<VoiceCaptureStarted> {
    const mic = this.host.getSystemPermissions().find((p) => p.kind === 'microphone')
    if (mic && mic.status !== 'granted') {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'Microphone permission is required for voice input',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    this.stopCaptureTimer()
    this.capturing = true
    this.captureStartedAtMs = Date.now()
    let tick = 0
    this.captureTimer = setInterval(() => {
      if (!this.capturing) return
      tick += 1
      const elapsedMs = Math.min(MAX_VOICE_DURATION_MS, Date.now() - this.captureStartedAtMs)
      const rms = Math.min(255, Math.max(12, Math.round(68 + 54 * Math.sin(tick * 0.7))))
      for (const listener of this.voiceLevelListeners) {
        listener({ rms, elapsed_ms: elapsedMs })
      }
      if (elapsedMs >= MAX_VOICE_DURATION_MS) {
        this.stopCaptureTimer()
      }
    }, 50)
    return {
      started: true,
      sample_rate_hz: 16_000,
      max_duration_ms: MAX_VOICE_DURATION_MS,
    }
  }

  async stopAndTranscribeVoice(args: VoiceStopAndTranscribeArgs): Promise<VoiceTranscriptionResult> {
    if (args.languageHint != null && !isValidVoiceLanguageHint(args.languageHint)) {
      throw new ProtocolErrorException({
        code: 'validation_failed',
        message: `Invalid language_hint: ${args.languageHint}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    const elapsed = this.capturing ? Math.max(250, Date.now() - this.captureStartedAtMs) : 1_200
    this.capturing = false
    this.stopCaptureTimer()
    return this.buildTranscript(args.engineId, args.aiPolish, elapsed)
  }

  async cancelVoiceCapture(): Promise<void> {
    this.capturing = false
    this.stopCaptureTimer()
  }

  async subscribeVoiceLevel(handler: VoiceLevelHandler): Promise<() => void> {
    this.voiceLevelListeners.add(handler)
    return () => {
      this.voiceLevelListeners.delete(handler)
    }
  }

  async exportArtifact(args: ExportArtifactArgs): Promise<ExportArtifactResult> {
    this.lastExportedArtifact = { ...args }
    const byteLen = new TextEncoder().encode(args.content).length
    return { saved: true, byte_len: byteLen }
  }

  async openExternalHttps(url: string): Promise<void> {
    let parsed: URL
    try {
      parsed = new URL(url)
    } catch {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'Invalid external HTTPS URL',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    if (parsed.protocol !== 'https:' || !parsed.hostname || parsed.username || parsed.password) {
      throw new ProtocolErrorException({
        code: 'unauthorized',
        message: 'Only clean https:// URLs may be opened externally',
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }
    this.lastOpenedExternalUrl = parsed.toString()
  }

  private stopCaptureTimer(): void {
    if (this.captureTimer) {
      clearInterval(this.captureTimer)
      this.captureTimer = null
    }
  }

  dispose(): void {
    this.capturing = false
    this.stopCaptureTimer()
    this.voiceLevelListeners.clear()
    for (const id of [...this.downloadTimers.keys()]) {
      this.clearDownloadTimers(id)
    }
  }
}
