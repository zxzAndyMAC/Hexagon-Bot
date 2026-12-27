// P1-4 + §3.3 Monochrome Restrained Cold-Start Empty State (Codex/Claude Desktop aesthetic).
// Zero blue star icons (`text-accent-ink` removed); centered 36px inverted HexagonLogo + 3 neutral starter chips.
import { useTranslation } from 'react-i18next'
import { ArrowUpRight } from 'lucide-react'
import { HexagonLogo } from '@/components/ui/HexagonLogo'

export function ChatWelcomeState({
  workspaceBound,
  starters,
  onPickStarter,
}: {
  workspaceBound: boolean
  starters: string[]
  onPickStarter: (text: string) => void
}) {
  const { t } = useTranslation()

  return (
    <div data-slot="cold-start" className="my-auto flex flex-col items-center py-8 text-center">
      <HexagonLogo size={36} className="mb-4 shrink-0" />
      <h1 className="text-[21px] font-semibold tracking-[-0.02em] text-ink">
        {t('chat.greetingTitle')}
      </h1>
      <p className="mt-1.5 max-w-[440px] text-[13px] leading-relaxed text-ink-2">
        {t('chat.greetingSubtitle')}
      </p>
      {!workspaceBound && (
        <p
          role="note"
          data-slot="unbound-isolation-notice"
          className="mt-3 max-w-[480px] rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[11.5px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
        >
          {t('chat.unboundIsolationNotice')}
        </p>
      )}
      <div
        className="mt-6 flex flex-wrap justify-center gap-2"
        data-slot="starter-chips"
        data-starter-mode={workspaceBound ? 'bound' : 'unbound'}
      >
        {starters.map((chip, idx) => (
          <button
            key={idx}
            type="button"
            data-starter-chip={idx}
            onClick={() => onPickStarter(chip)}
            className="hx-focus hx-press inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-[var(--r-sm)] bg-surface px-3 text-[12.5px] font-medium text-ink shadow-[var(--shadow-btn)] transition-colors hover:bg-hover"
          >
            <span>{chip}</span>
            <ArrowUpRight className="size-3 shrink-0 text-ink-3" aria-hidden="true" />
          </button>
        ))}
      </div>
    </div>
  )
}
