// Wave 3.4A DemoTransport handlers for storage, audit log, keyless backup, ecosystem import,
// custom slash commands, quota refresh, notices, and directory editor/terminal invokes (<= 400L).
import type {
  AppSettings,
  AuditEventCategory,
  AuditLogEntry,
  Bot,
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  ConfigBackupExport,
  ConfigImportPreview,
  EcosystemImportItem,
  Group,
  McpServerSummary,
  QueryRequest,
  QueryResponse,
  QuotaWindow,
  ServiceView,
  SessionId,
  SkillManifestSummary,
  SlashCommandEntry,
  StorageBucketUsage,
  StorageCleanupTarget,
  StorageSummary,
  StreamPayload,
  StreamTopic,
  UpgradeStatusSnapshot,
} from '@hexagon/protocol-ts'
import {
  ProtocolErrorException,
  type ApplyAppUpdateRestartArgs,
  type ApplyAppUpdateRestartOutcome,
  type DesktopFileActionArgs,
  type RestartDaemonResult,
  type ThirdPartyNotices,
} from '../client'
import { demoSha256Hex } from '../demoW3Seed'
import {
  buildDemoArchivedSession,
  buildDemoThirdPartyNotices,
  buildInitialAuditLog,
  buildInitialBuckets,
  buildInitialEcosystemItems,
  buildInitialSlashCommands,
} from './w34aSeed'
import { W34aUpgradeSim } from './w34aUpgradeSim'

export interface W34aDemoHost {
  nowMs: () => number
  nextId: (prefix: string) => string
  emit: (predicate: (topic: StreamTopic) => boolean, payload: StreamPayload) => void
  sessions?: Map<SessionId, CanonicalSessionSnapshot>
  bots: Bot[]
  groups: Group[]
  services: ServiceView[]
  mcpServers: McpServerSummary[]
  skillManifests: SkillManifestSummary[]
  getAppSettings: () => AppSettings
  getQuotaWindows?: () => QuotaWindow[]
  getUpgradeStatus?: () => UpgradeStatusSnapshot
  setUpgradeStatus?: (status: UpgradeStatusSnapshot) => void
  bumpDaemonEpoch?: () => number
}

const SECRET_SENTINEL_RE = /\b(sk-[a-zA-Z0-9_-]{12,}|ghp_[a-zA-Z0-9]{16,}|AIza[0-9A-Za-z_-]{20,})\b/

export class DemoW34aController {
  readonly upgrade: W34aUpgradeSim
  lastEditorAction: DesktopFileActionArgs | null = null
  lastTerminalAction: DesktopFileActionArgs | null = null
  noticesReadCount = 0

  private readonly host: W34aDemoHost
  private buckets: StorageBucketUsage[] = buildInitialBuckets()
  private daemonRssBytes = 28_311_552
  private auditEntries: AuditLogEntry[]
  private ecosystemItems: EcosystemImportItem[] = buildInitialEcosystemItems()
  private slashCommands: SlashCommandEntry[] = buildInitialSlashCommands()

  constructor(host: W34aDemoHost) {
    this.host = host
    this.auditEntries = buildInitialAuditLog(host.nowMs())
    if (host.sessions && !host.sessions.has('sess-demo-archived-1')) {
      const boundSnap = [...host.sessions.values()].find((s) => s.summary.workspace.kind !== 'unbound')
      const seededWorkspace = boundSnap?.summary.workspace ?? { kind: 'unbound' as const }
      const archivedSnap = buildDemoArchivedSession(
        host.nowMs(),
        seededWorkspace,
        host.bots[0]?.bot_id ?? 'bot-architect',
      )
      host.sessions.set(archivedSnap.summary.session_id, archivedSnap)
    }
    this.upgrade = new W34aUpgradeSim({
      nowMs: host.nowMs,
      emit: host.emit,
      getUpgradeStatus: host.getUpgradeStatus,
      setUpgradeStatus: host.setUpgradeStatus,
      bumpDaemonEpoch: host.bumpDaemonEpoch,
      onAuditEvent: (title, detail, outcome) => this.pushAudit('app_upgrade', 'info', title, detail, outcome),
    })
  }

  dispose(): void {
    this.upgrade.dispose()
  }

  private pushAudit(
    category: AuditEventCategory,
    severity: AuditLogEntry['severity'],
    title: string,
    detail: string,
    outcome: string,
  ): void {
    this.auditEntries.unshift({
      entry_id: this.host.nextId('aud'),
      category,
      severity,
      session_id: null,
      title,
      detail,
      outcome,
      created_at_ms: this.host.nowMs(),
    })
  }

  private buildStorageSummary(): StorageSummary {
    const totalBytes = this.buckets.reduce((sum, b) => sum + b.bytes, 0)
    const reclaimableBytes = this.buckets.reduce((sum, b) => sum + b.reclaimable_bytes, 0)
    return {
      total_bytes: totalBytes,
      reclaimable_bytes: reclaimableBytes,
      daemon_rss_bytes: this.daemonRssBytes,
      buckets: this.buckets.map((b) => ({ ...b })),
      collected_at_ms: this.host.nowMs(),
    }
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    const upg = this.upgrade.handleQuery(req)
    if (upg) return upg

    switch (req.op) {
      case 'refresh_quota_windows': {
        const all = this.host.getQuotaWindows?.() ?? []
        const filtered = req.backend_id
          ? all.filter((w) => w.backend_id === req.backend_id)
          : all
        return {
          op: 'quota_windows',
          backend_id: req.backend_id ?? null,
          windows: filtered.map((w) => ({ ...w, observed_at_ms: this.host.nowMs() })),
          observed_at_ms: this.host.nowMs(),
        }
      }

      case 'get_storage_summary':
        return { op: 'storage_summary', summary: this.buildStorageSummary() }

      case 'query_audit_log': {
        const limit = Math.max(1, Math.min(100, req.limit || 25))
        const search = req.filter?.search?.trim().toLowerCase() ?? ''
        const category = req.filter?.category ?? null
        const sessionId = req.filter?.session_id ?? null
        const beforeMs = req.before_ms ?? null

        const matching = this.auditEntries.filter((entry) => {
          if (category && entry.category !== category) return false
          if (sessionId && entry.session_id !== sessionId) return false
          if (beforeMs != null && entry.created_at_ms >= beforeMs) return false
          if (
            search &&
            !entry.title.toLowerCase().includes(search) &&
            !entry.detail.toLowerCase().includes(search) &&
            !entry.outcome.toLowerCase().includes(search)
          ) {
            return false
          }
          return true
        })

        const page = matching.slice(0, limit).map((e) => ({ ...e }))
        const hasMore = matching.length > limit
        const nextBeforeMs = hasMore && page.length > 0 ? page[page.length - 1].created_at_ms : null
        return { op: 'audit_log_page', entries: page, next_before_ms: nextBeforeMs, has_more: hasMore }
      }

      case 'export_config_backup': {
        const payloadObj = {
          schema_version: 1,
          settings: this.host.getAppSettings(),
          bots: this.host.bots.map((b) => ({ bot_id: b.bot_id, display_name: b.display_name })),
          groups: this.host.groups.map((g) => ({ group_id: g.group_id, display_name: g.display_name })),
          services: this.host.services.map((s) => ({
            service_id: s.id,
            display_name: s.name,
            endpoint_display: s.endpoint_display,
          })),
        }
        const payloadJson = JSON.stringify(payloadObj, null, 2)
        const backup: ConfigBackupExport = {
          schema_version: 1,
          exported_at_ms: this.host.nowMs(),
          checksum_sha256: demoSha256Hex(payloadJson),
          redacted: true,
          secret_fields_omitted: true,
          payload_json: payloadJson,
        }
        return { op: 'config_backup_exported', backup }
      }

      case 'preview_config_backup_import': {
        if (SECRET_SENTINEL_RE.test(req.payload_json)) {
          throw new ProtocolErrorException({
            code: 'policy_hard_refusal',
            message: 'Backup payload contains suspected plaintext secret material and was rejected',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        let parsed: Record<string, unknown> | null = null
        try {
          parsed = JSON.parse(req.payload_json) as Record<string, unknown>
        } catch {
          return {
            op: 'config_backup_preview',
            preview: {
              valid: false,
              settings_changes: 0,
              bots_added: 0,
              groups_added: 0,
              chains_added: 0,
              services_added: 0,
              requires_host_approval: false,
              warnings: ['Invalid JSON backup format'],
            },
          }
        }
        const botsAdded = Array.isArray(parsed?.bots) ? parsed.bots.length : 0
        const groupsAdded = Array.isArray(parsed?.groups) ? parsed.groups.length : 0
        const servicesAdded = Array.isArray(parsed?.services) ? parsed.services.length : 0
        const settingsChanges = parsed?.settings && typeof parsed.settings === 'object' ? 2 : 0
        const requiresApproval = req.mode === 'replace_settings' || settingsChanges > 0
        const preview: ConfigImportPreview = {
          valid: true,
          settings_changes: settingsChanges,
          bots_added: botsAdded,
          groups_added: groupsAdded,
          chains_added: 0,
          services_added: servicesAdded,
          requires_host_approval: requiresApproval,
          warnings:
            req.mode === 'replace_settings'
              ? ['Replace mode overwrites global preferences; Keychain credentials remain untouched.']
              : [],
        }
        return { op: 'config_backup_preview', preview }
      }

      case 'scan_ecosystem_configs':
        return {
          op: 'ecosystem_scan_result',
          items: this.ecosystemItems.map((i) => ({
            ...i,
            redacted_secret_keys: [...(i.redacted_secret_keys ?? [])],
          })),
          ai_conflict_hint:
            'AGENTS.md in Codex overlaps with existing workspace rules; keep Merge mode to preserve Hexagon guardrails.',
          scanned_at_ms: this.host.nowMs(),
        }

      case 'list_slash_commands':
        return {
          op: 'slash_command_catalog',
          commands: this.slashCommands.map((c) => ({ ...c })),
        }

      default:
        return null
    }
  }

  handleCommand(req: CommandRequest): CommandResponse | null {
    const upg = this.upgrade.handleCommand(req)
    if (upg) return upg

    switch (req.op) {
      case 'clean_storage': {
        const targetToKind: Partial<Record<StorageCleanupTarget, StorageBucketUsage['kind']>> = {
          spool_cache: 'spool',
          old_snapshots: 'snapshots',
          debug_logs: 'debug_logs',
          orphan_assets: 'assets',
          stale_checkpoints: 'checkpoints',
        }
        let freedBytes = 0
        let removedFiles = 0
        for (const target of req.targets) {
          const kind = targetToKind[target]
          if (!kind) continue
          const bucket = this.buckets.find((b) => b.kind === kind)
          if (!bucket || bucket.reclaimable_bytes <= 0) continue
          freedBytes += bucket.reclaimable_bytes
          const filesFreed = Math.max(1, Math.floor(bucket.file_count / 2))
          removedFiles += filesFreed
          bucket.bytes = Math.max(0, bucket.bytes - bucket.reclaimable_bytes)
          bucket.reclaimable_bytes = 0
          bucket.file_count = Math.max(0, bucket.file_count - filesFreed)
        }
        if (freedBytes > 0) {
          this.pushAudit(
            'storage_cleanup',
            'info',
            'Safe storage cache cleaned',
            `Freed ${freedBytes} bytes across ${req.targets.length} target(s); core database untouched.`,
            'cleaned',
          )
        }
        return {
          op: 'storage_cleaned',
          freed_bytes: freedBytes,
          removed_files: removedFiles,
          summary: this.buildStorageSummary(),
        }
      }

      case 'apply_config_backup_import': {
        if (SECRET_SENTINEL_RE.test(req.payload_json)) {
          throw new ProtocolErrorException({
            code: 'policy_hard_refusal',
            message: 'Refused backup import containing plaintext secret material',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const parsed = JSON.parse(req.payload_json) as Record<string, unknown>
        const botsImported = Array.isArray(parsed.bots) ? parsed.bots.length : 0
        const groupsImported = Array.isArray(parsed.groups) ? parsed.groups.length : 0
        const servicesImported = Array.isArray(parsed.services) ? parsed.services.length : 0
        this.pushAudit(
          'config_import',
          'medium',
          'Keyless configuration backup imported',
          `Applied mode=${req.mode}; bots=${botsImported}, groups=${groupsImported}, services=${servicesImported}.`,
          'imported',
        )
        return {
          op: 'config_backup_imported',
          applied_settings: Boolean(parsed.settings),
          bots_imported: botsImported,
          groups_imported: groupsImported,
          services_imported: servicesImported,
        }
      }

      case 'apply_ecosystem_import': {
        let importedCount = 0
        let skippedCount = 0
        const pendingBindings: string[] = []
        const selectedSet = new Set(req.selected_item_ids)
        for (const item of this.ecosystemItems) {
          if (!selectedSet.has(item.item_id)) continue
          if (item.diff_status === 'already_exists' || (item.diff_status === 'conflict' && !req.overwrite_conflicts)) {
            skippedCount += 1
            continue
          }
          importedCount += 1
          item.diff_status = 'already_exists'
          for (const key of item.redacted_secret_keys ?? []) {
            pendingBindings.push(`${item.name}:${key}`)
          }
        }
        this.pushAudit(
          'ecosystem_import',
          'medium',
          'Imported external ecosystem configuration',
          `Imported ${importedCount} item(s), skipped ${skippedCount}; secrets redacted as Keychain placeholders.`,
          'imported',
        )
        return {
          op: 'ecosystem_imported',
          imported_count: importedCount,
          skipped_count: skippedCount,
          pending_keychain_bindings: pendingBindings,
        }
      }

      case 'expand_slash_command': {
        const normalized = req.command.startsWith('/') ? req.command : `/${req.command}`
        const entry = this.slashCommands.find((c) => c.command === normalized)
        if (!entry) {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: `Unknown slash command: ${normalized}`,
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        const rawArgs = (req.raw_arguments ?? '').trim()
        const expanded = rawArgs
          ? `[${entry.command}] ${entry.description}\n\nTarget arguments: ${rawArgs}`
          : `[${entry.command}] ${entry.description}`
        return {
          op: 'slash_command_expanded',
          expanded_prompt: expanded,
          command: entry.command,
          content_digest: entry.content_digest,
        }
      }

      default:
        return null
    }
  }

  openInEditor(args: DesktopFileActionArgs): void {
    this.lastEditorAction = { ...args }
  }

  openInTerminal(args: DesktopFileActionArgs): void {
    this.lastTerminalAction = { ...args }
  }

  restartDaemon(): RestartDaemonResult {
    return this.upgrade.restartDaemon()
  }

  applyAppUpdateRestart(args: ApplyAppUpdateRestartArgs): ApplyAppUpdateRestartOutcome {
    return this.upgrade.applyAppUpdateRestart(args)
  }

  readThirdPartyNotices(): ThirdPartyNotices {
    this.noticesReadCount += 1
    return buildDemoThirdPartyNotices()
  }
}
