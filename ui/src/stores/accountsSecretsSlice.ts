// ADE-CORE-P2 Wave P2-C Store Slice:
// - Zero-plaintext external `SecretProviderRegistry` views (`keychain://`, `op://`, `env://`)
// - Cache-aware multi-account profiles with `AccountHealth` badges & Epoch-sticky binding
// - Active hot-switch cost preview (`PreviewAccountSwitch`) + confirmed `SwitchSessionAccount`
import {
  MAX_ACCOUNT_LABEL_BYTES,
  MAX_SECRET_REF_URI_BYTES,
  containsPlaintextCredential,
  type AccountProfileInput,
  type AccountProfileView,
  type AccountSwitchPreview,
  type BotId,
  type ProtocolError,
  type SecretProviderKind,
  type SecretProviderStatusEntry,
  type SecretRefView,
  type SessionId,
} from '@hexagon/protocol-ts'
import { normalizeProtocolError, type HexClient } from '@/transport/client'

export const EMPTY_ACCOUNT_PROFILES: readonly AccountProfileView[] = Object.freeze([])
export const EMPTY_SECRET_PROVIDERS: readonly SecretProviderStatusEntry[] = Object.freeze([])

/** Strictly aligned with `crates/hex-desktop/src/bridge/validation.rs::valid_secret_ref_view`. */
export const ALLOWED_ENV_SECRET_VARS = Object.freeze([
  'OPENAI_API_KEY',
  'ANTHROPIC_API_KEY',
  'GEMINI_API_KEY',
  'OP_SERVICE_ACCOUNT_TOKEN',
] as const)

const ALLOWED_ENV_VAR_SET: ReadonlySet<string> = new Set(ALLOWED_ENV_SECRET_VARS)
const UUID_V7_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
const OP_SEG_RE = /^[A-Za-z0-9._-]+$/
const PLAINTEXT_SECRET_RE =
  /(?:^|[^a-z0-9_-])(?:sk-|ghp_|github_pat_|xoxb-|xoxp-|AIza|AKIA|ya29\.)/i

export type SecretRefValidationResult =
  | { ok: true; view: SecretRefView }
  | { ok: false; code: 'empty' | 'too_long' | 'plaintext_rejected' | 'invalid_uri' | 'invalid_keychain_uuid' | 'invalid_op_path' | 'env_not_allowlisted' }

/**
 * Fail-closed URI-only SecretRef validator (0 plaintext secrets permitted in store/DTO/DOM).
 */
export function validateSecretRefUri(rawUri: string): SecretRefValidationResult {
  const uri = rawUri.trim()
  if (uri.length === 0) return { ok: false, code: 'empty' }
  if (uri.length > MAX_SECRET_REF_URI_BYTES) return { ok: false, code: 'too_long' }
  for (let i = 0; i < uri.length; i += 1) {
    const code = uri.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) {
      return { ok: false, code: 'invalid_uri' }
    }
  }
  const sepIdx = uri.indexOf('://')
  if (sepIdx < 1) {
    return { ok: false, code: 'plaintext_rejected' }
  }
  const scheme = uri.slice(0, sepIdx)
  const rest = uri.slice(sepIdx + 3)

  if (scheme === 'env') {
    if (!ALLOWED_ENV_VAR_SET.has(rest)) return { ok: false, code: 'env_not_allowlisted' }
    return {
      ok: true,
      view: {
        provider: 'env_allowlist',
        uri,
        redacted_label: `env://${rest}`,
      },
    }
  }

  if (PLAINTEXT_SECRET_RE.test(uri)) {
    return { ok: false, code: 'plaintext_rejected' }
  }

  if (scheme === 'keychain') {
    if (!UUID_V7_RE.test(rest)) return { ok: false, code: 'invalid_keychain_uuid' }
    return {
      ok: true,
      view: {
        provider: 'keychain',
        uri,
        redacted_label: `keychain://…${rest.slice(-8)}`,
      },
    }
  }

  if (scheme === 'op') {
    const parts = rest.split('/')
    const valid =
      parts.length === 3 &&
      parts.every(
        (seg) =>
          seg.length > 0 &&
          !seg.startsWith('-') &&
          !seg.startsWith('.') &&
          !seg.includes('..') &&
          OP_SEG_RE.test(seg),
      )
    if (!valid) return { ok: false, code: 'invalid_op_path' }
    return {
      ok: true,
      view: {
        provider: 'one_password_cli',
        uri,
        redacted_label: `op://${parts[0]}/${parts[1]}/***`,
      },
    }
  }

  if (containsPlaintextCredential(uri)) {
    return { ok: false, code: 'plaintext_rejected' }
  }
  return { ok: false, code: 'invalid_uri' }
}

export function formatMicroUsdCost(microUsd: number | undefined): string {
  const safe = typeof microUsd === 'number' && Number.isFinite(microUsd) ? Math.max(0, microUsd) : 0
  return `$${(safe / 1_000_000).toFixed(4)}`
}

export interface AccountsSecretsSlice {
  accountProfiles: AccountProfileView[]
  accountProfilesLoaded: boolean
  secretProviders: SecretProviderStatusEntry[]
  secretProvidersLoaded: boolean
  pendingAccountSwitchPreview: AccountSwitchPreview | null
  accountSwitchModalOpen: boolean
  accountSwitchBusy: boolean
  activeAccountIdBySession: Record<SessionId, string>
  accountsBusyByKey: Record<string, boolean>
  accountsError: ProtocolError | null

  refreshSecretProviderStatus: () => Promise<SecretProviderStatusEntry[]>
  refreshAccountProfiles: (provider?: string | null) => Promise<AccountProfileView[]>
  upsertAccountProfile: (profile: AccountProfileInput) => Promise<AccountProfileView | null>
  deleteAccountProfile: (accountId: string) => Promise<boolean>
  previewAccountSwitch: (
    sessionId: SessionId,
    botId: BotId,
    targetAccountId: string,
  ) => Promise<AccountSwitchPreview | null>
  confirmSessionAccountSwitch: (useShadowDraft?: boolean) => Promise<boolean>
  cancelAccountSwitchModal: () => void
  clearAccountsError: () => void
  resetAccountsSecretsTransient: () => void
  resetAccountsSecretsState: () => void
}

export interface AccountsSecretsSliceHost extends AccountsSecretsSlice {
  client: HexClient
}

export function createAccountsSecretsSlice<T extends AccountsSecretsSliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): AccountsSecretsSlice {
  const reqSeq = new Map<string, number>()
  const busyKeys = new Set<string>()

  const bump = (key: string): number => {
    const next = (reqSeq.get(key) ?? 0) + 1
    reqSeq.set(key, next)
    return next
  }

  const isFresh = (key: string, seq: number, client: HexClient): boolean =>
    get().client === client && reqSeq.get(key) === seq

  const setBusy = (key: string, busy: boolean) => {
    if (busy) busyKeys.add(key)
    else busyKeys.delete(key)
    set((s) => {
      const next = { ...s.accountsBusyByKey }
      if (busy) next[key] = true
      else delete next[key]
      return { accountsBusyByKey: next } as Partial<T>
    })
  }

  return {
    accountProfiles: [],
    accountProfilesLoaded: false,
    secretProviders: [],
    secretProvidersLoaded: false,
    pendingAccountSwitchPreview: null,
    accountSwitchModalOpen: false,
    accountSwitchBusy: false,
    activeAccountIdBySession: {},
    accountsBusyByKey: {},
    accountsError: null,

    refreshSecretProviderStatus: async () => {
      const busyKey = 'secrets:status'
      if (busyKeys.has(busyKey)) return get().secretProviders
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({ op: 'get_secret_provider_status' })
        if (!isFresh(busyKey, seq, client) || res.op !== 'secret_provider_status') {
          return get().secretProviders
        }
        const providers = res.providers ?? []
        set({
          secretProviders: providers,
          secretProvidersLoaded: true,
          accountsError: null,
        } as Partial<T>)
        return providers
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({
            secretProvidersLoaded: true,
            accountsError: pe.code === 'unsupported' ? null : pe,
          } as Partial<T>)
        }
        return get().secretProviders
      } finally {
        setBusy(busyKey, false)
      }
    },

    refreshAccountProfiles: async (provider = null) => {
      const busyKey = `accounts:list:${provider ?? 'all'}`
      if (busyKeys.has(busyKey)) return get().accountProfiles
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({ op: 'list_account_profiles', provider })
        if (!isFresh(busyKey, seq, client) || res.op !== 'account_profile_list') {
          return get().accountProfiles
        }
        const profiles = res.profiles ?? []
        set({
          accountProfiles: profiles,
          accountProfilesLoaded: true,
          accountsError: null,
        } as Partial<T>)
        return profiles
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          const pe = normalizeProtocolError(err)
          set({
            accountProfilesLoaded: true,
            accountsError: pe.code === 'unsupported' ? null : pe,
          } as Partial<T>)
        }
        return get().accountProfiles
      } finally {
        setBusy(busyKey, false)
      }
    },

    upsertAccountProfile: async (profile) => {
      const checked = validateSecretRefUri(profile.secret_ref.uri)
      if (!checked.ok) {
        set({
          accountsError: {
            code: 'validation_failed',
            message: `Secret reference must be a valid URI (${checked.code})`,
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return null
      }
      const label = profile.display_label.trim()
      if (!label || label.length > MAX_ACCOUNT_LABEL_BYTES || containsPlaintextCredential(label)) {
        set({
          accountsError: {
            code: 'validation_failed',
            message: 'Invalid account display label',
            retryable: false,
            recovery_action: { kind: 'none' },
          },
        } as Partial<T>)
        return null
      }
      const busyKey = `accounts:save:${profile.account_id}`
      if (busyKeys.has(busyKey)) return null
      const client = get().client
      setBusy(busyKey, true)
      try {
        const sanitizedProfile: AccountProfileInput = {
          account_id: profile.account_id.trim(),
          provider: profile.provider.trim(),
          display_label: label,
          secret_ref: checked.view,
          cli_home_rel: profile.cli_home_rel ?? null,
          priority: profile.priority ?? 0,
          enabled: profile.enabled ?? true,
        }
        const res = await client.command({
          op: 'upsert_account_profile',
          profile: sanitizedProfile,
        })
        if (get().client !== client || res.op !== 'account_profile_saved') return null
        const saved = res.profile
        set((s) => {
          const exists = s.accountProfiles.some((p) => p.account_id === saved.account_id)
          return {
            accountProfiles: exists
              ? s.accountProfiles.map((p) => (p.account_id === saved.account_id ? saved : p))
              : [...s.accountProfiles, saved],
            accountProfilesLoaded: true,
            accountsError: null,
          } as Partial<T>
        })
        return saved
      } catch (err) {
        if (get().client === client) {
          set({ accountsError: normalizeProtocolError(err) } as Partial<T>)
        }
        return null
      } finally {
        setBusy(busyKey, false)
      }
    },

    deleteAccountProfile: async (accountId) => {
      const busyKey = `accounts:del:${accountId}`
      if (busyKeys.has(busyKey)) return false
      const client = get().client
      setBusy(busyKey, true)
      try {
        const res = await client.command({
          op: 'delete_account_profile',
          account_id: accountId,
        })
        if (get().client !== client || res.op !== 'account_profile_deleted') return false
        set((s) => ({
          accountProfiles: s.accountProfiles.filter((p) => p.account_id !== accountId),
          accountsError: null,
        }) as Partial<T>)
        return true
      } catch (err) {
        if (get().client === client) {
          set({ accountsError: normalizeProtocolError(err) } as Partial<T>)
        }
        return false
      } finally {
        setBusy(busyKey, false)
      }
    },

    previewAccountSwitch: async (sessionId, botId, targetAccountId) => {
      const busyKey = `accounts:preview:${sessionId}:${targetAccountId}`
      if (busyKeys.has(busyKey)) return get().pendingAccountSwitchPreview
      const client = get().client
      const seq = bump(busyKey)
      setBusy(busyKey, true)
      try {
        const res = await client.query({
          op: 'preview_account_switch',
          session_id: sessionId,
          bot_id: botId,
          target_account_id: targetAccountId,
        })
        if (!isFresh(busyKey, seq, client) || res.op !== 'account_switch_preview') return null
        set({
          pendingAccountSwitchPreview: res.preview,
          accountSwitchModalOpen: true,
          accountsError: null,
        } as Partial<T>)
        return res.preview
      } catch (err) {
        if (isFresh(busyKey, seq, client)) {
          set({ accountsError: normalizeProtocolError(err) } as Partial<T>)
        }
        return null
      } finally {
        setBusy(busyKey, false)
      }
    },

    confirmSessionAccountSwitch: async (useShadowDraft = false) => {
      const preview = get().pendingAccountSwitchPreview
      if (!preview || get().accountSwitchBusy) return false
      const client = get().client
      set({ accountSwitchBusy: true, accountsError: null } as Partial<T>)
      try {
        const res = await client.command({
          op: 'switch_session_account',
          session_id: preview.session_id,
          bot_id: preview.bot_id,
          target_account_id: preview.to_account_id,
          use_shadow_draft: useShadowDraft,
          host_approval_receipt_id: null,
        })
        if (get().client !== client || res.op !== 'session_account_switched') return false
        set((s) => ({
          activeAccountIdBySession: {
            ...s.activeAccountIdBySession,
            [res.session_id]: res.account_id,
          },
          pendingAccountSwitchPreview: null,
          accountSwitchModalOpen: false,
          accountsError: null,
        }) as Partial<T>)
        return true
      } catch (err) {
        if (get().client === client) {
          set({ accountsError: normalizeProtocolError(err) } as Partial<T>)
        }
        return false
      } finally {
        set({ accountSwitchBusy: false } as Partial<T>)
      }
    },

    cancelAccountSwitchModal: () => {
      set({
        pendingAccountSwitchPreview: null,
        accountSwitchModalOpen: false,
      } as Partial<T>)
    },

    clearAccountsError: () => set({ accountsError: null } as Partial<T>),

    resetAccountsSecretsTransient: () => {
      reqSeq.clear()
      busyKeys.clear()
      set({
        accountsBusyByKey: {},
        accountSwitchBusy: false,
        accountsError: null,
      } as Partial<T>)
    },

    resetAccountsSecretsState: () => {
      reqSeq.clear()
      busyKeys.clear()
      const patch: Partial<AccountsSecretsSlice> = {
        accountProfiles: [],
        accountProfilesLoaded: false,
        secretProviders: [],
        secretProvidersLoaded: false,
        pendingAccountSwitchPreview: null,
        accountSwitchModalOpen: false,
        accountSwitchBusy: false,
        activeAccountIdBySession: {},
        accountsBusyByKey: {},
        accountsError: null,
      }
      set(patch as Partial<T>)
    },
  }
}

export type { SecretProviderKind }
