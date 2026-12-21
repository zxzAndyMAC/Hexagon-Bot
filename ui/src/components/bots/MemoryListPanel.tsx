// Reusable Dual-Layer & Group Memory List Panel (StyledSelect, D37 neutral badges, 5s Toast Undo).
import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  MEMORY_UNDO_WINDOW_MS,
  type MemoryEntry,
  type MemoryKind,
  type MemoryScope,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { toastOk, toastUndo } from '@/toast'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'

export function MemoryListPanel({
  entries,
  scope,
  emptyHint,
}: {
  entries: MemoryEntry[]
  scope: MemoryScope | null
  emptyHint?: string
}) {
  const { t } = useTranslation()
  const upsertMemory = useAppStore((s) => s.upsertMemory)
  const toggleMemoryPinned = useAppStore((s) => s.toggleMemoryPinned)
  const deleteMemory = useAppStore((s) => s.deleteMemory)
  const undoDeleteMemory = useAppStore((s) => s.undoDeleteMemory)
  const dedupeMemories = useAppStore((s) => s.dedupeMemories)

  const [newContent, setNewContent] = useState('')
  const [newKind, setNewKind] = useState<MemoryKind>('convention')
  const [editingId, setEditingId] = useState<string | null>(null)
  const [editingText, setEditingText] = useState('')
  const newContentRef = useRef<HTMLInputElement | null>(null)

  const handleAdd = async () => {
    if (!scope || !newContent.trim()) return
    await upsertMemory(scope, newKind, newContent, false)
    setNewContent('')
  }

  const handleDelete = async (entry: MemoryEntry) => {
    const ok = await deleteMemory(entry.memory_id)
    if (!ok) return
    toastUndo(
      t('bots.memoryDeletedToast'),
      t('common.undo'),
      async () => {
        await undoDeleteMemory(entry.memory_id)
        toastOk(t('bots.memoryRestoredToast'))
      },
      MEMORY_UNDO_WINDOW_MS,
    )
  }

  const kindLabel = (k: MemoryKind) => {
    if (k === 'pitfall') return t('bots.memoryKindPitfall')
    if (k === 'convention') return t('bots.memoryKindConvention')
    if (k === 'recipe') return t('bots.memoryKindRecipe')
    return t('bots.memoryKindPreference')
  }

  if (!scope) {
    return <p className="text-[12.5px] text-ink-3">{emptyHint}</p>
  }

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="w-36">
          <StyledSelect
            aria-label={t('bots.memoryAddButton')}
            size="sm"
            value={newKind}
            onValueChange={(v) => setNewKind(v as MemoryKind)}
            options={[
              { value: 'convention', label: t('bots.memoryKindConvention') },
              { value: 'pitfall', label: t('bots.memoryKindPitfall') },
              { value: 'recipe', label: t('bots.memoryKindRecipe') },
              { value: 'preference', label: t('bots.memoryKindPreference') },
            ]}
          />
        </div>
        <div className="relative min-w-[200px] flex-1">
          <Input
            ref={newContentRef}
            value={newContent}
            onChange={(e) => setNewContent(e.target.value)}
            placeholder={t('bots.memoryAddPlaceholder')}
            aria-label={t('bots.memoryAddPlaceholder')}
            className="h-8 pr-8 text-[12.5px]"
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                void handleAdd()
              }
            }}
          />
          <VoiceDictationControl
            id={`memory-list-${scope.kind}`}
            variant="compact-inline"
            value={newContent}
            onChange={setNewContent}
            inputRef={newContentRef}
          />
        </div>
        <Button size="sm" variant="primary" disabled={!newContent.trim()} onClick={() => void handleAdd()}>
          <Icon name="plus" size={13} />
          {t('bots.memoryAddButton')}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={entries.length < 2}
          data-memory-dedupe-btn
          onClick={() =>
            void dedupeMemories({
              workspace_scope_id: scope.kind === 'workspace' ? scope.scope_id : null,
              bot_id: scope.kind === 'bot_experience' ? scope.bot_id : null,
              dry_run: false,
            })
          }
        >
          {t('bots.memoryDedupeButton')}
        </Button>
      </div>

      {entries.length === 0 ? (
        <div className="rounded-[var(--r-sm)] bg-inset px-3 py-4 text-center text-[12.5px] text-ink-3">
          {t('bots.memoryEmpty')}
        </div>
      ) : (
        <ul className="flex flex-col divide-y divide-line-soft rounded-[var(--r-sm)] bg-inset">
          {entries.map((m) => {
            const isEditing = editingId === m.memory_id
            return (
              <li
                key={m.memory_id}
                data-memory-item={m.memory_id}
                className="flex flex-col gap-1.5 px-3 py-2.5"
              >
                <div className="flex flex-wrap items-center gap-1.5">
                  <Badge variant="neutral">
                    {m.source === 'manual' ? t('bots.memorySourceManual') : t('bots.memorySourceAuto')}
                  </Badge>
                  <Badge variant="line">{kindLabel(m.kind)}</Badge>
                  {m.pinned && (
                    <Badge variant="neutral">
                      <Dot tone="on" />
                      {t('bots.memoryPinned')}
                    </Badge>
                  )}
                  <div className="ml-auto flex items-center gap-1">
                    <Button
                      size="xs"
                      variant="ghost"
                      onClick={() => void toggleMemoryPinned(m.memory_id, !m.pinned)}
                    >
                      {m.pinned ? t('bots.memoryUnpin') : t('bots.memoryPin')}
                    </Button>
                    <IconButton
                      label={t('common.edit')}
                      size="sm"
                      onClick={() => {
                        setEditingId(m.memory_id)
                        setEditingText(m.content)
                      }}
                    >
                      <Icon name="edit" size={13} />
                    </IconButton>
                    <IconButton
                      label={t('common.delete')}
                      size="sm"
                      data-delete-memory={m.memory_id}
                      onClick={() => void handleDelete(m)}
                    >
                      <Icon name="trash" size={13} />
                    </IconButton>
                  </div>
                </div>

                {isEditing ? (
                  <div className="flex items-center gap-2">
                    <Input
                      value={editingText}
                      onChange={(e) => setEditingText(e.target.value)}
                      className="h-8 flex-1 text-[12.5px]"
                    />
                    <Button
                      size="xs"
                      variant="primary"
                      onClick={async () => {
                        await upsertMemory(m.scope, m.kind, editingText, m.pinned, m.memory_id)
                        setEditingId(null)
                      }}
                    >
                      {t('common.save')}
                    </Button>
                    <Button size="xs" variant="ghost" onClick={() => setEditingId(null)}>
                      {t('common.cancel')}
                    </Button>
                  </div>
                ) : (
                  <p className="text-[13px] leading-[1.5] text-ink">{m.content}</p>
                )}
              </li>
            )
          })}
        </ul>
      )}
    </div>
  )
}
