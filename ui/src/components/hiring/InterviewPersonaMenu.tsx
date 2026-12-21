// Wave 3.5 Interactive Top-Bar Persona Capsule Menu (W35-UX §2.3, <= 140L).
// Switches live interview persona mode (normal / calm / off) without altering Work Soul,
// with capture-phase Escape + outside-click isolation restoring focus to the trigger capsule.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, ChevronDown, Info } from 'lucide-react'
import type { PersonaOverlay } from '@hexagon/protocol-ts'
import { normalizePersonaOverlay } from '@/lib/hiringHelpers'

export type InterviewPersonaMode = 'normal' | 'calm' | 'off'

export interface InterviewPersonaMenuProps {
  persona: PersonaOverlay
  onChange: (next: PersonaOverlay) => void
}

function currentMode(persona: PersonaOverlay): InterviewPersonaMode {
  if (!persona.enabled) return 'off'
  return persona.calm_mode ? 'calm' : 'normal'
}

export function InterviewPersonaMenu({ persona, onChange }: InterviewPersonaMenuProps) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const wrapRef = useRef<HTMLDivElement | null>(null)
  const triggerRef = useRef<HTMLButtonElement | null>(null)

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault()
        e.stopPropagation()
        setOpen(false)
        triggerRef.current?.focus()
      }
    }
    const onDown = (e: MouseEvent) => {
      if (wrapRef.current?.contains(e.target as Node)) return
      setOpen(false)
    }
    window.addEventListener('keydown', onKey, true)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey, true)
      document.removeEventListener('mousedown', onDown)
    }
  }, [open])

  const mode = currentMode(persona)
  const badgeLabel =
    mode === 'calm' ? t('persona.badgeCalm') : mode === 'normal' ? t('persona.badgeOn') : t('persona.badgeOff')

  const selectMode = (nextMode: InterviewPersonaMode) => {
    const next = normalizePersonaOverlay({
      ...persona,
      enabled: nextMode !== 'off',
      calm_mode: nextMode === 'calm',
    })
    onChange(next)
    setOpen(false)
    triggerRef.current?.focus()
  }

  const options: { mode: InterviewPersonaMode; labelKey: string; descKey: string }[] = [
    { mode: 'normal', labelKey: 'persona.modeNormal', descKey: 'persona.modeNormalDesc' },
    { mode: 'calm', labelKey: 'persona.modeCalm', descKey: 'persona.modeCalmDesc' },
    { mode: 'off', labelKey: 'persona.modeOff', descKey: 'persona.modeOffDesc' },
  ]

  return (
    <div ref={wrapRef} className="relative">
      <button
        ref={triggerRef}
        type="button"
        data-hiring-persona-capsule
        data-persona-mode={mode}
        aria-expanded={open}
        aria-haspopup="dialog"
        onClick={() => setOpen((v) => !v)}
        className="hx-focus inline-flex h-6 cursor-pointer items-center gap-1 rounded-full bg-inset px-2 text-[11px] font-medium text-ink-2 ring-1 ring-line-soft transition-colors hover:bg-hover hover:text-ink"
      >
        <span>{badgeLabel}</span>
        <ChevronDown className="size-3 text-ink-3" aria-hidden="true" />
      </button>

      {open && (
        <div
          role="dialog"
          aria-label={t('persona.menuTitle')}
          data-slot="hiring-persona-popover"
          className="hx-reveal absolute top-8 left-0 z-30 flex w-[272px] flex-col gap-1.5 rounded-[var(--r-card)] bg-surface p-2.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
        >
          <div className="px-1 text-[11.5px] font-semibold text-ink">{t('persona.menuTitle')}</div>
          <div className="flex flex-col gap-1">
            {options.map((opt) => {
              const active = opt.mode === mode
              return (
                <button
                  key={opt.mode}
                  type="button"
                  data-hiring-persona-mode={opt.mode}
                  aria-pressed={active}
                  onClick={() => selectMode(opt.mode)}
                  className={[
                    'hx-focus flex w-full cursor-pointer items-start justify-between gap-2 rounded-[var(--r-sm)] px-2 py-1.5 text-left transition-colors',
                    active ? 'bg-hover-2 text-ink ring-1 ring-line-strong' : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <div className="min-w-0 flex-1">
                    <div className="text-[12px] font-medium text-ink">{t(opt.labelKey)}</div>
                    <div className="text-[11px] leading-snug text-ink-3">{t(opt.descKey)}</div>
                  </div>
                  {active && <Check className="mt-0.5 size-3.5 shrink-0 text-ink" aria-hidden="true" />}
                </button>
              )
            })}
          </div>
          <p className="flex items-start gap-1.5 border-t border-line-soft/70 pt-2 text-[10.5px] leading-snug text-ink-3">
            <Info className="mt-0.5 size-3 shrink-0" aria-hidden="true" />
            <span>{t('persona.honestNotice')}</span>
          </p>
        </div>
      )}
    </div>
  )
}
