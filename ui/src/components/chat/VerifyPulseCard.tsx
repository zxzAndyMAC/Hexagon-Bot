// ADE-CORE-P2 Wave P2-A: Fullstack VerifyPulse Card.
// Displays collapsed cross-layer root-cause cards (Server primary + correlated Browser symptoms),
// explicitly marks untrusted web content (never auto-executes instructions), and highlights D57
// 2-round identical-fingerprint circuit breaker stop clearly.
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle, ChevronDown, ChevronRight, ShieldAlert, ZapOff } from 'lucide-react'
import type { SessionId, VerifyPulseLayer } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { EMPTY_VERIFY_PULSE_CARDS } from '@/stores/codeIntelPulseSlice'
import { Badge } from '@/components/ui/badge'

function layerBadgeVariant(layer: VerifyPulseLayer): 'err' | 'warn' | 'info' {
  if (layer === 'server') return 'err'
  if (layer === 'compile') return 'warn'
  return 'info'
}

export function VerifyPulseCard({ sessionId }: { sessionId: SessionId | null }) {
  const { t } = useTranslation()
  const envelope = useAppStore((s) =>
    sessionId ? (s.verifyPulseBySession[sessionId] ?? null) : null,
  )
  const [expandedCards, setExpandedCards] = useState<Record<number, boolean>>({})

  if (!envelope) return null
  const cards = envelope.cards ?? EMPTY_VERIFY_PULSE_CARDS
  const circuitTripped = envelope.circuit_breaker?.kind === 'tripped'
  if (cards.length === 0 && !circuitTripped) return null

  const hasUntrusted =
    envelope.trust === 'untrusted_web_content' ||
    cards.some(
      (c) =>
        c.trust === 'untrusted_web_content' ||
        c.primary.layer === 'browser' ||
        (c.correlated_browser_symptoms?.length ?? 0) > 0,
    )

  return (
    <section
      data-slot="verify-pulse-card"
      data-circuit-breaker={circuitTripped ? 'tripped' : 'armed'}
      aria-label={t('p2a.verifyPulseTitle')}
      className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <AlertTriangle className="size-4 shrink-0 text-orange-ink" />
          <h4 className="text-[13px] font-semibold text-ink">{t('p2a.verifyPulseTitle')}</h4>
          <Badge variant="neutral" className="font-mono tabular-nums">
            {t('p2a.verifyPulseGen', { gen: envelope.workspace_edit_gen ?? 0 })}
          </Badge>
        </div>
        {hasUntrusted && (
          <Badge variant="warn" data-verify-pulse-untrusted>
            <ShieldAlert className="size-3" />
            {t('p2a.untrustedWebBadge')}
          </Badge>
        )}
      </div>

      {hasUntrusted && (
        <p className="text-[11.5px] text-ink-3" data-verify-pulse-untrusted-note>
          {t('p2a.untrustedWebNotice')}
        </p>
      )}

      {circuitTripped && envelope.circuit_breaker?.kind === 'tripped' && (
        <div
          role="alert"
          data-slot="verify-pulse-circuit-breaker"
          className="flex items-start gap-2 rounded-[var(--r-sm)] bg-red-tint p-2.5 text-[12px] text-red-ink"
        >
          <ZapOff className="mt-0.5 size-4 shrink-0" />
          <div className="min-w-0 flex-1">
            <div className="font-semibold">
              {t('p2a.circuitBreakerTitle', {
                rounds: envelope.circuit_breaker.repeated_rounds ?? 2,
              })}
            </div>
            <p className="mt-0.5 text-[11.5px] text-ink-2">{t('p2a.circuitBreakerBody')}</p>
          </div>
        </div>
      )}

      <div className="flex flex-col gap-1.5">
        {cards.map((card, idx) => {
          const symptoms = card.correlated_browser_symptoms ?? []
          const isExpanded = Boolean(expandedCards[idx])
          return (
            <div
              key={`${card.primary.fingerprint}-${idx}`}
              data-verify-pulse-root-cause={card.primary.layer}
              className="rounded-[var(--r-sm)] bg-inset p-2.5"
            >
              <div className="flex flex-wrap items-center gap-1.5">
                <Badge variant={layerBadgeVariant(card.primary.layer)} shape="sq">
                  {t(`p2a.layer.${card.primary.layer}`)}
                </Badge>
                {card.primary.code_or_status && (
                  <span className="font-mono text-[11.5px] font-medium text-ink">
                    {card.primary.code_or_status}
                  </span>
                )}
                {card.primary.path && (
                  <span className="truncate font-mono text-[11.5px] text-ink-2">
                    {card.primary.path}
                  </span>
                )}
              </div>
              <p className="mt-1 text-[12.5px] text-ink">{card.primary.message}</p>

              {symptoms.length > 0 && (
                <div className="mt-2 border-t border-line-soft pt-1.5">
                  <button
                    type="button"
                    data-verify-pulse-toggle-symptoms={idx}
                    onClick={() =>
                      setExpandedCards((prev) => ({ ...prev, [idx]: !prev[idx] }))
                    }
                    className="hx-focus flex cursor-pointer items-center gap-1 text-[11.5px] font-medium text-ink-2 hover:text-ink"
                  >
                    {isExpanded ? (
                      <ChevronDown className="size-3.5" />
                    ) : (
                      <ChevronRight className="size-3.5" />
                    )}
                    {t('p2a.correlatedBrowserSymptoms', { count: symptoms.length })}
                  </button>
                  {isExpanded && (
                    <ul className="mt-1.5 flex flex-col gap-1 pl-4" data-verify-pulse-symptoms-list>
                      {symptoms.map((sym, sIdx) => (
                        <li
                          key={`${sym.fingerprint}-${sIdx}`}
                          className="font-mono text-[11.5px] text-ink-2"
                        >
                          [{sym.code_or_status || sym.layer}] {sym.path}: {sym.message}
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              )}
            </div>
          )
        })}
      </div>
    </section>
  )
}
