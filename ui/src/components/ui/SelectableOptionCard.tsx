// D39-2 + D37 Unified Selectable Option Card primitive.
// Uses explicit `border-2 border-[var(--accent)] bg-surface` + top-right solid `bg-accent-strong text-white` Check badge
// (never Tailwind shadcn hover-gray accent utilities).
import type { ReactNode } from 'react'
import { Check } from 'lucide-react'
import { cn } from '@/lib/utils'

export interface SelectableOptionCardProps {
  selected: boolean
  onClick: () => void
  title: ReactNode
  description?: ReactNode
  icon?: ReactNode
  badge?: ReactNode
  selectedBadge?: string
  compact?: boolean
  disabled?: boolean
  className?: string
  children?: ReactNode
  'data-testid'?: string
  [key: `data-${string}`]: string | boolean | undefined
}

export function SelectableOptionCard({
  selected,
  onClick,
  title,
  description,
  icon,
  badge,
  selectedBadge,
  compact = false,
  disabled = false,
  className,
  children,
  ...rest
}: SelectableOptionCardProps) {
  return (
    <button
      type="button"
      disabled={disabled}
      aria-pressed={selected}
      onClick={onClick}
      className={cn(
        'hx-focus group relative flex flex-col justify-between rounded-[var(--r-card)] text-left transition-all duration-150',
        compact ? 'px-3 py-2.5' : 'p-3.5',
        selected
          ? 'border-2 border-[var(--accent)] bg-surface shadow-[var(--shadow-xs)]'
          : 'border border-line bg-inset/60 text-ink-2 hover:border-line-strong hover:bg-hover',
        disabled ? 'cursor-not-allowed opacity-55' : 'cursor-pointer',
        className,
      )}
      {...rest}
    >
      <div className="flex w-full items-start justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          {icon && (
            <span className={cn('shrink-0', selected ? 'text-ink' : 'text-ink-3 group-hover:text-ink-2')}>
              {icon}
            </span>
          )}
          <span
            className={cn(
              'text-[12.5px] leading-snug',
              selected ? 'font-semibold text-ink' : 'font-medium text-ink-2 group-hover:text-ink',
            )}
          >
            {title}
          </span>
          {badge}
        </div>

        <SelectableCardIndicator selected={selected} selectedBadge={selectedBadge} />
      </div>

      {description && (
        <div className={cn('mt-1.5 text-[11.5px] leading-relaxed', selected ? 'text-ink-2' : 'text-ink-3')}>
          {description}
        </div>
      )}

      {children}
    </button>
  )
}

export function SelectableCardShell({
  selected,
  className,
  children,
}: {
  selected: boolean
  className?: string
  children: ReactNode
}) {
  return (
    <div
      className={cn(
        'group relative flex flex-col justify-between gap-3 rounded-[var(--r-card)] p-3.5 transition-all duration-150',
        selected
          ? 'border-2 border-[var(--accent)] bg-surface shadow-[var(--shadow-xs)]'
          : 'border border-line bg-inset/60 text-ink-2 hover:border-line-strong hover:bg-hover',
        className,
      )}
    >
      {children}
    </div>
  )
}

export function SelectableCardIndicator({
  selected,
  selectedBadge,
}: {
  selected: boolean
  selectedBadge?: string
}) {
  if (selected) {
    return (
      <span className="flex shrink-0 items-center gap-1.5">
        {selectedBadge && (
          <span className="rounded-full bg-inset px-1.5 py-0.5 text-[10px] font-semibold leading-none text-ink-2 ring-1 ring-line">
            {selectedBadge}
          </span>
        )}
        <span
          aria-hidden="true"
          className="grid size-4.5 place-items-center rounded-full bg-accent-strong text-white shadow-[var(--shadow-xs)]"
        >
          <Check className="size-3" strokeWidth={2.75} />
        </span>
      </span>
    )
  }
  return (
    <span
      aria-hidden="true"
      className="mt-0.5 size-4 shrink-0 rounded-full border border-line-strong bg-surface/70 transition-colors group-hover:border-ink-3"
    />
  )
}
