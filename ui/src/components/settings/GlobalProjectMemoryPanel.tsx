// Wave 3.4A Dual-Layer Global / Project Memory Editor Card for Settings -> Storage & Memory.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Brain, Check, Edit3, Pin, PinOff, Plus, Search, Trash2, X } from 'lucide-react'
import type { MemoryEntry, MemoryScope, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { toastUndo } from '@/toast'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Badge } from '@/components/ui/badge'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { StyledSelect } from '@/components/ui/native-select'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'

export function GlobalProjectMemoryPanel() {
  const { t } = useTranslation()
  const memories = useAppStore((s) => s.memories)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const refreshMemories = useAppStore((s) => s.refreshMemories)
  const upsertMemory = useAppStore((s) => s.upsertMemory)
  const toggleMemoryPinned = useAppStore((s) => s.toggleMemoryPinned)
  const deleteMemory = useAppStore((s) => s.deleteMemory)
  const undoDeleteMemory = useAppStore((s) => s.undoDeleteMemory)

  const [layer, setLayer] = useState<'global' | 'project'>('global')
  const [selectedScopeId, setSelectedScopeId] = useState<WorkspaceScopeId>(
    boundWorkspaces[0]?.scope_id ?? '',
  )
  const [search, setSearch] = useState('')
  const [newText, setNewText] = useState('')
  const [editingId, setEditingId] = useState<string | null>(null)
  const [editDraft, setEditDraft] = useState('')
  const sectionRef = useRef<HTMLElement | null>(null)
  const newMemoryInputRef = useRef<HTMLInputElement | null>(null)

  useEffect(() => {
    void refreshMemories(null)
  }, [refreshMemories])

  useEffect(() => {
    const node = sectionRef.current
    if (!node) return
    const onCancelInline = () => {
      setEditingId(null)
    }
    node.addEventListener('hex:cancel-inline-edit', onCancelInline)
    return () => {
      node.removeEventListener('hex:cancel-inline-edit', onCancelInline)
    }
  }, [])

  const effectiveScopeId = boundWorkspaces.some((ws) => ws.scope_id === selectedScopeId)
    ? selectedScopeId
    : (boundWorkspaces[0]?.scope_id ?? '')

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase()
    return memories
      .filter((m) => {
        if (layer === 'global') {
          if (m.scope.kind !== 'user_preference') return false
        } else {
          if (m.scope.kind !== 'workspace') return false
          if (effectiveScopeId && m.scope.scope_id !== effectiveScopeId) return false
        }
        if (q && !m.content.toLowerCase().includes(q)) return false
        return true
      })
      .sort((a, b) => Number(b.pinned) - Number(a.pinned) || b.updated_at_ms - a.updated_at_ms)
  }, [memories, layer, effectiveScopeId, search])

  const handleAdd = async () => {
    const content = newText.trim()
    if (!content) return
    const scope: MemoryScope =
      layer === 'global'
        ? { kind: 'user_preference' }
        : { kind: 'workspace', scope_id: effectiveScopeId }
    if (layer === 'project' && !effectiveScopeId) return
    await upsertMemory(scope, layer === 'global' ? 'preference' : 'convention', content, false)
    setNewText('')
  }

  const handleSaveEdit = async (entry: MemoryEntry) => {
    const content = editDraft.trim()
    if (!content) return
    await upsertMemory(entry.scope, entry.kind, content, entry.pinned, entry.memory_id)
    setEditingId(null)
    setEditDraft('')
  }

  const handleDelete = async (entry: MemoryEntry) => {
    const ok = await deleteMemory(entry.memory_id)
    if (ok) {
      toastUndo(t('storage.memoryDeletedToast'), t('storage.memoryUndoBtn'), () =>
        undoDeleteMemory(entry.memory_id),
      )
    }
  }

  return (
    <section
      ref={sectionRef}
      data-slot="global-project-memory-panel"
      aria-label={t('storage.memoryTitle')}
      className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <Brain className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
          <h3 className="truncate text-[13.5px] font-semibold text-ink">{t('storage.memoryTitle')}</h3>
        </div>
        <Segmented
          value={layer}
          onValueChange={(v) => setLayer(v as 'global' | 'project')}
          aria-label={t('storage.memoryTitle')}
        >
          <SegmentedItem value="global" data-memory-layer="global">
            {t('storage.memoryGlobalTab')}
          </SegmentedItem>
          <SegmentedItem value="project" data-memory-layer="project">
            {t('storage.memoryProjectTab')}
          </SegmentedItem>
        </Segmented>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-[180px] flex-1">
          <Input
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder={t('storage.memorySearchPlaceholder')}
            aria-label={t('storage.memorySearchPlaceholder')}
            data-memory-search-input
            leading={<Search className="size-3.5 text-ink-3" />}
            className="h-8 text-[12px]"
          />
        </div>
        {layer === 'project' && boundWorkspaces.length > 0 && (
          <div className="w-[180px]">
            <StyledSelect
              aria-label={t('storage.memoryProjectScope')}
              size="xs"
              value={effectiveScopeId}
              onValueChange={(v) => setSelectedScopeId(v)}
              options={boundWorkspaces.map((ws) => ({
                value: ws.scope_id,
                label: readableWorkspaceName(ws, t('chat.workspaceBoundLabel')),
              }))}
            />
          </div>
        )}
      </div>

      <div className="flex flex-col gap-1">
        <div className="flex items-center gap-2">
          <div className="relative flex-1">
            <Input
              ref={newMemoryInputRef}
              value={newText}
              onChange={(e) => setNewText(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                  e.preventDefault()
                  void handleAdd()
                }
              }}
              placeholder={t('storage.memoryAddPlaceholder')}
              aria-label={t('storage.memoryAddPlaceholder')}
              data-memory-add-input
              disabled={layer === 'project' && !effectiveScopeId}
              className="h-8 flex-1 pr-8 text-[12px]"
            />
            <VoiceDictationControl
              id={`global-project-memory-${layer}`}
              variant="compact-inline"
              value={newText}
              onChange={setNewText}
              inputRef={newMemoryInputRef}
              disabled={layer === 'project' && !effectiveScopeId}
            />
          </div>
          <Button
            size="xs"
            variant="default"
            data-memory-add-btn
            disabled={!newText.trim() || (layer === 'project' && !effectiveScopeId)}
            onClick={() => void handleAdd()}
          >
            <Plus className="size-3" />
            <span className="truncate">{t('common.add')}</span>
          </Button>
        </div>
      </div>

      {filtered.length === 0 ? (
        <div className="rounded-[var(--r-sm)] bg-inset px-3 py-4 text-center text-[12px] text-ink-3">
          {t('storage.memoryEmpty')}
        </div>
      ) : (
        <div
          data-slot="memory-list"
          className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          {filtered.map((entry) => {
            const isEditing = editingId === entry.memory_id
            return (
              <div
                key={entry.memory_id}
                data-memory-row={entry.memory_id}
                className="flex items-center justify-between gap-2 px-3 py-2 text-[12px]"
              >
                {isEditing ? (
                  <div
                    data-inline-edit-active="true"
                    className="flex min-w-0 flex-1 items-center gap-1.5"
                  >
                    <Input
                      value={editDraft}
                      onChange={(e) => setEditDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                          e.preventDefault()
                          void handleSaveEdit(entry)
                        } else if (e.key === 'Escape') {
                          e.preventDefault()
                          e.stopPropagation()
                          setEditingId(null)
                        }
                      }}
                      data-memory-edit-input={entry.memory_id}
                      className="h-7 flex-1 text-[12px]"
                    />
                    <IconButton
                      size="sm"
                      label={t('common.save')}
                      data-memory-save-edit={entry.memory_id}
                      onClick={() => void handleSaveEdit(entry)}
                    >
                      <Check className="size-3.5" />
                    </IconButton>
                    <IconButton size="sm" label={t('common.cancel')} onClick={() => setEditingId(null)}>
                      <X className="size-3.5" />
                    </IconButton>
                  </div>
                ) : (
                  <>
                    <div className="flex min-w-0 flex-1 items-center gap-2">
                      {entry.pinned && (
                        <Badge variant="neutral" className="shrink-0">
                          {t('projects.pinned')}
                        </Badge>
                      )}
                      <span className="min-w-0 flex-1 truncate text-ink" title={entry.content}>
                        {entry.content}
                      </span>
                    </div>
                    <div className="flex shrink-0 items-center gap-0.5">
                      <IconButton
                        size="sm"
                        label={entry.pinned ? t('projects.unpin') : t('projects.pin')}
                        data-memory-pin-btn={entry.memory_id}
                        onClick={() => void toggleMemoryPinned(entry.memory_id, !entry.pinned)}
                      >
                        {entry.pinned ? <PinOff className="size-3" /> : <Pin className="size-3" />}
                      </IconButton>
                      <IconButton
                        size="sm"
                        label={t('common.edit')}
                        data-memory-edit-btn={entry.memory_id}
                        onClick={() => {
                          setEditingId(entry.memory_id)
                          setEditDraft(entry.content)
                        }}
                      >
                        <Edit3 className="size-3" />
                      </IconButton>
                      <IconButton
                        size="sm"
                        label={t('common.delete')}
                        data-memory-delete-btn={entry.memory_id}
                        onClick={() => void handleDelete(entry)}
                      >
                        <Trash2 className="size-3 text-red-ink" />
                      </IconButton>
                    </div>
                  </>
                )}
              </div>
            )
          })}
        </div>
      )}
    </section>
  )
}
