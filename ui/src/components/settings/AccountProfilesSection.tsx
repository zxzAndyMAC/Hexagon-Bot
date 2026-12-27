// ADE-CORE-P2 Wave P2-C: Multi-Account Profiles Section.
// Displays health badges (`Healthy`, `SoftWarn`, `CooldownUntil`, `Exhausted`), Epoch-sticky indicator
// (zero per-turn round-robin), priority, isolated CLI home, enable/disable/delete, URI-only add form,
// and "Switch account..." action triggering the cost preview modal.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowLeftRight, FolderLock, Plus, ShieldCheck, Trash2, Users } from 'lucide-react'
import type { AccountHealth, AccountProfileView, BotId, SessionId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { EMPTY_ACCOUNT_PROFILES, validateSecretRefUri } from '@/stores/accountsSecretsSlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'

const ACCOUNT_PROVIDERS = ['anthropic', 'openai', 'gemini'] as const

function healthBadgeMeta(
  health: AccountHealth | undefined,
  t: (k: string, opts?: Record<string, unknown>) => string,
): { variant: 'ok' | 'warn' | 'err'; label: string } {
  const h: AccountHealth = health ?? { kind: 'healthy' }
  switch (h.kind) {
    case 'healthy':
      return { variant: 'ok', label: t('p2c.healthHealthy') }
    case 'soft_warn':
      return {
        variant: 'warn',
        label: t('p2c.healthSoftWarn', { pct: Math.round(h.remaining_bps / 100) }),
      }
    case 'cooldown_until':
      return { variant: 'warn', label: t('p2c.healthCooldown') }
    case 'exhausted':
      return { variant: 'err', label: t('p2c.healthExhausted') }
  }
}

export interface AccountProfilesSectionProps {
  sessionId?: SessionId | null
  botId?: BotId | null
}

export function AccountProfilesSection({
  sessionId,
  botId,
}: AccountProfilesSectionProps) {
  const { t } = useTranslation()
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const bots = useAppStore((s) => s.bots)
  const profiles = useAppStore((s) => s.accountProfiles ?? EMPTY_ACCOUNT_PROFILES)
  const accountsError = useAppStore((s) => s.accountsError)
  const refreshAccountProfiles = useAppStore((s) => s.refreshAccountProfiles)
  const upsertAccountProfile = useAppStore((s) => s.upsertAccountProfile)
  const deleteAccountProfile = useAppStore((s) => s.deleteAccountProfile)
  const previewAccountSwitch = useAppStore((s) => s.previewAccountSwitch)

  const [accountId, setAccountId] = useState('')
  const [provider, setProvider] = useState<string>('anthropic')
  const [displayLabel, setDisplayLabel] = useState('')
  const [secretUri, setSecretUri] = useState('')
  const [cliHomeRel, setCliHomeRel] = useState('')
  const [priority, setPriority] = useState('1')
  const [localError, setLocalError] = useState<string | null>(null)

  useEffect(() => {
    void refreshAccountProfiles(null)
  }, [refreshAccountProfiles])

  const effectiveSessionId = sessionId ?? activeSessionId
  const effectiveBotId = botId ?? bots[0]?.bot_id ?? 'bot-architect'

  const handleAddProfile = async () => {
    const trimmedId = accountId.trim()
    const trimmedLabel = displayLabel.trim()
    if (!trimmedId || !trimmedLabel) {
      setLocalError(t('p2c.accountFieldsRequired'))
      return
    }
    const checked = validateSecretRefUri(secretUri)
    if (!checked.ok) {
      setLocalError(t(`p2c.secretUriError.${checked.code}`))
      return
    }
    setLocalError(null)
    const saved = await upsertAccountProfile({
      account_id: trimmedId,
      provider,
      display_label: trimmedLabel,
      secret_ref: checked.view,
      cli_home_rel: cliHomeRel.trim() || null,
      priority: Number(priority) || 0,
      enabled: true,
    })
    if (saved) {
      setAccountId('')
      setDisplayLabel('')
      setSecretUri('')
      setCliHomeRel('')
    }
  }

  const handleToggleEnabled = (profile: AccountProfileView, enabled: boolean) => {
    void upsertAccountProfile({
      account_id: profile.account_id,
      provider: profile.provider,
      display_label: profile.display_label,
      secret_ref: profile.secret_ref,
      cli_home_rel: profile.cli_home_rel ?? null,
      priority: profile.priority ?? 0,
      enabled,
    })
  }

  return (
    <section
      data-slot="account-profiles-section"
      aria-label={t('p2c.accountsTitle')}
      className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Users className="size-4 text-ink-2" />
          <h3 className="text-[13.5px] font-semibold text-ink">{t('p2c.accountsTitle')}</h3>
        </div>
        <Badge variant="info" data-epoch-sticky-badge>
          <ShieldCheck className="size-3" />
          {t('p2c.epochStickyBadge')}
        </Badge>
      </div>

      <p className="text-[12px] text-ink-2">{t('p2c.epochStickyNotice')}</p>
      <p
        role="note"
        data-account-manual-only-notice
        className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[11.5px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
      >
        {t('p2c.manualSwitchOnlyNotice')}
      </p>

      <div className="flex flex-col gap-2" data-account-profiles-list>
        {profiles.map((profile) => {
          const hm = healthBadgeMeta(profile.health, t)
          return (
            <div
              key={profile.account_id}
              data-account-card={profile.account_id}
              data-account-health={profile.health?.kind ?? 'healthy'}
              className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset p-2.5"
            >
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="text-[13px] font-medium text-ink">{profile.display_label}</span>
                  <Badge variant={hm.variant} data-account-health-badge={profile.account_id}>
                    {hm.label}
                  </Badge>
                  <Badge variant="neutral" shape="sq" className="font-mono">
                    {profile.provider} · P{profile.priority ?? 0}
                  </Badge>
                </div>
                <div className="mt-1 flex flex-wrap items-center gap-2 font-mono text-[11px] text-ink-3">
                  <span>{profile.secret_ref.redacted_label || profile.secret_ref.uri}</span>
                  {profile.cli_home_rel && (
                    <span className="inline-flex items-center gap-1">
                      <FolderLock className="size-3" />
                      {profile.cli_home_rel}
                    </span>
                  )}
                </div>
              </div>

              <div className="flex shrink-0 items-center gap-2">
                <Switch
                  checked={profile.enabled ?? true}
                  aria-label={t('p2c.toggleAccountEnabled', { name: profile.display_label })}
                  data-account-enabled-switch={profile.account_id}
                  onCheckedChange={(checked) => handleToggleEnabled(profile, checked)}
                />
                <Button
                  size="xs"
                  variant="default"
                  disabled={!effectiveSessionId || !(profile.enabled ?? true)}
                  data-account-switch-btn={profile.account_id}
                  onClick={() => {
                    if (effectiveSessionId) {
                      void previewAccountSwitch(effectiveSessionId, effectiveBotId, profile.account_id)
                    }
                  }}
                >
                  <ArrowLeftRight className="size-3" />
                  {t('p2c.switchAccountAction')}
                </Button>
                <Button
                  size="xs"
                  variant="ghost"
                  data-account-delete-btn={profile.account_id}
                  onClick={() => void deleteAccountProfile(profile.account_id)}
                >
                  <Trash2 className="size-3" />
                </Button>
              </div>
            </div>
          )
        })}
      </div>

      <div className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-3">
        <div className="text-[12px] font-medium text-ink">{t('p2c.addAccountTitle')}</div>
        <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
          <Input
            value={accountId}
            onChange={(e) => setAccountId(e.target.value)}
            placeholder="acct-work-2"
            aria-label={t('p2c.accountIdLabel')}
            data-account-id-input
            className="font-mono text-[12px]"
          />
          <Select value={provider} onValueChange={setProvider}>
            <SelectTrigger aria-label={t('p2c.accountProviderLabel')} data-account-provider-select>
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {ACCOUNT_PROVIDERS.map((p) => (
                <SelectItem key={p} value={p}>
                  {p}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Input
            value={displayLabel}
            onChange={(e) => setDisplayLabel(e.target.value)}
            placeholder={t('p2c.accountLabelPlaceholder')}
            aria-label={t('p2c.accountLabelPlaceholder')}
            data-account-label-input
          />
        </div>

        <div className="grid grid-cols-1 gap-2 sm:grid-cols-[1fr_160px_80px_auto]">
          <Input
            value={secretUri}
            onChange={(e) => {
              setSecretUri(e.target.value)
              setLocalError(null)
            }}
            placeholder="op://Vault/Item/Field"
            aria-label={t('p2c.accountSecretUriLabel')}
            data-account-secret-uri-input
            className="font-mono text-[12px]"
          />
          <Input
            value={cliHomeRel}
            onChange={(e) => setCliHomeRel(e.target.value)}
            placeholder="accounts/work-2"
            aria-label={t('p2c.accountCliHomeLabel')}
            data-account-cli-home-input
            className="font-mono text-[12px]"
          />
          <Input
            value={priority}
            onChange={(e) => setPriority(e.target.value)}
            placeholder="1"
            aria-label={t('p2c.accountPriorityLabel')}
            data-account-priority-input
            className="font-mono text-[12px]"
          />
          <Button
            size="sm"
            variant="primary"
            data-account-add-btn
            onClick={() => void handleAddProfile()}
          >
            <Plus className="size-3.5" />
            {t('p2c.addAccountBtn')}
          </Button>
        </div>

        {(localError || accountsError) && (
          <p role="alert" data-account-form-error className="text-[11.5px] text-red-ink">
            {localError ?? accountsError?.message}
          </p>
        )}
      </div>
    </section>
  )
}
