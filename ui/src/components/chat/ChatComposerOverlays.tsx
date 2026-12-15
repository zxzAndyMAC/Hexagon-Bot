// Extracted @ mention popover, # path popover, and collapsed long-paste capsules for ChatComposer (D40).
import { useTranslation } from 'react-i18next'
import type { Bot, BotId, WorkspaceScope } from '@hexagon/protocol-ts'
import type { PastedSnippet } from '@/lib/markdownComposer'
import { Icon } from '@/components/Icon'
import { FileTypeIcon } from '@/components/FileTypeIcon'
import { Avatar } from '@/components/ui/avatar'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'

export type PathOption =
  | { kind: 'bind_workspace'; id: string }
  | { kind: 'path'; id: string; path: string }

export function ComposerMentionPopover({
  filteredMentions,
  activeMentionIdx,
  recentMentionSplitIndex,
  onHover,
  onPick,
}: {
  filteredMentions: Bot[]
  activeMentionIdx: number
  recentMentionSplitIndex: number
  onHover: (idx: number) => void
  onPick: (botId: BotId, name: string) => void
}) {
  const { t } = useTranslation()
  return (
    <div
      role="listbox"
      data-slot="mention-popover"
      aria-label={t('chat.attachMention')}
      className="absolute bottom-full left-3 z-40 mb-2 w-64 rounded-[12px] border border-line-strong bg-surface p-1.5 opacity-100 shadow-[var(--shadow-overlay)]"
    >
      {filteredMentions.length === 0 ? (
        <div className="px-2.5 py-2 text-[12px] text-ink-3">{t('chat.mentionEmpty')}</div>
      ) : (
        filteredMentions.map((b, idx) => {
          const selected = idx === activeMentionIdx
          return (
            <div key={b.bot_id}>
              <button
                id={`mention-opt-${idx}`}
                role="option"
                aria-selected={selected}
                data-mention-option={b.bot_id}
                type="button"
                onMouseEnter={() => onHover(idx)}
                onClick={() => onPick(b.bot_id, b.display_name)}
                className={[
                  'flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left text-[13px]',
                  selected ? 'bg-hover text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                ].join(' ')}
              >
                <Avatar agentId={b.bot_id} name={b.display_name} size={18} />
                <span className="truncate">@{b.display_name}</span>
              </button>
              {idx === recentMentionSplitIndex && (
                <div className="my-1 border-t border-line-soft" data-slot="mention-recency-divider" />
              )}
            </div>
          )
        })
      )}
      <div className="border-t border-line-soft px-2 pt-1.5 pb-0.5 text-[11px] text-ink-2">
        {t('chat.popoverKeyboardHint')}
      </div>
    </div>
  )
}

export function ComposerPathPopover({
  workspace,
  isTauriMode,
  pathOptions,
  activePathIdx,
  onHover,
  onBindWorkspace,
  onPickPath,
}: {
  workspace: WorkspaceScope
  isTauriMode: boolean
  pathOptions: PathOption[]
  activePathIdx: number
  onHover: (idx: number) => void
  onBindWorkspace: () => void
  onPickPath: (path: string) => void
}) {
  const { t } = useTranslation()
  return (
    <div
      role="listbox"
      data-slot="path-popover"
      aria-label={t('chat.attachPath')}
      className="absolute bottom-full left-3 z-40 mb-2 w-80 rounded-[12px] border border-line-strong bg-surface p-1.5 opacity-100 shadow-[var(--shadow-overlay)]"
    >
      {workspace.kind === 'unbound' ? (
        <div className="flex flex-col gap-2 p-2" data-slot="path-unbound-guide">
          <p className="text-[12px] leading-[1.45] text-ink-2">{t('chat.pathUnboundHint')}</p>
          {!isTauriMode && (
            <p className="text-[11px] text-ink-2" data-slot="path-demo-hint">
              {t('chat.pathDemoModeHint')}
            </p>
          )}
          <button
            id="path-opt-0"
            role="option"
            aria-selected={activePathIdx === 0}
            data-path-bind-dir-btn
            type="button"
            onClick={onBindWorkspace}
            className={[
              'hx-focus flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2.5 text-left text-[12.5px] font-medium text-accent-ink',
              activePathIdx === 0 ? 'bg-hover' : 'hover:bg-hover',
            ].join(' ')}
          >
            <Icon name="folder" size={14} />
            <span>{t('chat.pathBindDirectoryAction')}</span>
          </button>
        </div>
      ) : (
        <>
          {!isTauriMode && (
            <div data-slot="path-demo-hint" className="mb-1 rounded-[var(--r-xs)] bg-inset px-2 py-1 text-[11px] text-ink-2">
              {t('chat.pathDemoModeHint')}
            </div>
          )}
          {pathOptions.length === 0 ? (
            <div className="px-2.5 py-2 text-[12px] text-ink-2">{t('chat.pathBoundEmptyHint')}</div>
          ) : (
            pathOptions.map((opt, idx) => {
              if (opt.kind !== 'path') return null
              const selected = idx === activePathIdx
              return (
                <button
                  key={opt.id}
                  id={`path-opt-${idx}`}
                  role="option"
                  aria-selected={selected}
                  data-path-option={opt.path}
                  type="button"
                  onMouseEnter={() => onHover(idx)}
                  onClick={() => onPickPath(opt.path)}
                  className={[
                    'flex h-8 w-full cursor-pointer items-center gap-2 rounded-[7px] px-2 text-left font-mono text-[12px]',
                    selected ? 'bg-hover text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <FileTypeIcon name={opt.path} kind="file" size={14} />
                  <span className="truncate">{opt.path}</span>
                </button>
              )
            })
          )}
        </>
      )}
      <div className="border-t border-line-soft px-2 pt-1.5 pb-0.5 text-[11px] text-ink-2">
        {t('chat.popoverKeyboardHint')}
      </div>
    </div>
  )
}

export function ComposerPasteCapsules({
  snippets,
  expandedIds,
  onTogglePreview,
  onExpandIntoDraft,
  onRemove,
}: {
  snippets: PastedSnippet[]
  expandedIds: Record<string, boolean>
  onTogglePreview: (id: string) => void
  onExpandIntoDraft: (snippet: PastedSnippet) => void
  onRemove: (id: string) => void
}) {
  const { t } = useTranslation()
  if (snippets.length === 0) return null

  return (
    <div className="flex flex-col gap-1.5" data-slot="composer-paste-capsules">
      {snippets.map((snippet) => {
        const previewOpen = Boolean(expandedIds[snippet.id])
        const lineLabel =
          snippet.lineCount === 1
            ? t('chat.pasteLineOne', { count: snippet.lineCount })
            : t('chat.pasteLineOther', { count: snippet.lineCount })
        const charLabel =
          snippet.charCount === 1
            ? t('chat.countCharOne', { count: snippet.charCount })
            : t('chat.countCharOther', { count: snippet.charCount })
        const kindLabel = snippet.isCode ? t('chat.pasteCodeLabel') : t('chat.pasteTextLabel')
        return (
          <div
            key={snippet.id}
            data-paste-capsule={snippet.id}
            className="rounded-[var(--r-card)] bg-inset shadow-[inset_0_0_0_1px_var(--line)]"
          >
            <div className="flex flex-wrap items-center gap-1.5 px-2.5 py-1.5 text-[12px]">
              <Icon name={snippet.isCode ? 'file-code' : 'file-text'} size={14} className="shrink-0 text-ink-2" />
              <span className="font-medium text-ink">{kindLabel}</span>
              <span className="font-mono text-[11px] text-ink-2 tabular-nums">
                · {lineLabel} · {charLabel}
              </span>
              <div className="ml-auto flex items-center gap-1">
                <Button
                  type="button"
                  size="xs"
                  variant="ghost"
                  data-paste-preview={snippet.id}
                  aria-expanded={previewOpen}
                  onClick={() => onTogglePreview(snippet.id)}
                >
                  <Icon name={previewOpen ? 'chevron-up' : 'chevron-down'} size={12} />
                  <span>{previewOpen ? t('chat.pasteHidePreview') : t('chat.pasteShowPreview')}</span>
                </Button>
                <Button
                  type="button"
                  size="xs"
                  variant="ghost"
                  data-paste-expand={snippet.id}
                  onClick={() => onExpandIntoDraft(snippet)}
                >
                  <Icon name="expand" size={11} />
                  <span>{t('chat.pasteExpandIntoInput')}</span>
                </Button>
                <IconButton
                  label={t('chat.pasteRemove')}
                  size="sm"
                  data-paste-remove={snippet.id}
                  onClick={() => onRemove(snippet.id)}
                >
                  <Icon name="close" size={12} />
                </IconButton>
              </div>
            </div>
            {previewOpen && (
              <div data-paste-preview-body={snippet.id} className="max-h-48 overflow-auto border-t border-line-soft bg-page px-3 py-2">
                <pre className="mono m-0 whitespace-pre-wrap break-words text-[11.5px] leading-[1.5] text-ink">
                  {snippet.text}
                </pre>
              </div>
            )}
          </div>
        )
      })}
    </div>
  )
}
