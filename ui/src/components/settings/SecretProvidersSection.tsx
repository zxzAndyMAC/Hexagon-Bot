// ADE-CORE-P2 Wave P2-C: URI-Only External Secret Providers Section.
// Displays provider status (`keychain`, `one_password_cli`, `env_allowlist`) and lets users
// validate `keychain://`, `op://`, `env://` references inline while rejecting plaintext secrets.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { KeyRound, RefreshCw, ShieldAlert, ShieldCheck } from 'lucide-react'
import { useAppStore } from '@/store'
import {
  ALLOWED_ENV_SECRET_VARS,
  EMPTY_SECRET_PROVIDERS,
  validateSecretRefUri,
} from '@/stores/accountsSecretsSlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'

export function SecretProvidersSection() {
  const { t } = useTranslation()
  const providers = useAppStore((s) => s.secretProviders ?? EMPTY_SECRET_PROVIDERS)
  const loading = useAppStore((s) => Boolean(s.accountsBusyByKey['secrets:status']))
  const refreshSecretProviderStatus = useAppStore((s) => s.refreshSecretProviderStatus)

  const [uriInput, setUriInput] = useState('')
  const validation = uriInput.trim().length > 0 ? validateSecretRefUri(uriInput) : null

  useEffect(() => {
    void refreshSecretProviderStatus()
  }, [refreshSecretProviderStatus])

  return (
    <section
      data-slot="secret-providers-section"
      aria-label={t('p2c.secretProvidersTitle')}
      className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <KeyRound className="size-4 text-ink-2" />
          <h3 className="text-[13.5px] font-semibold text-ink">{t('p2c.secretProvidersTitle')}</h3>
        </div>
        <Button
          size="xs"
          variant="ghost"
          loading={loading}
          onClick={() => void refreshSecretProviderStatus()}
        >
          <RefreshCw className="size-3" />
          {t('common.refresh')}
        </Button>
      </div>

      <p className="text-[12px] text-ink-2">{t('p2c.secretProvidersNotice')}</p>

      <div className="grid grid-cols-1 gap-2 sm:grid-cols-3" data-secret-providers-grid>
        {providers.map((entry) => {
          const available = Boolean(entry.available)
          return (
            <div
              key={entry.provider}
              data-secret-provider={entry.provider}
              className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2.5"
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-[12.5px] font-medium text-ink">
                  {t(`p2c.secretProvider.${entry.provider}`)}
                </span>
                <Badge variant={available ? 'ok' : 'neutral'}>
                  <Dot tone={available ? 'on' : 'off'} />
                  {available ? t('p2c.providerAvailable') : t('p2c.providerUnavailable')}
                </Badge>
              </div>
              <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] text-ink-3 tabular-nums">
                <span>{t('p2c.activeLeases', { count: entry.active_lease_count ?? 0 })}</span>
                <span>·</span>
                <span>{t('p2c.leaseEpoch', { epoch: entry.lease_epoch ?? 0 })}</span>
              </div>
              {entry.last_zeroize_reason && (
                <div className="text-[11px] text-ink-3">
                  {t(`p2c.zeroizeReason.${entry.last_zeroize_reason}`)}
                </div>
              )}
            </div>
          )
        })}
      </div>

      <div className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2.5">
        <label className="text-[12px] font-medium text-ink-2" htmlFor="secret-uri-validator">
          {t('p2c.secretUriValidatorLabel')}
        </label>
        <Input
          id="secret-uri-validator"
          value={uriInput}
          onChange={(e) => setUriInput(e.target.value)}
          placeholder="op://Vault/Item/Field · keychain://<uuid-v7> · env://ANTHROPIC_API_KEY"
          data-secret-uri-input
          className="font-mono text-[12px]"
        />
        {validation && !validation.ok && (
          <p
            role="alert"
            data-secret-uri-error={validation.code}
            className="flex items-center gap-1 text-[11.5px] text-red-ink"
          >
            <ShieldAlert className="size-3.5 shrink-0" />
            <span>{t(`p2c.secretUriError.${validation.code}`)}</span>
          </p>
        )}
        {validation?.ok && (
          <p
            data-secret-uri-valid={validation.view.provider}
            className="flex items-center gap-1 text-[11.5px] text-green-ink"
          >
            <ShieldCheck className="size-3.5 shrink-0" />
            <span>
              {t('p2c.secretUriValid', { label: validation.view.redacted_label ?? validation.view.uri })}
            </span>
          </p>
        )}
        <p className="font-mono text-[11px] text-ink-3">
          {t('p2c.envAllowlistHint', { vars: ALLOWED_ENV_SECRET_VARS.join(', ') })}
        </p>
      </div>
    </section>
  )
}
