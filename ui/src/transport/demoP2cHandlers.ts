// ADE-CORE-P2 Wave P2-C offline stateful DemoTransport controller:
// - URI-only external `SecretProviderRegistry` status (`keychain`, `one_password_cli`, `env_allowlist`)
// - Multi-account profiles CRUD + `PreviewAccountSwitch` + `SwitchSessionAccount`
// - `SaveSessionDraft` optimistic CAS (`base_revision` -> `SessionDraftConflict` on mismatch,
//   increment `revision` + stamp `writer_window_id` + emit `SessionDraftUpdated` on match)
import type {
  AccountProfileView,
  CommandRequest,
  CommandResponse,
  ProtocolError,
  QueryRequest,
  QueryResponse,
  SafeU64,
  SecretProviderStatusEntry,
  SessionDraft,
  SessionId,
  StreamPayload,
  StreamTopic,
} from '@hexagon/protocol-ts'
import { validateSecretRefUri } from '@/stores/accountsSecretsSlice'
import { ProtocolErrorException } from './client'
import { demoSha256Hex } from './demoW3Seed'

export interface DemoP2cHostContext {
  nowMs: () => number
  nextStreamSeq: () => SafeU64
  sessionDrafts: Map<SessionId, SessionDraft>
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

function seedAccountProfiles(ts: number): AccountProfileView[] {
  return [
    {
      account_id: 'acct-anthropic-primary',
      provider: 'anthropic',
      display_label: 'Anthropic Primary',
      secret_ref: {
        provider: 'keychain',
        uri: 'keychain://0194f000-0000-7000-8000-000000000001',
        redacted_label: 'keychain://…00000001',
      },
      cli_home_rel: 'accounts/anthropic-primary',
      priority: 1,
      enabled: true,
      health: { kind: 'healthy' },
      cooldown_until_ms: null,
      updated_at_ms: ts,
    },
    {
      account_id: 'acct-anthropic-backup',
      provider: 'anthropic',
      display_label: 'Anthropic Backup',
      secret_ref: {
        provider: 'one_password_cli',
        uri: 'op://Engineering/Anthropic/api-key',
        redacted_label: 'op://Engineering/Anthropic/***',
      },
      cli_home_rel: 'accounts/anthropic-backup',
      priority: 2,
      enabled: true,
      health: { kind: 'soft_warn', remaining_bps: 1800 },
      cooldown_until_ms: null,
      updated_at_ms: ts,
    },
  ]
}

function seedSecretProviders(ts: number): SecretProviderStatusEntry[] {
  return [
    {
      provider: 'keychain',
      available: true,
      active_lease_count: 1,
      lease_epoch: 2,
      last_zeroize_reason: 'screen_locked',
      last_zeroized_at_ms: ts - 60_000,
    },
    {
      provider: 'one_password_cli',
      available: true,
      active_lease_count: 0,
      lease_epoch: 2,
      last_zeroize_reason: 'sleep',
      last_zeroized_at_ms: ts - 120_000,
    },
    {
      provider: 'env_allowlist',
      available: true,
      active_lease_count: 0,
      lease_epoch: 2,
      last_zeroize_reason: null,
      last_zeroized_at_ms: null,
    },
  ]
}

export class DemoP2cController {
  private readonly ctx: DemoP2cHostContext
  private accounts = new Map<string, AccountProfileView>()
  private secretProviders: SecretProviderStatusEntry[] = []
  private activeAccountBySession = new Map<SessionId, string>()
  private epochCounterBySession = new Map<SessionId, number>()
  private draftRevBySession = new Map<SessionId, SafeU64>()

  constructor(ctx: DemoP2cHostContext) {
    this.ctx = ctx
    this.reset()
  }

  reset(): void {
    this.accounts.clear()
    this.activeAccountBySession.clear()
    this.epochCounterBySession.clear()
    this.draftRevBySession.clear()
    const ts = this.ctx.nowMs()
    for (const acct of seedAccountProfiles(ts)) {
      this.accounts.set(acct.account_id, { ...acct })
    }
    this.secretProviders = seedSecretProviders(ts)
  }

  seedAccountProfiles(profiles: AccountProfileView[]): void {
    this.accounts.clear()
    for (const p of profiles) this.accounts.set(p.account_id, { ...p })
  }

  onSessionDraftCleared(sessionId: SessionId): void {
    this.draftRevBySession.delete(sessionId)
  }

  /** Test helper: simulates another window saving a newer draft revision and broadcasting `session_draft_updated`. */
  simulateExternalWindowDraftUpdate(
    sessionId: SessionId,
    text: string,
    writerWindowId: string,
    stashedText: string | null = null,
  ): SafeU64 {
    const ts = this.ctx.nowMs()
    const existing = this.ctx.sessionDrafts.get(sessionId)
    const prevRev = existing?.revision ?? this.draftRevBySession.get(sessionId) ?? 0
    const nextRev = prevRev + 1
    this.draftRevBySession.set(sessionId, nextRev)
    const cleared = text.length === 0 && (stashedText == null || stashedText.length === 0)
    if (cleared) {
      this.ctx.sessionDrafts.delete(sessionId)
    } else {
      this.ctx.sessionDrafts.set(sessionId, {
        session_id: sessionId,
        text,
        stashed_text: stashedText,
        attachments: existing?.attachments ?? [],
        updated_at_ms: ts,
        revision: nextRev,
        writer_window_id: writerWindowId,
      })
    }
    const seq = this.ctx.nextStreamSeq()
    this.ctx.emit(
      (topic) => topic.kind === 'session_timeline' && topic.session_id === sessionId,
      {
        channel: 'session_delta',
        delta: {
          kind: 'session_draft_updated',
          session_id: sessionId,
          revision: nextRev,
          writer_window_id: writerWindowId,
          updated_at_ms: ts,
          cleared,
          seq,
        },
      },
    )
    return nextRev
  }

  /**
   * Pre-check CAS on `save_session_draft` BEFORE `demoW33b` mutates state or consumes tokens.
   * Returns a `CommandResponse::SessionDraftConflict` if `base_revision` mismatches current revision.
   */
  checkDraftCas(
    req: Extract<CommandRequest, { op: 'save_session_draft' }>,
    ts: number,
  ): Extract<CommandResponse, { op: 'session_draft_conflict' }> | null {
    if (req.base_revision == null) return null
    const existing = this.ctx.sessionDrafts.get(req.session_id)
    const currentRev =
      existing !== undefined
        ? (existing.revision ?? this.draftRevBySession.get(req.session_id) ?? 1)
        : (this.draftRevBySession.get(req.session_id) ?? 0)
    if (req.base_revision !== currentRev) {
      return {
        op: 'session_draft_conflict',
        conflict: {
          session_id: req.session_id,
          server_revision: currentRev,
          server_text: existing?.text ?? '',
          server_stashed_text: existing?.stashed_text ?? null,
          server_writer_window_id: existing?.writer_window_id ?? '',
          server_updated_at_ms: existing?.updated_at_ms ?? ts,
        },
      }
    }
    return null
  }

  /**
   * Post-hook after `demoW33b` writes `session_draft`: increments `revision`, stamps
   * `writer_window_id`, and broadcasts `StreamDeltaEvent::SessionDraftUpdated`.
   */
  finalizeDraftSave(
    req: Extract<CommandRequest, { op: 'save_session_draft' }>,
    res: Extract<CommandResponse, { op: 'session_draft_saved' }>,
    ts: number,
  ): Extract<CommandResponse, { op: 'session_draft_saved' }> {
    const existing = this.ctx.sessionDrafts.get(req.session_id)
    const prevRev =
      existing?.revision ??
      this.draftRevBySession.get(req.session_id) ??
      (req.base_revision ?? 0)
    const nextRev = prevRev + 1
    const writerWindowId = req.window_id ?? ''
    this.draftRevBySession.set(req.session_id, nextRev)
    if (existing) {
      existing.revision = nextRev
      existing.writer_window_id = writerWindowId
    }
    const seq = this.ctx.nextStreamSeq()
    this.ctx.emit(
      (topic) => topic.kind === 'session_timeline' && topic.session_id === req.session_id,
      {
        channel: 'session_delta',
        delta: {
          kind: 'session_draft_updated',
          session_id: req.session_id,
          revision: nextRev,
          writer_window_id: writerWindowId,
          updated_at_ms: ts,
          cleared: Boolean(res.cleared),
          seq,
        },
      },
    )
    return {
      ...res,
      revision: nextRev,
      writer_window_id: writerWindowId,
    }
  }

  handleQuery(req: QueryRequest): QueryResponse | null {
    switch (req.op) {
      case 'get_secret_provider_status': {
        return {
          op: 'secret_provider_status',
          providers: this.secretProviders.map((p) => ({ ...p })),
        }
      }

      case 'list_account_profiles': {
        const list = [...this.accounts.values()]
          .filter((a) => !req.provider || a.provider === req.provider)
          .sort((a, b) => (a.priority ?? 0) - (b.priority ?? 0))
          .map((a) => ({ ...a, secret_ref: { ...a.secret_ref } }))
        return { op: 'account_profile_list', profiles: list }
      }

      case 'preview_account_switch': {
        const target = this.accounts.get(req.target_account_id)
        if (!target) {
          throw protoErr('not_found', `Unknown target account: ${req.target_account_id}`)
        }
        const fromId =
          this.activeAccountBySession.get(req.session_id) ?? 'acct-anthropic-primary'
        return {
          op: 'account_switch_preview',
          preview: {
            session_id: req.session_id,
            bot_id: req.bot_id,
            from_account_id: fromId,
            to_account_id: target.account_id,
            requires_user_confirm: true,
            est_cache_rebuild_tokens: 48_200,
            est_cost_microusd: 144_600,
            has_shadow_draft: true,
            action_digest: demoSha256Hex(`switch:${req.session_id}:${target.account_id}`),
          },
        }
      }

      default:
        return null
    }
  }

  handleCommand(req: CommandRequest, ts: number): CommandResponse | null {
    switch (req.op) {
      case 'upsert_account_profile': {
        const checked = validateSecretRefUri(req.profile.secret_ref.uri)
        if (!checked.ok) {
          throw protoErr(
            'validation_failed',
            `Secret reference rejected (${checked.code}): plaintext secrets are forbidden`,
          )
        }
        const existing = this.accounts.get(req.profile.account_id)
        const saved: AccountProfileView = {
          account_id: req.profile.account_id,
          provider: req.profile.provider,
          display_label: req.profile.display_label.trim(),
          secret_ref: checked.view,
          cli_home_rel: req.profile.cli_home_rel ?? null,
          priority: req.profile.priority ?? 0,
          enabled: req.profile.enabled ?? true,
          health: existing?.health ?? { kind: 'healthy' },
          cooldown_until_ms: existing?.cooldown_until_ms ?? null,
          updated_at_ms: ts,
        }
        this.accounts.set(saved.account_id, saved)
        return { op: 'account_profile_saved', profile: { ...saved } }
      }

      case 'delete_account_profile': {
        if (!this.accounts.has(req.account_id)) {
          throw protoErr('not_found', `Account profile not found: ${req.account_id}`)
        }
        this.accounts.delete(req.account_id)
        return { op: 'account_profile_deleted', account_id: req.account_id }
      }

      case 'switch_session_account': {
        if (req.host_approval_receipt_id != null) {
          throw protoErr(
            'unauthorized',
            'Renderer MUST NOT supply forged host_approval_receipt_id on switch_session_account',
          )
        }
        if (!this.accounts.has(req.target_account_id)) {
          throw protoErr('not_found', `Account profile not found: ${req.target_account_id}`)
        }
        const nextEpoch = (this.epochCounterBySession.get(req.session_id) ?? 1) + 1
        this.epochCounterBySession.set(req.session_id, nextEpoch)
        this.activeAccountBySession.set(req.session_id, req.target_account_id)
        return {
          op: 'session_account_switched',
          session_id: req.session_id,
          bot_id: req.bot_id,
          account_id: req.target_account_id,
          new_epoch_no: nextEpoch,
          used_shadow_draft: Boolean(req.use_shadow_draft),
        }
      }

      default:
        return null
    }
  }
}
