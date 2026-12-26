// ADE-CORE-P2 Wave P2-A offline stateful DemoTransport controller:
// - Scale-to-Zero LSP (`MAX_LIVE_LSPS = 2` LRU), hover / goto-definition / find-references
// - Dual-segment `<= 1K Token` RepoMap (`static <= 600t` L1 + `dynamic <= 400t` L3)
// - Fullstack VerifyPulse envelope (`RootCauseCard` + D57 2-round identical-fingerprint circuit breaker)
// - Data-driven 90% Shadow Precompact status indicator
import {
  MAX_LIVE_LSPS,
  type LspHostStatus,
  type LspInstanceSummary,
  type LspLanguageId,
  type LspLocation,
  type QueryRequest,
  type QueryResponse,
  type RepoMapSnapshot,
  type SafeU64,
  type SessionId,
  type ShadowPrecompactStatus,
  type StreamPayload,
  type StreamTopic,
  type VerifyPulseEnvelope,
  type WorkspaceScopeId,
} from '@hexagon/protocol-ts'
import { demoSha256Hex } from './demoW3Seed'

export interface DemoP2aHostContext {
  nowMs: () => number
  nextStreamSeq: () => SafeU64
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => SafeU64
}

function inferLspLanguage(relPath: string): LspLanguageId {
  if (relPath.endsWith('.rs')) return 'rust'
  if (relPath.endsWith('.ts') || relPath.endsWith('.tsx')) return 'type_script'
  if (relPath.endsWith('.js') || relPath.endsWith('.jsx')) return 'java_script'
  if (relPath.endsWith('.py')) return 'python'
  if (relPath.endsWith('.go')) return 'go'
  if (relPath.endsWith('.swift')) return 'swift'
  if (relPath.endsWith('.m') || relPath.endsWith('.mm')) return 'obj_c'
  return 'cpp'
}

export class DemoP2aController {
  private readonly ctx: DemoP2aHostContext
  private lspInstances = new Map<string, LspInstanceSummary>()
  private customHostStatus: LspHostStatus | null = null
  private repoMaps = new Map<WorkspaceScopeId, RepoMapSnapshot>()
  private verifyPulses = new Map<SessionId, VerifyPulseEnvelope | null>()
  private shadowStatuses = new Map<SessionId, ShadowPrecompactStatus[]>()

  constructor(ctx: DemoP2aHostContext) {
    this.ctx = ctx
    this.reset()
  }

  reset(): void {
    this.lspInstances.clear()
    this.customHostStatus = null
    this.repoMaps.clear()
    this.verifyPulses.clear()
    this.shadowStatuses.clear()
  }

  private touchLspInstance(scopeId: WorkspaceScopeId, lang: LspLanguageId): LspInstanceSummary {
    const key = `${scopeId}:${lang}`
    const ts = this.ctx.nowMs()
    const existing = this.lspInstances.get(key)
    if (existing) {
      const updated: LspInstanceSummary = {
        ...existing,
        state: 'warm',
        last_used_at_ms: ts,
      }
      this.lspInstances.set(key, updated)
      return updated
    }
    const warmEntries = [...this.lspInstances.entries()].filter(([, v]) => v.state === 'warm')
    if (warmEntries.length >= MAX_LIVE_LSPS) {
      warmEntries.sort((a, b) => (a[1].last_used_at_ms ?? 0) - (b[1].last_used_at_ms ?? 0))
      const [evictKey, evictVal] = warmEntries[0]
      this.lspInstances.set(evictKey, {
        ...evictVal,
        state: 'dormant',
        rss_bytes: 0,
      })
    }
    const created: LspInstanceSummary = {
      workspace_scope_id: scopeId,
      language_id: lang,
      state: 'warm',
      rss_bytes: 94_371_840,
      effective_ttl_ms: 180_000,
      last_used_at_ms: ts,
    }
    this.lspInstances.set(key, created)
    return created
  }

  private hasWarmLspForScope(scopeId: WorkspaceScopeId): boolean {
    for (const inst of this.lspInstances.values()) {
      if (inst.workspace_scope_id === scopeId && inst.state === 'warm') return true
    }
    return false
  }

  seedRepoMap(scopeId: WorkspaceScopeId, snapshot: RepoMapSnapshot): void {
    this.repoMaps.set(scopeId, snapshot)
  }

  seedLspHostStatus(status: LspHostStatus): void {
    this.customHostStatus = status
  }

  seedVerifyPulse(sessionId: SessionId, envelope: VerifyPulseEnvelope | null): void {
    this.verifyPulses.set(sessionId, envelope)
    if (envelope) {
      const seq = this.ctx.nextStreamSeq()
      this.ctx.emit(
        (topic) => topic.kind === 'session_timeline' && topic.session_id === sessionId,
        {
          channel: 'session_delta',
          delta: {
            kind: 'verify_pulse_updated',
            session_id: sessionId,
            envelope,
            seq,
          },
        },
      )
    }
  }

  seedShadowPrecompact(sessionId: SessionId, statuses: ShadowPrecompactStatus[]): void {
    this.shadowStatuses.set(sessionId, statuses)
    const first = statuses[0]
    if (first) {
      const seq = this.ctx.nextStreamSeq()
      this.ctx.emit(
        (topic) => topic.kind === 'session_timeline' && topic.session_id === sessionId,
        {
          channel: 'session_delta',
          delta: {
            kind: 'shadow_precompact_ready',
            session_id: sessionId,
            status: first,
            seq,
          },
        },
      )
    }
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    const ts = this.ctx.nowMs()
    switch (req.op) {
      case 'lsp_hover': {
        const lang = inferLspLanguage(req.rel_path)
        this.touchLspInstance(req.workspace_scope_id, lang)
        return {
          op: 'lsp_hover_result',
          workspace_scope_id: req.workspace_scope_id,
          result: {
            rel_path: req.rel_path,
            position: req.position,
            contents_markdown: `\`\`\`ts\nfunction resolveContextBudget(tokens: number): BudgetTier\n\`\`\`\nEvaluates static L1 + dynamic L3 context budgets for \`${req.rel_path}\`.`,
            range: {
              start: { line: req.position.line, character: Math.max(0, req.position.character - 2) },
              end: { line: req.position.line, character: req.position.character + 14 },
            },
            language_id: lang,
          },
        }
      }

      case 'lsp_goto_definition': {
        const lang = inferLspLanguage(req.rel_path)
        this.touchLspInstance(req.workspace_scope_id, lang)
        const locations: LspLocation[] = [
          {
            rel_path: req.rel_path,
            range: {
              start: { line: Math.max(0, req.position.line - 4), character: 0 },
              end: { line: Math.max(0, req.position.line - 4), character: 32 },
            },
            preview: 'export function resolveContextBudget(tokens: number)',
          },
        ]
        return {
          op: 'lsp_locations',
          workspace_scope_id: req.workspace_scope_id,
          locations,
          truncated: false,
        }
      }

      case 'lsp_find_references': {
        const lang = inferLspLanguage(req.rel_path)
        this.touchLspInstance(req.workspace_scope_id, lang)
        const locations: LspLocation[] = [
          {
            rel_path: req.rel_path,
            range: {
              start: { line: req.position.line, character: req.position.character },
              end: { line: req.position.line, character: req.position.character + 12 },
            },
            preview: 'const tier = resolveContextBudget(currentTokens)',
          },
          {
            rel_path: 'src/scheduler.ts',
            range: {
              start: { line: 42, character: 6 },
              end: { line: 42, character: 26 },
            },
            preview: 'return resolveContextBudget(entry.tokens)',
          },
        ]
        return {
          op: 'lsp_locations',
          workspace_scope_id: req.workspace_scope_id,
          locations,
          truncated: false,
        }
      }

      case 'get_lsp_host_status': {
        if (this.customHostStatus) {
          return { op: 'lsp_host_status', status: { ...this.customHostStatus } }
        }
        const instances = [...this.lspInstances.values()]
        const activeCount = instances.filter((i) => i.state === 'warm').length
        return {
          op: 'lsp_host_status',
          status: {
            max_live_lsps: MAX_LIVE_LSPS,
            active_count: activeCount,
            instances,
            symbol_cache_bytes: 384_512,
            updated_at_ms: ts,
          },
        }
      }

      case 'get_repo_map': {
        const seeded = this.repoMaps.get(req.workspace_scope_id)
        if (seeded) return { op: 'repo_map_snapshot', snapshot: seeded }
        const mentioned = req.mentioned_paths ?? []
        const usedWarmLsp = this.hasWarmLspForScope(req.workspace_scope_id)
        const staticLines = [
          'src/index.ts:1: export function bootstrapApp()',
          'src/store.ts:18: export const useAppStore',
          'src/scheduler.ts:42: export function resolveContextBudget(tokens: number)',
        ]
        const dynamicLines =
          mentioned.length > 0
            ? mentioned.slice(0, 6).map((p, idx) => `${p}:${(idx + 1) * 10}: referenced symbol slice`)
            : ['src/scheduler.ts:42: resolveContextBudget -> BudgetTier']
        const snapshot: RepoMapSnapshot = {
          workspace_scope_id: req.workspace_scope_id,
          head_oid: 'ba64ffa19b6a3474316c7ef0a867861fd731b224',
          tracked_tree_digest: demoSha256Hex(`repomap:${req.workspace_scope_id}`),
          static_segment: {
            kind: 'static_l1',
            content: staticLines.join('\n'),
            estimated_tokens: 420,
            file_count: 12,
          },
          dynamic_segment: {
            kind: 'dynamic_l3',
            content: dynamicLines.join('\n'),
            estimated_tokens: 185,
            file_count: Math.max(1, mentioned.length),
          },
          total_estimated_tokens: 605,
          used_warm_lsp: usedWarmLsp,
          generated_at_ms: ts,
        }
        return { op: 'repo_map_snapshot', snapshot }
      }

      case 'get_verify_pulse': {
        if (this.verifyPulses.has(req.session_id)) {
          return { op: 'verify_pulse', envelope: this.verifyPulses.get(req.session_id) ?? null }
        }
        const fp = demoSha256Hex(`verify-pulse:${req.session_id}:http500`)
        const envelope: VerifyPulseEnvelope = {
          session_id: req.session_id,
          workspace_scope_id: null,
          workspace_edit_gen: 3,
          trust: 'untrusted_web_content',
          cards: [
            {
              trust: 'untrusted_web_content',
              primary: {
                layer: 'server',
                at_ms: ts - 120,
                path: 'src/api/checkout.ts',
                code_or_status: 'HTTP 500',
                message: 'Unhandled null invoice total in POST /api/checkout',
                fingerprint: fp,
              },
              correlated_browser_symptoms: [
                {
                  layer: 'browser',
                  at_ms: ts - 80,
                  path: '/api/checkout',
                  code_or_status: '500',
                  message: 'Fetch failed with status 500 on /api/checkout',
                  fingerprint: demoSha256Hex(`browser-500:${req.session_id}`),
                },
              ],
            },
          ],
          circuit_breaker: { kind: 'armed' },
          rendered_l3_bytes: 512,
          updated_at_ms: ts,
        }
        return { op: 'verify_pulse', envelope }
      }

      case 'get_shadow_precompact_status': {
        const seeded = this.shadowStatuses.get(req.session_id)
        if (seeded) {
          const filtered = req.bot_id ? seeded.filter((s) => s.bot_id === req.bot_id) : seeded
          return { op: 'shadow_precompact_status', session_id: req.session_id, statuses: filtered }
        }
        const defaultStatus: ShadowPrecompactStatus = {
          session_id: req.session_id,
          bot_id: req.bot_id ?? 'bot-architect',
          profile: 'anthropic1h',
          phase: 'ready',
          trigger_at_ms: ts - 15_000,
          cache_expires_at_ms: ts + 360_000,
          source_through_seq: 18,
          workspace_generation: 2,
          capsule_sha256: demoSha256Hex(`shadow-capsule:${req.session_id}`),
          updated_at_ms: ts,
        }
        return {
          op: 'shadow_precompact_status',
          session_id: req.session_id,
          statuses: [defaultStatus],
        }
      }

      default:
        return null
    }
  }
}
