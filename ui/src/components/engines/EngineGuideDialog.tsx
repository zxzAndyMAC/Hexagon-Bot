// Contextual Engine Setup / Install / OAuth / PTY / Keychain Enrollment Guide Dialog.
// Preserves 100% of W1W-RECHECK Defect 1 & W32A IPC contracts.
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { AgentBackendStatus, InstallGuidePlan, ProtocolError } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { toastOk } from '@/toast'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Field, Input } from '@/components/ui/input'
import { InlineError } from '@/components/ui/inline-error'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  engineComplianceNotice,
  guideSummaryCopy,
  isDriverUnsupported,
  isUpstreamUnsupported,
  primaryBadgeMeta,
  readinessBadgeMeta,
} from './enginesHelpers'
import { BackendLoginTerminal } from './BackendLoginTerminal'

export function EngineGuideDialog({
  target,
  onClose,
}: {
  target: AgentBackendStatus | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const guideBackend = useAppStore((s) => s.guideBackend)
  const bindBackendCredential = useAppStore((s) => s.bindBackendCredential)

  const targetId = target?.backend_id ?? null
  const targetDriverUnsupported = Boolean(target && isDriverUnsupported(target))
  const shouldAutoRequestInstallPlan = Boolean(
    target &&
      !targetDriverUnsupported &&
      (target.execution_readiness?.kind === 'install_required' ||
        (target.execution_readiness == null && target.ui_status.primary === 'not_installed')) &&
      target.orthogonal.installation.kind === 'missing',
  )

  const [prevTargetId, setPrevTargetId] = useState<string | null>(targetId)
  const [installPlan, setInstallPlan] = useState<InstallGuidePlan | null>(null)
  const [keychainEnrollment, setKeychainEnrollment] = useState<{
    keychain_service: string
    account_hint: string
  } | null>(null)
  const [credentialHandleInput, setCredentialHandleInput] = useState('')
  const [redactedFingerprintInput, setRedactedFingerprintInput] = useState('')
  const [guideError, setGuideError] = useState<ProtocolError | null>(null)
  const [guideNotice, setGuideNotice] = useState<string | null>(null)
  const [guideBusy, setGuideBusy] = useState(() => shouldAutoRequestInstallPlan)
  const [guideAdvancedOpen, setGuideAdvancedOpen] = useState(false)
  const [interactiveLoginOpen, setInteractiveLoginOpen] = useState(false)

  if (prevTargetId !== targetId) {
    setPrevTargetId(targetId)
    setInstallPlan(null)
    setKeychainEnrollment(null)
    setCredentialHandleInput('')
    setRedactedFingerprintInput('')
    setGuideError(null)
    setGuideNotice(null)
    setGuideAdvancedOpen(false)
    setInteractiveLoginOpen(false)
    setGuideBusy(shouldAutoRequestInstallPlan)
  }

  useEffect(() => {
    if (!targetId || !shouldAutoRequestInstallPlan) return
    let cancelled = false
    void guideBackend(targetId, { kind: 'request_install_plan' })
      .then((res) => {
        if (cancelled) return
        if (!res.ok) {
          setGuideError(res.error)
        } else if (res.result.kind === 'install_plan_ready') {
          setInstallPlan(res.result.plan)
        }
      })
      .finally(() => {
        if (!cancelled) setGuideBusy(false)
      })
    return () => {
      cancelled = true
    }
  }, [targetId, shouldAutoRequestInstallPlan, guideBackend])

  const handleRequestInstallPlan = async () => {
    if (!target) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await guideBackend(target.backend_id, { kind: 'request_install_plan' })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      if (res.result.kind === 'install_plan_ready') {
        setInstallPlan(res.result.plan)
      }
    } finally {
      setGuideBusy(false)
    }
  }

  const handleConfirmInstall = async () => {
    if (!target || !installPlan) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await guideBackend(target.backend_id, {
        kind: 'confirm_install',
        plan_id: installPlan.plan_id,
      })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      toastOk(t('engines.guideInstallStarted'))
      onClose()
    } finally {
      setGuideBusy(false)
    }
  }

  const handlePinPath = async (binaryPath: string) => {
    if (!target) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await guideBackend(target.backend_id, {
        kind: 'pin_binary_path',
        binary_path: binaryPath,
      })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      toastOk(t('common.saved'))
      onClose()
    } finally {
      setGuideBusy(false)
    }
  }

  const handleOpenKeychainPrompt = async () => {
    if (!target) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await guideBackend(target.backend_id, {
        kind: 'open_keychain_prompt',
        service_label: target.display_name,
      })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      if (res.result.kind === 'keychain_enrollment_required') {
        setKeychainEnrollment({
          keychain_service: res.result.keychain_service,
          account_hint: res.result.account_hint,
        })
      }
    } finally {
      setGuideBusy(false)
    }
  }

  const handleBindCredential = async () => {
    if (!target) return
    const handleId = credentialHandleInput.trim()
    const fingerprint = redactedFingerprintInput.trim()
    if (!handleId || !fingerprint) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await bindBackendCredential(target.backend_id, handleId, fingerprint)
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      setCredentialHandleInput('')
      setRedactedFingerprintInput('')
      toastOk(t('common.saved'))
      onClose()
    } finally {
      setGuideBusy(false)
    }
  }

  const renderCredentialForm = () => (
    <form
      data-slot="engine-credential-form"
      className="flex flex-col gap-2.5 rounded-[var(--r-sm)] bg-inset p-3 shadow-[inset_0_0_0_1px_var(--line-soft)]"
      onSubmit={(e) => {
        e.preventDefault()
        void handleBindCredential()
      }}
    >
      {keychainEnrollment && (
        <div
          role="note"
          data-slot="engine-keychain-enrollment"
          className="rounded-[var(--r-xs)] bg-surface px-2.5 py-2 text-[12px] text-ink-2"
        >
          {t('engines.guideKeychainEnrollmentHint', {
            service: keychainEnrollment.keychain_service,
            account: keychainEnrollment.account_hint,
          })}
        </div>
      )}
      <Field label={t('engines.guideCredentialHandleLabel')} help={t('engines.guideCredentialHandleHelp')}>
        <Input
          type="text"
          autoComplete="off"
          data-guide-credential-handle
          value={credentialHandleInput}
          onChange={(e) => setCredentialHandleInput(e.target.value)}
          placeholder={t('engines.guideCredentialHandlePlaceholder')}
          className="font-mono text-[12px]"
        />
      </Field>
      <Field label={t('engines.guideCredentialFingerprintLabel')}>
        <Input
          type="text"
          autoComplete="off"
          data-guide-credential-fingerprint
          value={redactedFingerprintInput}
          onChange={(e) => setRedactedFingerprintInput(e.target.value)}
          placeholder={t('engines.guideCredentialFingerprintPlaceholder')}
          className="font-mono text-[12px]"
        />
      </Field>
      <div className="flex justify-end">
        <Button
          type="submit"
          size="sm"
          variant="primary"
          loading={guideBusy}
          data-guide-credential-submit
          disabled={!credentialHandleInput.trim() || !redactedFingerprintInput.trim()}
        >
          <Icon name="key" size={13} />
          {t('engines.guideCredentialSubmit')}
        </Button>
      </div>
    </form>
  )

  const handleDialogClose = () => {
    setInteractiveLoginOpen(false)
    onClose()
  }

  return (
    <Dialog open={target !== null} onOpenChange={(o) => { if (!o) handleDialogClose() }}>
      <DialogContent className="w-[min(520px,calc(100vw-32px))]" data-slot="engine-guide-dialog">
        {target && (() => {
          const driverUnsupported = isDriverUnsupported(target)
          const upstreamUnsupported = isUpstreamUnsupported(target)
          const execReadiness = target.execution_readiness ?? null
          const complianceNotice = engineComplianceNotice(target)
          const isNotInstalled =
            !driverUnsupported &&
            (execReadiness?.kind === 'install_required' ||
              (execReadiness == null && target.ui_status.primary === 'not_installed'))
          const isApiEngine = target.kind === 'direct_llm'
          const statusMeta =
            execReadiness != null
              ? readinessBadgeMeta(target, t)
              : driverUnsupported
                ? { dot: 'off' as const, label: t('engines.stateDriverUnsupported') }
                : primaryBadgeMeta(target.ui_status.primary, t)

          return (
            <>
              <DialogHeader>
                <ProviderIcon iconKey={iconKeyForBackendStatus(target)} size={28} />
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <DialogTitle>{t('engines.guideTitle', { name: target.display_name })}</DialogTitle>
                    <Badge variant="neutral">
                      <Dot tone={statusMeta.dot} />
                      {statusMeta.label}
                    </Badge>
                  </div>
                </div>
              </DialogHeader>
              <DialogDescription data-guide-summary>
                {guideSummaryCopy(target, t)}
              </DialogDescription>

              {complianceNotice && (
                <div
                  role="note"
                  data-guide-compliance-notice={complianceNotice.id}
                  className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
                >
                  {t(complianceNotice.i18nKey)}
                </div>
              )}

              {guideError && (
                <InlineError
                  data-slot="engine-guide-error"
                  title={guideError.message}
                  code={guideError.code}
                  details={guideError.details}
                />
              )}

              {guideNotice && (
                <div
                  role="status"
                  data-slot="engine-guide-notice"
                  className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2"
                >
                  {guideNotice}
                </div>
              )}

              {driverUnsupported ? (
                <div
                  className="flex flex-col gap-2 rounded-[var(--r-card)] bg-inset p-3 text-[12px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
                  data-guide-primary-flow={upstreamUnsupported ? 'unsupported_upstream' : 'driver_unsupported'}
                >
                  {execReadiness?.kind === 'unsupported_upstream' ? (
                    <>
                      <p className="m-0 font-medium text-ink" data-guide-unsupported-reason>
                        {execReadiness.reason}
                      </p>
                      <p className="m-0 text-ink-2">{t('engines.guideUnsupportedUpstreamDetail')}</p>
                    </>
                  ) : (
                    <p className="m-0">{t('engines.guideDriverUnsupportedDetail')}</p>
                  )}
                </div>
              ) : isNotInstalled ? (
                <div className="flex flex-col gap-3" data-guide-primary-flow="install">
                  {target.orthogonal.installation.kind === 'ambiguous' && (
                    <div className="flex flex-col gap-2 rounded-[var(--r-card)] bg-inset p-3">
                      <div className="text-[12.5px] font-medium text-ink">{t('engines.guideAmbiguousTitle')}</div>
                      {target.orthogonal.installation.candidate_paths.map((p) => (
                        <div key={p} className="flex items-center justify-between gap-2">
                          <code className="truncate font-mono text-[11.5px] text-ink-2">{p}</code>
                          <Button
                            size="xs"
                            variant="primary"
                            loading={guideBusy}
                            data-guide-pin-path={p}
                            onClick={() => void handlePinPath(p)}
                          >
                            {t('engines.guidePinPath')}
                          </Button>
                        </div>
                      ))}
                    </div>
                  )}

                  {installPlan ? (
                    <div className="flex flex-col gap-1.5 rounded-[var(--r-card)] bg-inset p-3 text-[12px]">
                      <div className="font-medium text-ink">{t('engines.guideInstallPlanTitle')}</div>
                      <div className="text-ink-2">
                        <span className="text-ink-3">{t('engines.guideSource')}: </span>
                        <span className="font-mono">{installPlan.official_source_url}</span>
                      </div>
                      <div className="text-ink-2">
                        <span className="text-ink-3">{t('engines.guideTargetDir')}: </span>
                        <span className="font-mono">{installPlan.target_dir}</span>
                      </div>
                      <div className="text-ink-2">
                        <span className="text-ink-3">{t('engines.guideCommand')}: </span>
                        <code className="font-mono text-ink">{installPlan.display_command}</code>
                      </div>
                      <div className="text-ink-3">{installPlan.signature_verification_hint}</div>
                      <div className="pt-1">
                        <Button
                          size="sm"
                          variant="primary"
                          loading={guideBusy}
                          data-guide-confirm-install
                          onClick={() => void handleConfirmInstall()}
                        >
                          {t('engines.guideConfirmInstall')}
                        </Button>
                      </div>
                    </div>
                  ) : (
                    <div className="flex flex-wrap gap-2">
                      <Button
                        size="sm"
                        variant="primary"
                        loading={guideBusy}
                        data-guide-request-install
                        onClick={() => void handleRequestInstallPlan()}
                      >
                        <Icon name="install" size={13} />
                        {t('engines.actionInstall')}
                      </Button>
                    </div>
                  )}
                </div>
              ) : isApiEngine ? (
                <div className="flex flex-col gap-3" data-guide-primary-flow="api">
                  <div className="flex flex-wrap gap-2">
                    <Button
                      size="sm"
                      variant="primary"
                      loading={guideBusy}
                      data-guide-keychain-btn
                      onClick={() => void handleOpenKeychainPrompt()}
                    >
                      <Icon name="key" size={13} />
                      {t('engines.guideKeychainEnroll')}
                    </Button>
                  </div>
                  {keychainEnrollment && renderCredentialForm()}
                </div>
              ) : (
                <div className="flex flex-col gap-3" data-guide-primary-flow="cli_acp">
                  {execReadiness?.kind === 'experimental' && (
                    <div
                      role="note"
                      data-guide-experimental-caveat
                      className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-orange-ink ring-1 ring-line-soft"
                    >
                      {execReadiness.caveat}
                    </div>
                  )}
                  {execReadiness?.kind === 'auth_required' && execReadiness.login_hint && (
                    <div
                      role="note"
                      data-guide-auth-hint
                      className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
                    >
                      {execReadiness.login_hint}
                    </div>
                  )}
                  {interactiveLoginOpen ? (
                    <BackendLoginTerminal
                      key={target.backend_id}
                      backendId={target.backend_id}
                      displayName={target.display_name}
                      onClose={() => setInteractiveLoginOpen(false)}
                    />
                  ) : (
                    <div className="flex flex-wrap gap-2">
                      <Button
                        size="sm"
                        variant="primary"
                        loading={guideBusy}
                        data-guide-interactive-login-btn
                        onClick={() => {
                          setGuideError(null)
                          setGuideNotice(null)
                          setInteractiveLoginOpen(true)
                        }}
                      >
                        <Icon name="terminal" size={13} />
                        {t('engines.guideInteractiveLogin')}
                      </Button>
                    </div>
                  )}
                </div>
              )}

              {!driverUnsupported && (
                <Collapsible
                  open={guideAdvancedOpen}
                  onOpenChange={setGuideAdvancedOpen}
                  className="border-t border-line-soft pt-2.5"
                >
                  <CollapsibleTrigger asChild>
                    <button
                      type="button"
                      data-guide-advanced-toggle
                      aria-expanded={guideAdvancedOpen}
                      className="hx-focus inline-flex cursor-pointer items-center gap-1.5 rounded-[var(--r-xs)] text-[12px] text-ink-3 hover:text-ink"
                    >
                      <span>{t('engines.guideAdvancedOptions')}</span>
                      <Icon name={guideAdvancedOpen ? 'chevron-up' : 'chevron-down'} size={12} />
                    </button>
                  </CollapsibleTrigger>
                  <CollapsibleContent className="mt-2.5 flex flex-col gap-3" data-slot="engine-guide-advanced">
                    <div className="flex flex-wrap gap-2">
                      {!isNotInstalled && (
                        <Button
                          size="xs"
                          loading={guideBusy}
                          data-guide-request-install
                          onClick={() => void handleRequestInstallPlan()}
                        >
                          <Icon name="install" size={12} />
                          {t('engines.actionInstall')}
                        </Button>
                      )}
                      {!isApiEngine && (
                        <Button
                          size="xs"
                          loading={guideBusy}
                          data-guide-keychain-btn
                          onClick={() => void handleOpenKeychainPrompt()}
                        >
                          <Icon name="key" size={12} />
                          {t('engines.guideKeychainEnroll')}
                        </Button>
                      )}
                    </div>
                    {(!isApiEngine || !keychainEnrollment) && renderCredentialForm()}
                  </CollapsibleContent>
                </Collapsible>
              )}

              <DialogFooter>
                <Button size="sm" variant="ghost" onClick={handleDialogClose}>
                  {t('common.close')}
                </Button>
              </DialogFooter>
            </>
          )
        })()}
      </DialogContent>
    </Dialog>
  )
}
