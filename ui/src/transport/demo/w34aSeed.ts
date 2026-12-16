// Wave 3.4A DemoTransport deterministic seed datasets for storage, audit, ecosystem, slash commands, and notices.
import type {
  AuditLogEntry,
  BotId,
  CanonicalSessionSnapshot,
  EcosystemImportItem,
  SlashCommandEntry,
  StorageBucketUsage,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
import type { ThirdPartyNotices } from '../client'
import { demoSha256Hex } from '../demoW3Seed'

export function buildInitialBuckets(): StorageBucketUsage[] {
  return [
    { kind: 'database', bytes: 4_820_992, file_count: 3, reclaimable_bytes: 0 },
    { kind: 'spool', bytes: 28_672_000, file_count: 42, reclaimable_bytes: 28_672_000 },
    { kind: 'checkpoints', bytes: 9_437_184, file_count: 14, reclaimable_bytes: 6_291_456 },
    { kind: 'debug_logs', bytes: 12_582_912, file_count: 9, reclaimable_bytes: 12_582_912 },
    { kind: 'assets', bytes: 16_777_216, file_count: 18, reclaimable_bytes: 5_242_880 },
    { kind: 'snapshots', bytes: 14_680_064, file_count: 4, reclaimable_bytes: 9_437_184 },
  ]
}

export function buildInitialAuditLog(now: number): AuditLogEntry[] {
  return [
    {
      entry_id: 'aud-1',
      category: 'guardian_review',
      severity: 'medium',
      session_id: null,
      title: 'Guardian reviewed workspace shell command',
      detail: 'Allowed read-only git status inside bound workspace after policy check.',
      outcome: 'allow',
      created_at_ms: now - 120_000,
    },
    {
      entry_id: 'aud-2',
      category: 'tool_approval',
      severity: 'high',
      session_id: null,
      title: 'Human approved MCP tool invocation',
      detail: 'Host approval receipt verified for mcp-github pull request summary.',
      outcome: 'approved_once',
      created_at_ms: now - 480_000,
    },
    {
      entry_id: 'aud-3',
      category: 'recovery_decision',
      severity: 'medium',
      session_id: null,
      title: 'Recovery checkpoint reconciled after restart',
      detail: 'Operator confirmed safe resume for interrupted workspace inspection.',
      outcome: 'confirm_resume',
      created_at_ms: now - 1_800_000,
    },
    {
      entry_id: 'aud-4',
      category: 'security_settings',
      severity: 'info',
      session_id: null,
      title: 'Spend guardrails updated',
      detail: 'Daily warning threshold configured at $10.00 USD with loop breaker active.',
      outcome: 'applied',
      created_at_ms: now - 5_400_000,
    },
    {
      entry_id: 'aud-5',
      category: 'storage_cleanup',
      severity: 'info',
      session_id: null,
      title: 'Temporary spool cache cleaned',
      detail: 'Reclaimed 14.2 MB of stale cache files; core SQLite ledger untouched.',
      outcome: 'cleaned',
      created_at_ms: now - 9_600_000,
    },
    {
      entry_id: 'aud-6',
      category: 'app_upgrade',
      severity: 'info',
      session_id: null,
      title: 'Verified release manifest signature',
      detail: 'Ed25519 release signature verified against pinned release key.',
      outcome: 'verified',
      created_at_ms: now - 14_400_000,
    },
  ]
}

export function buildInitialEcosystemItems(): EcosystemImportItem[] {
  return [
    {
      item_id: 'eco-claude-mcp-linear',
      source: 'claude_code',
      kind: 'mcp_server',
      name: 'linear-mcp',
      diff_status: 'new',
      redacted_secret_keys: ['LINEAR_API_KEY'],
      summary: 'stdio npx @linear/mcp-server (1 secret redacted)',
    },
    {
      item_id: 'eco-claude-cmd-review',
      source: 'claude_code',
      kind: 'slash_command',
      name: '/review',
      diff_status: 'new',
      redacted_secret_keys: [],
      summary: 'Custom code review prompt template from .claude/commands/review.md',
    },
    {
      item_id: 'eco-codex-rule-rust',
      source: 'codex',
      kind: 'rule_file',
      name: 'AGENTS.md',
      diff_status: 'conflict',
      redacted_secret_keys: [],
      summary: 'Workspace agent instructions (conflicts with existing Hexagon project rules)',
    },
    {
      item_id: 'eco-cursor-mcp-github',
      source: 'cursor',
      kind: 'mcp_server',
      name: 'github',
      diff_status: 'already_exists',
      redacted_secret_keys: ['GITHUB_TOKEN'],
      summary: 'Already configured in Hexagon MCP multiplexer',
    },
    {
      item_id: 'eco-cursor-skill-refactor',
      source: 'cursor',
      kind: 'skill',
      name: 'clean-refactor',
      diff_status: 'new',
      redacted_secret_keys: [],
      summary: 'Declarative refactoring workflow skill',
    },
  ]
}

export function buildInitialSlashCommands(): SlashCommandEntry[] {
  return [
    {
      command: '/compact',
      source: 'builtin',
      description: 'Compact conversation context to free working window tokens',
      argument_hint: '[focus hint]',
      content_digest: demoSha256Hex('builtin:compact'),
      min_autonomy: 'l0',
    },
    {
      command: '/clear',
      source: 'builtin',
      description: 'Clear composer draft and reset prompt attachments',
      argument_hint: null,
      content_digest: demoSha256Hex('builtin:clear'),
      min_autonomy: 'l0',
    },
    {
      command: '/new',
      source: 'builtin',
      description: 'Start a fresh chat session with the active bot',
      argument_hint: '[title]',
      content_digest: demoSha256Hex('builtin:new'),
      min_autonomy: 'l0',
    },
    {
      command: '/model',
      source: 'builtin',
      description: 'Open model and engine selector for the current turn',
      argument_hint: null,
      content_digest: demoSha256Hex('builtin:model'),
      min_autonomy: 'l0',
    },
    {
      command: '/review',
      source: 'global_command',
      description: 'Review staged or branch changes for bugs, security risks, and test gaps',
      argument_hint: '[branch]',
      content_digest: demoSha256Hex('global:review'),
      min_autonomy: 'l1',
    },
    {
      command: '/release-notes',
      source: 'workspace_command',
      description: 'Draft concise user-facing release notes from recent commits',
      argument_hint: '[version]',
      content_digest: demoSha256Hex('workspace:release-notes'),
      min_autonomy: 'l1',
    },
    {
      command: '/test-plan',
      source: 'skill',
      description: 'Generate targeted regression test checklist for the active change',
      argument_hint: '[scope]',
      content_digest: demoSha256Hex('skill:test-plan'),
      min_autonomy: 'l1',
    },
  ]
}

export function buildDemoThirdPartyNotices(): ThirdPartyNotices {
  return {
    schema_version: 1,
    generated_from_lock_sha256: demoSha256Hex('demo-third-party-notices-v3.5'),
    source: 'demo_bundled',
    rust_crates: [
      { name: 'ring', version: '0.17.14', license: 'ISC AND MIT AND OpenSSL', repository: 'https://github.com/briansmith/ring' },
      { name: 'reqwest', version: '0.13.0', license: 'MIT OR Apache-2.0', repository: 'https://github.com/seanmonstar/reqwest' },
      { name: 'rusqlite', version: '0.32.1', license: 'MIT', repository: 'https://github.com/rusqlite/rusqlite' },
      { name: 'tauri', version: '2.5.0', license: 'Apache-2.0 OR MIT', repository: 'https://github.com/tauri-apps/tauri' },
      { name: 'tokio', version: '1.44.0', license: 'MIT', repository: 'https://github.com/tokio-rs/tokio' },
    ],
    npm_packages: [
      { name: 'react', version: '19.1.0', license: 'MIT', repository: 'https://github.com/facebook/react' },
      { name: 'zustand', version: '5.0.3', license: 'MIT', repository: 'https://github.com/pmndrs/zustand' },
      { name: 'i18next', version: '24.2.0', license: 'MIT', repository: 'https://github.com/i18next/i18next' },
      { name: 'lucide-react', version: '0.475.0', license: 'ISC', repository: 'https://github.com/lucide-icons/lucide' },
    ],
  }
}

export function buildDemoArchivedSession(
  nowMs: number,
  workspace: WorkspaceScope,
  botId: BotId = 'bot-architect',
): CanonicalSessionSnapshot {
  const archivedAt = nowMs - 86_400_000
  return {
    summary: {
      session_id: 'sess-demo-archived-1',
      host_id: { kind: 'local_host' },
      title: 'v3.3 Release Notes Draft',
      target: { kind: 'direct_bot', bot_id: botId },
      workspace,
      last_seq: 2,
      is_running: false,
      active_cua_state: null,
      created_at_ms: archivedAt - 7_200_000,
      updated_at_ms: archivedAt,
      pinned: false,
      archived: true,
      permission_mode: 'controlled_approval',
    },
    from_seq: 0,
    head_seq: 2,
    truncated: false,
    entries: [
      {
        seq: 1,
        session_id: 'sess-demo-archived-1',
        timestamp_ms: archivedAt - 7_100_000,
        kind: {
          kind: 'user_message',
          text: 'Draft concise release notes for v3.3 workspace governance updates.',
          mentions: [],
          attachments: [],
        },
      },
      {
        seq: 2,
        session_id: 'sess-demo-archived-1',
        timestamp_ms: archivedAt,
        kind: {
          kind: 'assistant_message',
          bot_id: botId,
          turn_id: 'turn-archived-1',
          attempt_epoch: 1,
          text: 'Drafted v3.3 release highlights covering workspace pinning, audit redaction, and safe storage cleanup.',
          backend_id: 'claude-code',
          model_id: 'claude-sonnet-4',
          tool_receipts: [],
        },
      },
    ],
    active_turns: [],
    active_cua: null,
  }
}
