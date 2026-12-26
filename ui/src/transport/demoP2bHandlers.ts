// ADE-CORE-P2 Wave P2-B offline stateful DemoTransport controller:
// - Pure-CDP element picking (`#1..#8`), CSS live tweak preview & revert ledger, visual annotation bundle
// - Worktree pre-warm pool (`2..=3` slots), hardened SafeClone URL validation & progress stream
// - Multi-repo `WorkspaceSet` (`primary + linked <= 8`), zero-body `UnifiedThreads`, zero-jargon 6-domain `Doctor`
import {
  MAX_LINKED_WORKSPACE_ROOTS,
  MAX_MULTI_SELECTED_ELEMENTS,
  MAX_UNIFIED_THREADS_LIMIT,
  MAX_WORKTREE_POOL_SLOTS,
  MIN_WORKTREE_POOL_SLOTS,
  type CanonicalSessionSnapshot,
  type CommandRequest,
  type CommandResponse,
  type CssDiffEntry,
  type CssDiffPatch,
  type DoctorCheckItem,
  type DoctorReport,
  type PickedElement,
  type ProtocolError,
  type QueryRequest,
  type QueryResponse,
  type SafeU64,
  type SessionId,
  type StreamPayload,
  type StreamTopic,
  type ThreadStatusFacet,
  type UnifiedThreadRow,
  type UuidV7,
  type WorkspaceScope,
  type WorkspaceScopeId,
  type WorkspaceSetView,
  type WorktreePoolSlotView,
} from '@hexagon/protocol-ts'
import { isSafeCssProperty, isSafeCssValue } from '@/stores/visualOverlaySlice'
import {
  generateCanonicalUuidV7,
  isAllowlistedDoctorFix,
  validateSafeCloneUrl,
  validateWorkspaceAlias,
} from '@/stores/workspaceWorkbenchSlice'
import { ProtocolErrorException } from './client'
import { demoSha256Hex } from './demoW3Seed'

export interface DemoP2bHostContext {
  nowMs: () => number
  nextStreamSeq: () => SafeU64
  listSessions: () => CanonicalSessionSnapshot[]
  listWorkspaces: () => WorkspaceScope[]
  registerClonedWorkspace: (ws: WorkspaceScope) => void
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => SafeU64
}

function protoErr(code: ProtocolError['code'], message: string): ProtocolErrorException {
  return new ProtocolErrorException({
    code,
    message,
    retryable: false,
    recovery_action: { kind: 'none' },
  })
}

const DEFAULT_CSS_BEFORE: Record<string, string> = {
  color: 'rgb(32, 34, 38)',
  'background-color': 'rgb(255, 255, 255)',
  'border-color': 'rgb(220, 224, 232)',
  'font-size': '14px',
  'font-weight': '500',
  'line-height': '1.5',
  width: '220px',
  height: '38px',
  display: 'inline-flex',
  opacity: '1',
  padding: '8px 14px',
  margin: '0px',
  gap: '8px',
  'border-radius': '8px',
}

export class DemoP2bController {
  private readonly ctx: DemoP2bHostContext
  private cssLedgerBySession = new Map<SessionId, { epoch: SafeU64; entries: CssDiffEntry[] }>()
  private poolByScope = new Map<WorkspaceScopeId, WorktreePoolSlotView[]>()
  private workspaceSets = new Map<UuidV7, WorkspaceSetView>()
  private customDoctorReport: DoctorReport | null = null
  private fixedIds = new Set<string>()
  private pickSeq = 0

  constructor(ctx: DemoP2bHostContext) {
    this.ctx = ctx
    this.reset()
  }

  reset(): void {
    this.cssLedgerBySession.clear()
    this.poolByScope.clear()
    this.workspaceSets.clear()
    this.customDoctorReport = null
    this.fixedIds.clear()
    this.pickSeq = 0
  }

  seedDoctorReport(report: DoctorReport | null): void {
    this.customDoctorReport = report
  }

  private buildDefaultDoctorReport(ts: number): DoctorReport {
    const diagFixed = this.fixedIds.has('prune_diag_cache')
    const poolFixed = this.fixedIds.has('reinit_worktree_pool_slot')
    const checks: DoctorCheckItem[] = [
      {
        check_id: 'runtime-sandbox',
        domain: 'runtime_and_sandbox',
        severity: 'ok',
        plain_cause_i18n_key: 'p2b.doctorCause.runtimeOk',
        impact_i18n_key: 'p2b.doctorImpact.none',
        suggested_fix_id: null,
        detail_redacted: 'Isolated workspace execution active',
      },
      {
        check_id: 'git-ssh-auth',
        domain: 'git_ssh_auth',
        severity: 'ok',
        plain_cause_i18n_key: 'p2b.doctorCause.gitOk',
        impact_i18n_key: 'p2b.doctorImpact.none',
        suggested_fix_id: null,
        detail_redacted: 'Git toolchain ready',
      },
      {
        check_id: 'cli-acp-engines',
        domain: 'cli_acp_engines',
        severity: 'warning',
        plain_cause_i18n_key: 'p2b.doctorCause.cliProbeStale',
        impact_i18n_key: 'p2b.doctorImpact.cliProbeStale',
        suggested_fix_id: 'refresh_probe_cache',
        detail_redacted: 'Cached engine snapshot can be refreshed',
      },
      {
        check_id: 'keychain-secrets',
        domain: 'keychain_and_secrets',
        severity: 'ok',
        plain_cause_i18n_key: 'p2b.doctorCause.keychainOk',
        impact_i18n_key: 'p2b.doctorImpact.none',
        suggested_fix_id: 'open_keychain_access_guide',
        detail_redacted: 'System credential vault available',
      },
      {
        check_id: 'disk-build-cache',
        domain: 'disk_and_build_cache',
        severity: diagFixed ? 'ok' : 'warning',
        plain_cause_i18n_key: diagFixed ? 'p2b.doctorCause.diskOk' : 'p2b.doctorCause.diskWarn',
        impact_i18n_key: diagFixed ? 'p2b.doctorImpact.none' : 'p2b.doctorImpact.diskWarn',
        suggested_fix_id: diagFixed ? null : 'prune_diag_cache',
        detail_redacted: diagFixed ? 'Cache cleaned' : 'Old diagnostic caches occupy disk space',
      },
      {
        check_id: 'network-connectivity',
        domain: 'network_connectivity',
        severity: poolFixed ? 'ok' : 'ok',
        plain_cause_i18n_key: 'p2b.doctorCause.networkOk',
        impact_i18n_key: 'p2b.doctorImpact.none',
        suggested_fix_id: null,
        detail_redacted: 'Direct TLS endpoints reachable',
      },
    ]
    return {
      checks,
      ai_guidance_markdown: null,
      generated_at_ms: ts,
    }
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    const ts = this.ctx.nowMs()
    switch (req.op) {
      case 'get_worktree_pool_status': {
        const existing = this.poolByScope.get(req.workspace_scope_id) ?? [
          {
            slot_id: `slot-${req.workspace_scope_id}-1`,
            workspace_scope_id: req.workspace_scope_id,
            state: 'standby_warm',
            leased_worktree_id: null,
            cow_seeded: true,
            updated_at_ms: ts,
          },
          {
            slot_id: `slot-${req.workspace_scope_id}-2`,
            workspace_scope_id: req.workspace_scope_id,
            state: 'standby_warm',
            leased_worktree_id: null,
            cow_seeded: true,
            updated_at_ms: ts,
          },
        ]
        this.poolByScope.set(req.workspace_scope_id, existing)
        return {
          op: 'worktree_pool_status',
          workspace_scope_id: req.workspace_scope_id,
          slots: existing.map((s) => ({ ...s })),
          low_disk_paused: false,
        }
      }

      case 'list_workspace_sets': {
        return {
          op: 'workspace_set_list',
          sets: [...this.workspaceSets.values()].map((set) => ({
            ...set,
            linked_roots: (set.linked_roots ?? []).map((r) => ({ ...r })),
          })),
        }
      }

      case 'list_unified_threads': {
        const snapshots = this.ctx.listSessions()
        const rows: UnifiedThreadRow[] = snapshots.map((snap, idx) => {
          const sum = snap.summary
          const ws = sum.workspace
          const scopeId = ws.kind !== 'unbound' ? ws.scope_id : null
          const wsLabel =
            ws.kind === 'git_repo' || ws.kind === 'directory' ? ws.display_name : ''
          const branch = ws.kind === 'git_repo' ? (ws.branch ?? null) : null
          const facet: ThreadStatusFacet = sum.is_running
            ? 'running'
            : sum.has_needs_you
              ? 'needs_you'
              : idx === 1
                ? 'verify_alert'
                : 'idle'
          return {
            session_id: sum.session_id,
            title: sum.title,
            workspace_scope_id: scopeId,
            workspace_label: wsLabel,
            worktree_branch: branch,
            backend_id: idx % 2 === 0 ? 'claude-code' : 'codex-acp',
            status_facet: facet,
            has_needs_you: Boolean(sum.has_needs_you),
            has_verify_alert: facet === 'verify_alert',
            active_epoch_no: 1,
            updated_at_ms: sum.updated_at_ms,
          }
        })
        const filtered = rows.filter((row) => {
          if (req.status_facet && row.status_facet !== req.status_facet) return false
          if (req.workspace_scope_id && row.workspace_scope_id !== req.workspace_scope_id) {
            return false
          }
          if (req.backend_id && row.backend_id !== req.backend_id) return false
          return true
        })
        const limit = Math.min(req.limit ?? MAX_UNIFIED_THREADS_LIMIT, MAX_UNIFIED_THREADS_LIMIT)
        const start = req.cursor ? Number(req.cursor) || 0 : 0
        const page = filtered.slice(start, start + limit)
        const hasMore = start + limit < filtered.length
        return {
          op: 'unified_thread_list',
          rows: page,
          next_cursor: hasMore ? String(start + limit) : null,
          has_more: hasMore,
        }
      }

      case 'run_doctor_checks': {
        const base = this.customDoctorReport ?? this.buildDefaultDoctorReport(ts)
        return {
          op: 'doctor_report',
          report: {
            ...base,
            ai_guidance_markdown: req.include_ai_guidance
              ? 'All checks analyzed from redacted summary. Use the allowlisted action buttons above to resolve warnings.'
              : (base.ai_guidance_markdown ?? null),
          },
        }
      }

      default:
        return null
    }
  }

  handleCommand(req: CommandRequest, ts: number): CommandResponse | null {
    switch (req.op) {
      case 'pick_browser_element': {
        this.pickSeq += 1
        const idx = this.pickSeq
        const element: PickedElement = {
          trust: 'untrusted_web_content',
          frame_id: req.frame_id,
          document_epoch: req.frame_id.document_epoch,
          css_selector: `button[data-demo-pick="${idx}"]`,
          fallback_locator: `role=button[name="Action ${idx}"]`,
          source_hint: `src/components/CheckoutPanel.tsx:${20 + idx * 4}`,
          tag: 'button',
          bbox: {
            x: Math.max(0, Math.round(req.point.x ?? 0) - 40),
            y: Math.max(0, Math.round(req.point.y ?? 0) - 18),
            width: 140,
            height: 36,
          },
          attributes: [{ name: 'class', value: 'btn-primary' }],
          computed_styles: [
            { name: 'background-color', value: 'rgb(59, 130, 246)' },
            { name: 'border-radius', value: '8px' },
          ],
          style_sheet_id: 'sheet-demo-1',
          requires_human_confirmation: true,
        }
        return {
          op: 'browser_element_picked',
          session_id: req.session_id,
          element,
        }
      }

      case 'preview_browser_css_edits': {
        for (const edit of req.edits) {
          if (
            edit.ref_index < 1 ||
            edit.ref_index > MAX_MULTI_SELECTED_ELEMENTS ||
            !isSafeCssProperty(edit.property) ||
            !isSafeCssValue(edit.value)
          ) {
            throw protoErr('validation_failed', `Invalid CSS edit for ${edit.property}`)
          }
        }
        const existing = this.cssLedgerBySession.get(req.session_id)
        const baseEntries =
          existing && existing.epoch === req.expected_document_epoch ? [...existing.entries] : []
        for (const edit of req.edits) {
          const foundIdx = baseEntries.findIndex(
            (e) => e.ref_index === edit.ref_index && e.property === edit.property,
          )
          if (foundIdx >= 0) {
            baseEntries[foundIdx] = { ...baseEntries[foundIdx], after: edit.value }
          } else {
            baseEntries.push({
              ref_index: edit.ref_index,
              selector: edit.selector,
              source_hint: `src/styles/app.css:${12 + edit.ref_index}`,
              property: edit.property,
              before: DEFAULT_CSS_BEFORE[edit.property] ?? 'auto',
              after: edit.value,
            })
          }
        }
        this.cssLedgerBySession.set(req.session_id, {
          epoch: req.expected_document_epoch,
          entries: baseEntries,
        })
        const patch: CssDiffPatch = {
          trust: 'untrusted_web_content',
          document_epoch: req.expected_document_epoch,
          entries: baseEntries.map((e) => ({ ...e })),
          inline_style_fallback: false,
          requires_human_confirmation: true,
        }
        return {
          op: 'browser_css_edits_previewed',
          session_id: req.session_id,
          patch,
        }
      }

      case 'revert_browser_css_edits': {
        const existing = this.cssLedgerBySession.get(req.session_id)
        if (existing && existing.epoch === req.expected_document_epoch) {
          if (req.target.kind === 'all') {
            this.cssLedgerBySession.delete(req.session_id)
          } else {
            const target = req.target
            const remaining = existing.entries.filter((entry) => {
              if (target.kind === 'element') return entry.ref_index !== target.ref_index
              return !(entry.ref_index === target.ref_index && entry.property === target.property)
            })
            this.cssLedgerBySession.set(req.session_id, {
              epoch: req.expected_document_epoch,
              entries: remaining,
            })
          }
        }
        return {
          op: 'browser_css_edits_reverted',
          session_id: req.session_id,
          document_epoch: req.expected_document_epoch,
        }
      }

      case 'submit_visual_annotation_bundle': {
        if (
          !req.human_confirmed ||
          req.bundle.requires_human_confirmation !== true ||
          req.bundle.trust !== 'untrusted_web_content'
        ) {
          throw protoErr(
            'permission_denied_by_user',
            'Human confirmation and untrusted_web_content trust boundary are required',
          )
        }
        const count = req.bundle.elements?.length ?? 0
        if (count < 1 || count > MAX_MULTI_SELECTED_ELEMENTS) {
          throw protoErr('validation_failed', 'Visual annotation bundle requires 1..=8 elements')
        }
        return {
          op: 'visual_annotation_bundle_accepted',
          session_id: req.session_id,
          document_epoch: req.bundle.document_epoch,
          element_count: count,
        }
      }

      case 'warm_worktree_pool': {
        const count = Math.max(
          MIN_WORKTREE_POOL_SLOTS,
          Math.min(MAX_WORKTREE_POOL_SLOTS, req.target_slots ?? MIN_WORKTREE_POOL_SLOTS),
        )
        const slots: WorktreePoolSlotView[] = Array.from({ length: count }, (_, idx) => ({
          slot_id: `slot-${req.workspace_scope_id}-${idx + 1}`,
          workspace_scope_id: req.workspace_scope_id,
          state: 'standby_warm',
          leased_worktree_id: null,
          cow_seeded: true,
          updated_at_ms: ts,
        }))
        this.poolByScope.set(req.workspace_scope_id, slots)
        return {
          op: 'worktree_pool_warmed',
          workspace_scope_id: req.workspace_scope_id,
          slots: slots.map((s) => ({ ...s })),
          low_disk_paused: false,
        }
      }

      case 'release_worktree_pool_slot': {
        const slots = this.poolByScope.get(req.workspace_scope_id) ?? []
        const updated = slots.map((s) =>
          s.leased_worktree_id === req.worktree_id
            ? { ...s, state: 'standby_warm' as const, leased_worktree_id: null, updated_at_ms: ts }
            : s,
        )
        this.poolByScope.set(req.workspace_scope_id, updated)
        return {
          op: 'worktree_pool_slot_released',
          workspace_scope_id: req.workspace_scope_id,
          worktree_id: req.worktree_id,
          reused: true,
        }
      }

      case 'clone_repository': {
        const check = validateSafeCloneUrl(req.repository_url)
        if (!check.ok) {
          throw protoErr('validation_failed', `Blocked unsafe clone URL: ${check.code}`)
        }
        if (
          !req.target_dir_name.trim() ||
          req.target_dir_name.startsWith('.') ||
          req.target_dir_name.includes('/') ||
          req.target_dir_name.includes('..')
        ) {
          throw protoErr('validation_failed', 'Invalid target directory name')
        }
        const scopeId = `ws-clone-${req.target_dir_name.toLowerCase().replace(/[^a-z0-9_-]/g, '-')}`
        const clonedScope: WorkspaceScope = {
          kind: 'git_repo',
          scope_id: scopeId,
          common_dir_hash: demoSha256Hex(`clone:${req.repository_url}:${req.target_dir_name}`),
          display_name: req.target_dir_name,
          branch: 'main',
          dirty_count: 0,
        }
        this.ctx.registerClonedWorkspace(clonedScope)
        const seq = this.ctx.nextStreamSeq()
        this.ctx.emit(
          (topic) => topic.kind === 'session_timeline',
          {
            channel: 'session_delta',
            delta: {
              kind: 'clone_progress',
              session_id: this.ctx.listSessions()[0]?.summary.session_id ?? 'sess-demo',
              event: {
                clone_id: req.clone_id,
                stage: 'completed',
                percent: 100,
                message: `Cloned ${req.target_dir_name} safely`,
                workspace: clonedScope,
                updated_at_ms: ts,
              },
              seq,
            },
          },
        )
        return {
          op: 'repository_clone_started',
          clone_id: req.clone_id,
          accepted_at_ms: ts,
        }
      }

      case 'upsert_workspace_set': {
        const linked = req.linked_roots ?? []
        if (linked.length > MAX_LINKED_WORKSPACE_ROOTS) {
          throw protoErr('validation_failed', `Linked roots exceed max ${MAX_LINKED_WORKSPACE_ROOTS}`)
        }
        const aliases = new Set<string>()
        const scopes = new Set<string>([req.primary_scope_id])
        for (const r of linked) {
          if (!validateWorkspaceAlias(r.alias) || aliases.has(r.alias)) {
            throw protoErr('validation_failed', `Invalid or duplicate workspace alias: ${r.alias}`)
          }
          if (scopes.has(r.workspace_scope_id)) {
            throw protoErr('validation_failed', `Duplicate workspace scope: ${r.workspace_scope_id}`)
          }
          aliases.add(r.alias)
          scopes.add(r.workspace_scope_id)
        }
        const setId = req.set_id ?? generateCanonicalUuidV7()
        const existing = this.workspaceSets.get(setId)
        const saved: WorkspaceSetView = {
          set_id: setId,
          display_name: req.display_name.trim(),
          primary_scope_id: req.primary_scope_id,
          linked_roots: linked.map((r) => ({ ...r })),
          created_at_ms: existing?.created_at_ms ?? ts,
          updated_at_ms: ts,
        }
        this.workspaceSets.set(setId, saved)
        return { op: 'workspace_set_saved', set: saved }
      }

      case 'delete_workspace_set': {
        if (!this.workspaceSets.has(req.set_id)) {
          throw protoErr('not_found', `WorkspaceSet not found: ${req.set_id}`)
        }
        this.workspaceSets.delete(req.set_id)
        return { op: 'workspace_set_deleted', set_id: req.set_id }
      }

      case 'apply_doctor_fix': {
        if (!isAllowlistedDoctorFix(req.fix_id)) {
          throw protoErr('validation_failed', `Doctor fix not allowlisted: ${String(req.fix_id)}`)
        }
        this.fixedIds.add(req.fix_id)
        return {
          op: 'doctor_fix_applied',
          fix_id: req.fix_id,
          applied: true,
          summary: `Completed allowlisted action: ${req.fix_id}`,
        }
      }

      default:
        return null
    }
  }
}
