// Wave 3.4A Composer Slash Command Popover (320px, Built-in & Custom groups, keyboard navigation).
import { useTranslation } from 'react-i18next'
import type { SlashCommandEntry, SlashCommandSource } from '@hexagon/protocol-ts'

const BUILTIN_SLASH_DESC_KEY: Readonly<Record<string, string>> = {
  '/new': 'slash.builtinDesc.new',
  '/clear': 'slash.builtinDesc.clear',
  '/compact': 'slash.builtinDesc.compact',
  '/model': 'slash.builtinDesc.model',
  '/epochs': 'slash.builtinDesc.epochs',
}

function sourceLabelKey(source: SlashCommandSource): string {
  switch (source) {
    case 'builtin':
      return 'slash.sourceBuiltin'
    case 'global_command':
      return 'slash.sourceGlobal'
    case 'workspace_command':
      return 'slash.sourceProject'
    case 'skill':
      return 'slash.sourceSkill'
  }
}

export function ComposerSlashPopover({
  commands,
  activeIdx,
  onHover,
  onPick,
  onManageCustom,
}: {
  commands: SlashCommandEntry[]
  activeIdx: number
  onHover: (idx: number) => void
  onPick: (entry: SlashCommandEntry) => void
  onManageCustom: () => void
}) {
  const { t } = useTranslation()

  const indexed = commands.map((entry, idx) => ({ entry, idx }))
  const builtins = indexed.filter((item) => item.entry.source === 'builtin')
  const customs = indexed.filter((item) => item.entry.source !== 'builtin')

  return (
    <div
      role="listbox"
      data-slot="slash-command-popover"
      aria-label={t('slash.popoverAria')}
      className="absolute bottom-full left-3 z-40 mb-2 w-[320px] rounded-[12px] border border-line-strong bg-surface p-1.5 opacity-100 shadow-[var(--shadow-overlay)]"
    >
      {commands.length === 0 ? (
        <div className="px-2.5 py-2 text-[12px] text-ink-3">{t('slash.empty')}</div>
      ) : (
        <div className="flex max-h-64 flex-col gap-1 overflow-y-auto">
          {builtins.length > 0 && (
            <div data-slash-group="builtin">
              <div className="px-2 pt-1 pb-0.5 text-[10.5px] font-semibold text-ink-3">
                {t('slash.groupBuiltin')}
              </div>
              {builtins.map(({ entry, idx }) => {
                const selected = idx === activeIdx
                const descKey = BUILTIN_SLASH_DESC_KEY[entry.command]
                const localizedDesc = descKey ? t(descKey) : entry.description
                return (
                  <button
                    key={`${entry.source}:${entry.command}`}
                    id={`slash-opt-${idx}`}
                    role="option"
                    aria-selected={selected}
                    data-slash-option={entry.command}
                    type="button"
                    onMouseEnter={() => onHover(idx)}
                    onClick={() => onPick(entry)}
                    className={[
                      'flex w-full cursor-pointer items-center justify-between gap-2 rounded-[7px] px-2 py-1.5 text-left transition-colors',
                      selected ? 'bg-hover text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                    ].join(' ')}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5 truncate font-mono text-[12px]">
                        <span className="font-medium text-ink">{entry.command}</span>
                        {entry.argument_hint && (
                          <span className="truncate text-[11px] text-ink-3">{entry.argument_hint}</span>
                        )}
                      </div>
                      <div className="truncate text-[11px] text-ink-3" title={localizedDesc}>
                        {localizedDesc}
                      </div>
                    </div>
                  </button>
                )
              })}
            </div>
          )}

          {customs.length > 0 && (
            <div data-slash-group="custom" className={builtins.length > 0 ? 'border-t border-line-soft pt-1' : ''}>
              <div className="px-2 pt-0.5 pb-0.5 text-[10.5px] font-semibold text-ink-3">
                {t('slash.groupCustom')}
              </div>
              {customs.map(({ entry, idx }) => {
                const selected = idx === activeIdx
                return (
                  <button
                    key={`${entry.source}:${entry.command}:${entry.content_digest}`}
                    id={`slash-opt-${idx}`}
                    role="option"
                    aria-selected={selected}
                    data-slash-option={entry.command}
                    type="button"
                    onMouseEnter={() => onHover(idx)}
                    onClick={() => onPick(entry)}
                    className={[
                      'flex w-full cursor-pointer items-center justify-between gap-2 rounded-[7px] px-2 py-1.5 text-left transition-colors',
                      selected ? 'bg-hover text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                    ].join(' ')}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1.5 truncate font-mono text-[12px]">
                        <span className="font-medium text-ink">{entry.command}</span>
                        {entry.argument_hint && (
                          <span className="truncate text-[11px] text-ink-3">{entry.argument_hint}</span>
                        )}
                      </div>
                      <div className="truncate text-[11px] text-ink-3" title={entry.description}>
                        {entry.description}
                      </div>
                    </div>
                    <span className="shrink-0 rounded-full bg-inset px-1.5 py-0.5 text-[10px] text-ink-3 ring-1 ring-line-soft">
                      {t(sourceLabelKey(entry.source))}
                    </span>
                  </button>
                )
              })}
            </div>
          )}
        </div>
      )}

      <div className="mt-1 flex items-center justify-between border-t border-line-soft px-2 pt-1.5 pb-0.5">
        <button
          type="button"
          data-slash-manage-link
          onClick={onManageCustom}
          className="hx-focus cursor-pointer text-[11px] font-medium text-accent-ink hover:underline"
        >
          {t('slash.manageCustomLink')} →
        </button>
      </div>
    </div>
  )
}
