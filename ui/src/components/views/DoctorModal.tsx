// ADE-CORE-P2 Wave P2-B: Zero-Jargon 6-Domain Environment Doctor Modal.
// Domains strictly match `bindings.ts::DoctorDomain` (`network_connectivity`, D41 compliant).
// Plain localized cause/impact copy (zero raw OS/POSIX errno), closed-set `AllowlistedFixId`
// action buttons only, and optional redacted summary export / AI guidance.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { CheckCircle2, Copy, RefreshCw, Sparkles, Stethoscope, TriangleAlert, Wrench, X } from 'lucide-react'
import type { DoctorSeverity } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  EMPTY_DOCTOR_CHECKS,
  isAllowlistedDoctorFix,
  sanitizeDoctorDetail,
} from '@/stores/workspaceWorkbenchSlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'

const DOCTOR_DETAIL_I18N_MAP: Readonly<Record<string, string>> = Object.freeze({
  'The app needs to restart.': 'doctor.detail.restart',
  'Sign in to sync changes.': 'doctor.detail.signIn',
  'Check the installed coding tool and sign in.': 'doctor.detail.engines',
  'Unlock saved passwords.': 'doctor.detail.unlock',
  'Free up space before building.': 'doctor.detail.diskSpace',
  'Check your connection.': 'doctor.detail.connection',
  'doctor.detail.restart': 'doctor.detail.restart',
  'doctor.detail.signIn': 'doctor.detail.signIn',
  'doctor.detail.engines': 'doctor.detail.engines',
  'doctor.detail.unlock': 'doctor.detail.unlock',
  'doctor.detail.diskSpace': 'doctor.detail.diskSpace',
  'doctor.detail.connection': 'doctor.detail.connection',
  'doctor.detail.appRestart': 'doctor.detail.appRestart',
  'doctor.detail.signInSync': 'doctor.detail.signInSync',
  'doctor.detail.checkTool': 'doctor.detail.checkTool',
  'doctor.detail.unlockPasswords': 'doctor.detail.unlockPasswords',
  'doctor.detail.freeSpace': 'doctor.detail.freeSpace',
  'doctor.detail.checkConnection': 'doctor.detail.checkConnection',
  'doctor.detail.ok': 'doctor.detail.ok',
})

const DOCTOR_FIX_SUMMARY_I18N_MAP: Readonly<Record<string, string>> = Object.freeze({
  'Probe cache refreshed.': 'doctor.fixProbeCacheRefreshed',
  'Manual action required.': 'doctor.fixManualActionRequired',
  'Please complete this step manually.': 'doctor.fix.manualStep',
  'Updated the list of available engines.': 'doctor.fix.enginesUpdated',
  'The scan finished without saving any results.': 'doctor.fix.scanNotSaved',
  'Manual step required.': 'doctor.fix.manualStep',
  'Environment scan complete, but could not be saved.': 'doctor.fix.scanNotSaved',
  'doctor.fix.enginesUpdated': 'doctor.fix.enginesUpdated',
  'doctor.fix.manualStep': 'doctor.fix.manualStep',
  'doctor.fix.scanNotSaved': 'doctor.fix.scanNotSaved',
  'doctor.fixProbeCacheRefreshed': 'doctor.fixProbeCacheRefreshed',
  'doctor.fixManualActionRequired': 'doctor.fixManualActionRequired',
})

function localizeDoctorDetail(raw: string, t: (key: string) => string): string {
  const safe = sanitizeDoctorDetail(raw)
  if (!safe) return ''
  const mappedKey = DOCTOR_DETAIL_I18N_MAP[safe]
  if (mappedKey) return t(mappedKey)
  if (safe.startsWith('doctor.detail.') && i18n.exists(safe)) return t(safe)
  return safe
}

function localizeDoctorFixSummary(raw: string, t: (key: string) => string): string {
  const safe = sanitizeDoctorDetail(raw)
  if (!safe) return ''
  const mappedKey = DOCTOR_FIX_SUMMARY_I18N_MAP[safe]
  if (mappedKey) return t(mappedKey)
  if (safe.startsWith('doctor.fix.') && i18n.exists(safe)) return t(safe)
  return safe
}

function severityVariant(sev: DoctorSeverity | undefined): 'ok' | 'warn' | 'err' {
  if (sev === 'error') return 'err'
  if (sev === 'warning') return 'warn'
  return 'ok'
}

export function DoctorModal() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.doctorModalOpen)
  const setOpen = useAppStore((s) => s.setDoctorModalOpen)
  const report = useAppStore((s) => s.doctorReport)
  const loading = useAppStore((s) => Boolean(s.workbenchP2BusyByKey['doctor:run']))
  const applyingFixId = useAppStore((s) => s.doctorApplyingFixId)
  const lastFixSummary = useAppStore((s) => s.doctorLastFixSummary)
  const lastFailedFixId = useAppStore((s) => s.doctorLastFailedFixId)
  const workbenchP2Error = useAppStore((s) => s.workbenchP2Error)
  const clearWorkbenchP2Error = useAppStore((s) => s.clearWorkbenchP2Error)
  const runDoctorChecks = useAppStore((s) => s.runDoctorChecks)
  const applyDoctorFix = useAppStore((s) => s.applyDoctorFix)

  const [copiedSummary, setCopiedSummary] = useState(false)
  const wasOpenRef = useRef(false)

  useEffect(() => {
    if (open) {
      wasOpenRef.current = true
      clearWorkbenchP2Error()
      void runDoctorChecks(false)
      return () => {
        clearWorkbenchP2Error()
      }
    }
    if (wasOpenRef.current) {
      wasOpenRef.current = false
      clearWorkbenchP2Error()
    }
  }, [open, clearWorkbenchP2Error, runDoctorChecks])

  const doctorErrorMessage =
    workbenchP2Error &&
    lastFailedFixId === 'refresh_probe_cache' &&
    (workbenchP2Error.code === 'internal' || workbenchP2Error.code === 'backend_unavailable')
      ? t('p2b.doctorRefreshFailed')
      : workbenchP2Error
        ? formatProtocolErrorMessage(workbenchP2Error)
        : null

  const checks = report?.checks ?? EMPTY_DOCTOR_CHECKS

  const handleCopyRedactedSummary = () => {
    const summary = JSON.stringify(
      {
        generated_at_ms: report?.generated_at_ms ?? 0,
        checks: checks.map((c) => ({
          domain: c.domain,
          severity: c.severity ?? 'ok',
          detail: sanitizeDoctorDetail(c.detail_redacted ?? ''),
        })),
      },
      null,
      2,
    )
    void navigator.clipboard?.writeText(summary).catch(() => {})
    setCopiedSummary(true)
    setTimeout(() => setCopiedSummary(false), 1800)
  }

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent
        data-slot="doctor-modal"
        className="flex h-[min(660px,86vh)] w-[min(720px,calc(100vw-32px))] flex-col overflow-hidden p-0"
      >
        <div className="shrink-0 border-b border-line-soft px-5 py-3.5">
          <DialogHeader>
            <DialogIcon tone="mute">
              <Stethoscope className="size-4" />
            </DialogIcon>
            <div className="min-w-0 flex-1">
              <DialogTitle>{t('p2b.doctorTitle')}</DialogTitle>
              <DialogDescription>{t('p2b.doctorSubtitle')}</DialogDescription>
            </div>
            <div className="flex shrink-0 items-center gap-1">
              <Button
                size="xs"
                variant="default"
                loading={loading}
                data-doctor-rerun-btn
                onClick={() => void runDoctorChecks(false)}
              >
                <RefreshCw className="size-3" />
                {t('p2b.doctorRerun')}
              </Button>
              <IconButton label={t('common.close')} size="sm" onClick={() => setOpen(false)}>
                <X className="size-3.5" />
              </IconButton>
            </div>
          </DialogHeader>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
          {doctorErrorMessage && (
            <div
              role="alert"
              data-doctor-error
              className="mb-3 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-red-ink ring-1 ring-line"
            >
              {doctorErrorMessage}
            </div>
          )}

          {lastFixSummary && (
            <div
              data-doctor-last-fix
              className="mb-3 rounded-[var(--r-sm)] bg-green-tint px-3 py-2 text-[12px] text-green-ink"
            >
              {localizeDoctorFixSummary(lastFixSummary, t)}
            </div>
          )}

          {checks.length === 0 ? (
            <div className="rounded-[var(--r-card)] bg-inset px-4 py-8 text-center text-[12.5px] text-ink-3">
              {loading ? t('p2b.doctorRunning') : t('p2b.doctorEmpty')}
            </div>
          ) : (
            <div className="flex flex-col gap-2.5" data-doctor-checks-list>
              {checks.map((item) => {
                const sev = item.severity ?? 'ok'
                const safeDetail = localizeDoctorDetail(item.detail_redacted ?? '', t)
                const fixId =
                  item.suggested_fix_id && isAllowlistedDoctorFix(item.suggested_fix_id)
                    ? item.suggested_fix_id
                    : null
                return (
                  <div
                    key={item.check_id}
                    data-doctor-domain={item.domain}
                    data-doctor-severity={sev}
                    className="flex flex-col gap-1.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2">
                        {sev === 'ok' ? (
                          <CheckCircle2 className="size-4 text-green-ink" />
                        ) : (
                          <TriangleAlert className="size-4 text-orange-ink" />
                        )}
                        <span className="text-[13px] font-semibold text-ink">
                          {t(`p2b.doctorDomain.${item.domain}`)}
                        </span>
                        <Badge variant={severityVariant(sev)}>
                          {t(`p2b.doctorSeverity.${sev}`)}
                        </Badge>
                      </div>

                      {fixId && (
                        <Button
                          size="xs"
                          variant="default"
                          loading={applyingFixId === fixId}
                          disabled={applyingFixId !== null}
                          data-doctor-fix-btn={fixId}
                          onClick={() => void applyDoctorFix(fixId, null)}
                        >
                          <Wrench className="size-3" />
                          {t(`p2b.doctorFix.${fixId}`)}
                        </Button>
                      )}
                    </div>

                    <p className="text-[12.5px] text-ink">
                      {t(item.plain_cause_i18n_key, { defaultValue: item.plain_cause_i18n_key })}
                    </p>
                    <p className="text-[11.5px] text-ink-2">
                      {t(item.impact_i18n_key, { defaultValue: item.impact_i18n_key })}
                    </p>
                    {safeDetail && (
                      <p className="text-[11.5px] text-ink-3" data-doctor-detail>
                        {safeDetail}
                      </p>
                    )}
                  </div>
                )
              })}
            </div>
          )}

          {report?.ai_guidance_markdown && (
            <div
              data-doctor-ai-guidance
              className="mt-3 rounded-[var(--r-card)] bg-inset p-3 text-[12px] whitespace-pre-wrap text-ink"
            >
              {sanitizeDoctorDetail(report.ai_guidance_markdown)}
            </div>
          )}
        </div>

        <div className="shrink-0 border-t border-line-soft px-5 py-3">
          <DialogFooter className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1.5">
              <Button
                size="xs"
                variant="default"
                loading={loading}
                data-doctor-ai-guidance-btn
                onClick={() => void runDoctorChecks(true)}
              >
                <Sparkles className="size-3" />
                {t('p2b.doctorAiGuidanceBtn')}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                data-doctor-copy-summary-btn
                onClick={handleCopyRedactedSummary}
              >
                <Copy className="size-3" />
                {copiedSummary ? t('p2b.doctorCopied') : t('p2b.doctorCopySummary')}
              </Button>
            </div>
            <Button size="sm" variant="default" onClick={() => setOpen(false)}>
              {t('common.close')}
            </Button>
          </DialogFooter>
        </div>
      </DialogContent>
    </Dialog>
  )
}
