// View 2: Bots & Groups Workspace (interaction.md §3.2).
// - Persistent top AI one-sentence Describe-to-Assemble bar (mod+G)
// - Master-Detail: left 260px Groups/Bots list; right strictly 3 flat cards for Bot detail
//   (1. Identity & Soul with AI polish, 2. Ordered Fallback Chain with drag + Alt+↑/↓ + aria-live,
//    3. Dual-layer Memory with Workspace > Global precedence & 5s Toast Undo)
// - Group detail: member chip pool, 3 routing modes (smart_route / mention_only / lead_bot), shared memory.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  MEMORY_UNDO_WINDOW_MS,
  type BotId,
  type FallbackSlot,
  type GroupPolicy,
  type MemoryEntry,
  type MemoryKind,
  type MemoryScope,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { bindingFor } from '@/keymap'
import { toastOk, toastUndo } from '@/toast'
import { iconKeyForBackend } from '@/providerIcons'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Avatar } from '@/components/ui/avatar'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Field, Input, Textarea } from '@/components/ui/input'
import { NativeSelect } from '@/components/ui/native-select'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { ShortcutKbd } from '@/components/ui/kbd'
import { InlineError } from '@/components/ui/inline-error'
import { Empty } from '@/components/ui/empty'

function MemoryListPanel({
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

  const [newContent, setNewContent] = useState('')
  const [newKind, setNewKind] = useState<MemoryKind>('convention')
  const [editingId, setEditingId] = useState<string | null>(null)
  const [editingText, setEditingText] = useState('')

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
        <div className="w-32">
          <NativeSelect
            aria-label={t('bots.memoryAddButton')}
            value={newKind}
            onChange={(e) => setNewKind(e.target.value as MemoryKind)}
            className="h-8 text-[12px]"
          >
            <option value="convention">{t('bots.memoryKindConvention')}</option>
            <option value="pitfall">{t('bots.memoryKindPitfall')}</option>
            <option value="recipe">{t('bots.memoryKindRecipe')}</option>
            <option value="preference">{t('bots.memoryKindPreference')}</option>
          </NativeSelect>
        </div>
        <div className="min-w-[200px] flex-1">
          <Input
            value={newContent}
            onChange={(e) => setNewContent(e.target.value)}
            placeholder={t('bots.memoryAddPlaceholder')}
            aria-label={t('bots.memoryAddPlaceholder')}
            className="h-8 text-[12.5px]"
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault()
                void handleAdd()
              }
            }}
          />
        </div>
        <Button size="sm" variant="primary" disabled={!newContent.trim()} onClick={() => void handleAdd()}>
          <Icon name="plus" size={13} />
          {t('bots.memoryAddButton')}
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
                  <Badge variant={m.source === 'manual' ? 'info' : 'neutral'}>
                    {m.source === 'manual' ? t('bots.memorySourceManual') : t('bots.memorySourceAuto')}
                  </Badge>
                  <Badge variant="line">{kindLabel(m.kind)}</Badge>
                  {m.pinned && <Badge variant="ok">{t('bots.memoryPinned')}</Badge>}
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

export function BotsGroupsView() {
  const { t } = useTranslation()
  const bots = useAppStore((s) => s.bots)
  const groups = useAppStore((s) => s.groups)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const backends = useAppStore((s) => s.backends)
  const memories = useAppStore((s) => s.memories)
  const snapshots = useAppStore((s) => s.snapshots)
  const sessions = useAppStore((s) => s.sessions)
  const activeSessionId = useAppStore((s) => s.activeSessionId)

  const selectedBotId = useAppStore((s) => s.selectedBotId)
  const selectedGroupId = useAppStore((s) => s.selectedGroupId)
  const selectBot = useAppStore((s) => s.selectBot)
  const selectGroup = useAppStore((s) => s.selectGroup)

  const composeDraft = useAppStore((s) => s.composeDraft)
  const composeDraftId = useAppStore((s) => s.composeDraftId)
  const composeLoading = useAppStore((s) => s.composeLoading)
  const composeCancelling = useAppStore((s) => s.composeCancelling)
  const composeCancelled = useAppStore((s) => s.composeCancelled)
  const composeError = useAppStore((s) => s.composeError)
  const startComposeDraft = useAppStore((s) => s.startComposeDraft)
  const updateComposeDraft = useAppStore((s) => s.updateComposeDraft)
  const confirmComposeDraft = useAppStore((s) => s.confirmComposeDraft)
  const cancelComposeDraft = useAppStore((s) => s.cancelComposeDraft)

  const soulPolishPreview = useAppStore((s) => s.soulPolishPreview)
  const saveBotIdentityAndSoul = useAppStore((s) => s.saveBotIdentityAndSoul)
  const polishBotSoul = useAppStore((s) => s.polishBotSoul)
  const clearSoulPolishPreview = useAppStore((s) => s.clearSoulPolishPreview)
  const saveFallbackChain = useAppStore((s) => s.saveFallbackChain)
  const createManualBot = useAppStore((s) => s.createManualBot)
  const createManualGroup = useAppStore((s) => s.createManualGroup)
  const saveGroup = useAppStore((s) => s.saveGroup)
  const createNewSession = useAppStore((s) => s.createNewSession)

  const [composePrompt, setComposePrompt] = useState('')
  const composeInputRef = useRef<HTMLInputElement>(null)

  const selectedBot = bots.find((b) => b.bot_id === selectedBotId) ?? null
  const selectedGroup = groups.find((g) => g.group_id === selectedGroupId) ?? null

  const [nameDraft, setNameDraft] = useState(selectedBot?.display_name ?? '')
  const [soulDraft, setSoulDraft] = useState(selectedBot?.soul.markdown ?? '')
  const [memoryLayer, setMemoryLayer] = useState<'workspace' | 'global'>('workspace')
  const [fallbackAnnouncement, setFallbackAnnouncement] = useState('')
  const [dragIdx, setDragIdx] = useState<number | null>(null)
  const [newSlotBackendId, setNewSlotBackendId] = useState(backends[0]?.backend_id ?? 'claude-code')

  useEffect(() => {
    if (selectedBot) {
      setNameDraft(selectedBot.display_name)
      setSoulDraft(selectedBot.soul.markdown)
    }
  }, [selectedBot?.bot_id, selectedBot?.soul.soul_rev, selectedBot?.display_name])

  const activeWorkspaceScope = useMemo(() => {
    const activeSnap = activeSessionId ? snapshots[activeSessionId] : undefined
    if (activeSnap && activeSnap.summary.workspace.kind !== 'unbound') {
      return activeSnap.summary.workspace
    }
    const anyBound = sessions.find((s) => s.workspace.kind !== 'unbound')
    return anyBound ? anyBound.workspace : null
  }, [activeSessionId, snapshots, sessions])

  const currentChain = useMemo(() => {
    if (!selectedBot) return null
    return fallbackChains.find((c) => c.chain_id === selectedBot.fallback_chain_id) ?? fallbackChains[0] ?? null
  }, [selectedBot, fallbackChains])

  const soulDirty = Boolean(
    selectedBot && (nameDraft !== selectedBot.display_name || soulDraft !== selectedBot.soul.markdown),
  )
  const estimatedSoulTokens = Math.max(1, Math.ceil(soulDraft.trim().length / 4))

  const reorderSlot = async (fromIdx: number, toIdx: number) => {
    if (!currentChain) return
    if (toIdx < 0 || toIdx >= currentChain.slots.length || fromIdx === toIdx) return
    const next = [...currentChain.slots]
    const [moved] = next.splice(fromIdx, 1)
    next.splice(toIdx, 0, moved)
    const label = `${moved.backend_id} (${moved.model_id})`
    setFallbackAnnouncement(
      t('bots.fallbackReordered', { name: label, pos: toIdx + 1, total: next.length }),
    )
    await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
  }

  const toggleSlotEnabled = async (idx: number) => {
    if (!currentChain) return
    const next: FallbackSlot[] = currentChain.slots.map((s, i) =>
      i === idx
        ? { ...s, health: s.health.kind === 'disabled' ? { kind: 'ready' } : { kind: 'disabled' } }
        : s,
    )
    await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
  }

  const removeSlot = async (idx: number) => {
    if (!currentChain || currentChain.slots.length <= 1) return
    const next = currentChain.slots.filter((_, i) => i !== idx)
    await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
  }

  const addSlot = async () => {
    if (!currentChain) return
    const targetBackend = backends.find((b) => b.backend_id === newSlotBackendId) ?? backends[0]
    if (!targetBackend) return
    const next: FallbackSlot[] = [
      ...currentChain.slots,
      {
        backend_id: targetBackend.backend_id,
        model_id: targetBackend.available_models[0] ?? 'default',
        effort: 'medium',
        permission_profile: 'standard_workspace',
        health: { kind: 'ready' },
      },
    ]
    await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
  }

  const workspaceMemories = useMemo(() => {
    if (!activeWorkspaceScope || activeWorkspaceScope.kind === 'unbound') return []
    return memories.filter(
      (m) => m.scope.kind === 'workspace' && m.scope.scope_id === activeWorkspaceScope.scope_id,
    )
  }, [memories, activeWorkspaceScope])

  const globalMemories = useMemo(() => {
    if (!selectedBot) return memories.filter((m) => m.scope.kind === 'user_preference')
    return memories.filter(
      (m) =>
        m.scope.kind === 'user_preference' ||
        (m.scope.kind === 'bot_experience' && m.scope.bot_id === selectedBot.bot_id),
    )
  }, [memories, selectedBot])

  const groupMemories = useMemo(() => {
    if (!selectedGroup) return []
    return memories.filter(
      (m) => m.scope.kind === 'group_convention' && m.scope.group_id === selectedGroup.group_id,
    )
  }, [memories, selectedGroup])

  const updateGroupPolicy = async (policy: GroupPolicy) => {
    if (!selectedGroup) return
    await saveGroup(selectedGroup.group_id, selectedGroup.display_name, selectedGroup.member_bot_ids, policy)
  }

  const toggleGroupMember = async (botId: BotId) => {
    if (!selectedGroup) return
    const has = selectedGroup.member_bot_ids.includes(botId)
    const nextMembers = has
      ? selectedGroup.member_bot_ids.filter((id) => id !== botId)
      : [...selectedGroup.member_bot_ids, botId]
    if (nextMembers.length === 0) return
    await saveGroup(selectedGroup.group_id, selectedGroup.display_name, nextMembers, selectedGroup.policy)
  }

  return (
    <div data-slot="bots-groups-view" className="flex h-full flex-col overflow-hidden">
      {/* Persistent Top AI One-Sentence Describe-to-Assemble Bar (mod+G) */}
      <header className="shrink-0 border-b border-line bg-surface px-5 py-3">
        <form
          className="flex flex-wrap items-center gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            void startComposeDraft(composePrompt)
          }}
        >
          <div className="min-w-[260px] flex-1">
            <Input
              id="ai-compose-input"
              ref={composeInputRef}
              data-ai-compose-input
              value={composePrompt}
              onChange={(e) => setComposePrompt(e.target.value)}
              placeholder={t('bots.composePlaceholder')}
              aria-label={t('bots.composePlaceholder')}
              leading={<Icon name="sparkle" size={14} className="text-accent-ink" />}
              trailing={<ShortcutKbd binding={bindingFor('aiCreateBotOrGroup')} />}
            />
          </div>
          <Button
            type="submit"
            size="sm"
            variant="primary"
            data-ai-compose-submit
            loading={composeLoading}
            disabled={!composePrompt.trim()}
          >
            {composeLoading ? t('bots.composeGenerating') : t('bots.composeAction')}
          </Button>
          {(composeLoading || composeDraftId !== null) && (
            <Button
              type="button"
              size="sm"
              variant="ghost"
              data-compose-cancel-bar
              loading={composeCancelling}
              onClick={() => void cancelComposeDraft()}
            >
              <Icon name="close" size={13} />
              {t('bots.composeCancel')}
            </Button>
          )}
          <Button
            size="sm"
            variant="ghost"
            onClick={() => void createManualBot(t('bots.newBot'))}
          >
            <Icon name="plus" size={13} />
            {t('bots.newBot')}
          </Button>
          <Button
            size="sm"
            variant="ghost"
            onClick={() => void createManualGroup(t('bots.newGroup'))}
          >
            <Icon name="users" size={13} />
            {t('bots.newGroup')}
          </Button>
        </form>

        {composeError && (
          <div className="mt-2.5" data-slot="compose-error">
            <InlineError title={composeError.message} code={composeError.code} />
          </div>
        )}

        {composeCancelled && !composeDraft && !composeLoading && !composeError && (
          <div
            role="status"
            data-slot="compose-cancelled-notice"
            className="mt-2.5 flex items-center gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2"
          >
            <Badge variant="neutral">{t('bots.composeCancelledBadge')}</Badge>
            <span>{t('bots.composeCancelledNotice')}</span>
          </div>
        )}

        {/* Streamable Editable AI Assembly Draft Card */}
        {composeDraft && (
          <Card
            surface="raised"
            data-slot="compose-draft-card"
            className="mt-3 gap-3 p-4"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Icon name="sparkle" size={15} className="text-accent-ink" />
                <span className="text-[13.5px] font-semibold text-ink">{t('bots.composeTitle')}</span>
                <Badge
                  variant={composeDraft.ready_backend_count > 0 ? 'ok' : 'neutral'}
                  data-compose-ready-count={composeDraft.ready_backend_count}
                >
                  {t('bots.composeReadyBackends', { count: composeDraft.ready_backend_count })}
                </Badge>
              </div>
              {/* Render verbatim rationale from daemon without inferring draft provenance or billing. */}
              <span className="text-[12px] text-ink-2" data-compose-rationale>
                {composeDraft.rationale}
              </span>
            </div>

            {composeDraft.bots[0] && (
              <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                <Field label={t('bots.displayName')}>
                  <Input
                    data-compose-draft-name
                    value={composeDraft.bots[0].display_name}
                    onChange={(e) => {
                      const nextBots = [...composeDraft.bots]
                      nextBots[0] = { ...nextBots[0], display_name: e.target.value }
                      updateComposeDraft({ ...composeDraft, bots: nextBots })
                    }}
                  />
                </Field>
                <Field label={t('bots.soulLabel')}>
                  <Textarea
                    rows={3}
                    data-compose-draft-soul
                    value={composeDraft.bots[0].soul_markdown}
                    onChange={(e) => {
                      const nextBots = [...composeDraft.bots]
                      nextBots[0] = { ...nextBots[0], soul_markdown: e.target.value }
                      updateComposeDraft({ ...composeDraft, bots: nextBots })
                    }}
                  />
                </Field>
              </div>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-1.5 text-[12px] text-ink-2">
                {(composeDraft.bots[0]?.recommended_slots ?? []).map((s, idx) => (
                  <Badge key={`${s.backend_id}-${idx}`} variant="line">
                    #{idx + 1} {s.backend_id} · {s.model_id}
                  </Badge>
                ))}
              </div>
              <div className="flex items-center gap-2">
                <Button
                  size="sm"
                  variant="ghost"
                  data-compose-cancel
                  loading={composeCancelling}
                  onClick={() => void cancelComposeDraft()}
                >
                  {t('bots.composeCancel')}
                </Button>
                <Button
                  size="sm"
                  variant="primary"
                  data-compose-confirm
                  disabled={!composeDraft.complete || composeCancelling}
                  onClick={() => void confirmComposeDraft(true)}
                >
                  <Icon name="check" size={13} />
                  {t('bots.composeConfirmStart')}
                </Button>
              </div>
            </div>
          </Card>
        )}
      </header>

      {/* Master-Detail Body */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* Left Master List (260px) */}
        <aside className="flex w-[260px] shrink-0 flex-col overflow-y-auto border-r border-line bg-page p-3">
          <div className="mb-1.5 px-2 text-[11.5px] font-medium text-ink-3">
            {t('bots.sectionGroups')} ({groups.length})
          </div>
          <div className="mb-4 flex flex-col gap-0.5">
            {groups.map((g) => {
              const active = selectedGroupId === g.group_id
              return (
                <button
                  key={g.group_id}
                  type="button"
                  data-group-item={g.group_id}
                  onClick={() => selectGroup(g.group_id)}
                  className={[
                    'hx-focus flex h-9 cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-left text-[13px]',
                    active ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <Icon name="users" size={14} className="text-ink-2" />
                  <span className="min-w-0 flex-1 truncate">{g.display_name}</span>
                  <span className="font-mono text-[11px] text-ink-3">{g.member_bot_ids.length}</span>
                </button>
              )
            })}
          </div>

          <div className="mb-1.5 px-2 text-[11.5px] font-medium text-ink-3">
            {t('bots.sectionBots')} ({bots.length})
          </div>
          <div className="flex flex-col gap-0.5">
            {bots.map((b) => {
              const active = selectedBotId === b.bot_id
              return (
                <button
                  key={b.bot_id}
                  type="button"
                  data-bot-item={b.bot_id}
                  onClick={() => selectBot(b.bot_id)}
                  className={[
                    'hx-focus flex h-9 cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-left text-[13px]',
                    active ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                  ].join(' ')}
                >
                  <Avatar agentId={b.bot_id} name={b.display_name} size={20} />
                  <span className="min-w-0 flex-1 truncate">{b.display_name}</span>
                  <span className="font-mono text-[11px] text-ink-3">r{b.soul.soul_rev}</span>
                </button>
              )
            })}
          </div>
        </aside>

        {/* Right Detail Panel */}
        <div className="flex-1 overflow-y-auto p-6">
          {selectedBot ? (
            /* Strictly 3 flat cards for Bot detail — zero nested cards */
            <div className="mx-auto flex max-w-[760px] flex-col gap-5" data-slot="bot-detail">
              {/* Card 1: Identity & Soul Markdown Editor */}
              <Card data-bot-card="identity">
                <CardHeader className="flex flex-row items-center justify-between gap-2">
                  <div className="flex items-center gap-2.5">
                    <Avatar agentId={selectedBot.bot_id} name={selectedBot.display_name} size={30} />
                    <div>
                      <CardTitle>{t('bots.cardIdentityTitle')}</CardTitle>
                      <div className="flex items-center gap-2 text-[11.5px] text-ink-3">
                        <span className="font-mono">{t('bots.soulRev', { rev: selectedBot.soul.soul_rev })}</span>
                        <span>·</span>
                        <span className="font-mono tabular-nums">
                          {t('bots.soulTokens', { count: estimatedSoulTokens })}
                        </span>
                        {soulDirty && <Badge variant="warn">{t('common.unsaved')}</Badge>}
                      </div>
                    </div>
                  </div>
                  <Button
                    size="xs"
                    variant="quiet"
                    onClick={() =>
                      void createNewSession(
                        { kind: 'direct_bot', bot_id: selectedBot.bot_id },
                        activeWorkspaceScope ?? { kind: 'unbound' },
                        selectedBot.display_name,
                      )
                    }
                  >
                    <Icon name="message" size={12} />
                    {t('bots.botStartChat')}
                  </Button>
                </CardHeader>
                <CardContent className="flex flex-col gap-3">
                  <Field label={t('bots.displayName')}>
                    <Input value={nameDraft} onChange={(e) => setNameDraft(e.target.value)} />
                  </Field>
                  <Field label={t('bots.soulLabel')}>
                    <Textarea
                      rows={6}
                      className="font-mono text-[12.5px]"
                      value={soulDraft}
                      onChange={(e) => setSoulDraft(e.target.value)}
                    />
                  </Field>

                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      size="xs"
                      onClick={() => void polishBotSoul(selectedBot.bot_id, { kind: 'clarify' })}
                    >
                      <Icon name="wand" size={12} />
                      {t('bots.polishClarify')}
                    </Button>
                    <Button
                      size="xs"
                      onClick={() => void polishBotSoul(selectedBot.bot_id, { kind: 'condense' })}
                    >
                      <Icon name="wand" size={12} />
                      {t('bots.polishCondense')}
                    </Button>
                    <span className="flex-1" />
                    {soulDirty && (
                      <Button
                        size="xs"
                        variant="ghost"
                        onClick={() => {
                          setNameDraft(selectedBot.display_name)
                          setSoulDraft(selectedBot.soul.markdown)
                        }}
                      >
                        {t('common.discard')}
                      </Button>
                    )}
                    <Button
                      size="sm"
                      variant="primary"
                      disabled={!soulDirty}
                      onClick={async () => {
                        const ok = await saveBotIdentityAndSoul(selectedBot.bot_id, nameDraft, soulDraft)
                        if (ok) toastOk(t('common.saved'))
                      }}
                    >
                      {t('bots.saveSoul')}
                    </Button>
                  </div>

                  {soulPolishPreview && soulPolishPreview.bot_id === selectedBot.bot_id && (
                    <div className="rounded-[var(--r-sm)] bg-inset p-3 text-[12.5px]">
                      <div className="mb-1.5 flex items-center justify-between">
                        <span className="font-medium text-ink">
                          {t('bots.polishPreviewTitle', {
                            before: soulPolishPreview.estimated_tokens_before,
                            after: soulPolishPreview.estimated_tokens_after,
                          })}
                        </span>
                        <div className="flex gap-1.5">
                          <Button size="xs" variant="ghost" onClick={clearSoulPolishPreview}>
                            {t('bots.polishDismiss')}
                          </Button>
                          <Button
                            size="xs"
                            variant="primary"
                            onClick={() => {
                              setSoulDraft(soulPolishPreview.proposed_markdown)
                              clearSoulPolishPreview()
                            }}
                          >
                            {t('bots.polishApply')}
                          </Button>
                        </div>
                      </div>
                      <pre className="overflow-x-auto whitespace-pre-wrap font-mono text-[11.5px] text-ink-2">
                        {soulPolishPreview.proposed_markdown}
                      </pre>
                    </div>
                  )}
                </CardContent>
              </Card>

              {/* Card 2: Ordered Multi-Engine Fallback Chain (Drag + Alt+↑/↓ + aria-live="polite") */}
              <Card data-bot-card="fallback">
                <CardHeader>
                  <CardTitle>{t('bots.cardFallbackTitle')}</CardTitle>
                  <p className="text-[12px] text-ink-3">{t('bots.fallbackHint')}</p>
                </CardHeader>
                <CardContent className="flex flex-col gap-3">
                  <div
                    role="status"
                    aria-live="polite"
                    data-fallback-live
                    className="sr-only"
                  >
                    {fallbackAnnouncement}
                  </div>

                  {currentChain && (
                    <ol className="flex flex-col gap-1.5" data-fallback-list>
                      {currentChain.slots.map((slot, idx) => {
                        const total = currentChain.slots.length
                        const healthDot =
                          slot.health.kind === 'ready'
                            ? 'on'
                            : slot.health.kind === 'cooling_down'
                              ? 'warn'
                              : slot.health.kind === 'auth_expired'
                                ? 'err'
                                : 'off'
                        const healthText =
                          slot.health.kind === 'ready'
                            ? t('bots.slotReady')
                            : slot.health.kind === 'cooling_down'
                              ? t('bots.slotCoolingDown')
                              : slot.health.kind === 'auth_expired'
                                ? t('bots.slotAuthExpired')
                                : t('bots.slotDisabled')

                        return (
                          <li
                            key={`${slot.backend_id}-${slot.model_id}-${idx}`}
                            draggable
                            tabIndex={0}
                            data-fallback-slot={idx}
                            data-slot-backend={slot.backend_id}
                            onDragStart={() => setDragIdx(idx)}
                            onDragOver={(e) => e.preventDefault()}
                            onDrop={(e) => {
                              e.preventDefault()
                              if (dragIdx != null) void reorderSlot(dragIdx, idx)
                              setDragIdx(null)
                            }}
                            onKeyDown={(e) => {
                              if (e.altKey && e.key === 'ArrowUp') {
                                e.preventDefault()
                                void reorderSlot(idx, idx - 1)
                              } else if (e.altKey && e.key === 'ArrowDown') {
                                e.preventDefault()
                                void reorderSlot(idx, idx + 1)
                              }
                            }}
                            className="hx-focus flex flex-wrap items-center gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12.5px] shadow-[inset_0_0_0_1px_var(--line-soft)]"
                          >
                            <span className="w-5 font-mono text-[11.5px] font-medium text-ink-3 tabular-nums">
                              #{idx + 1}
                            </span>
                            <ProviderIcon iconKey={iconKeyForBackend(slot.backend_id)} size={16} />
                            <span className="font-medium text-ink">{slot.backend_id}</span>
                            <span className="font-mono text-[11.5px] text-ink-2">{slot.model_id}</span>
                            <Badge variant={slot.health.kind === 'ready' ? 'ok' : slot.health.kind === 'disabled' ? 'neutral' : 'warn'}>
                              <Dot tone={healthDot} />
                              {healthText}
                            </Badge>
                            <div className="ml-auto flex items-center gap-1">
                              <IconButton
                                label={t('bots.fallbackMoveUp')}
                                size="sm"
                                disabled={idx === 0}
                                onClick={() => void reorderSlot(idx, idx - 1)}
                              >
                                <Icon name="arrow-up" size={13} />
                              </IconButton>
                              <IconButton
                                label={t('bots.fallbackMoveDown')}
                                size="sm"
                                disabled={idx === total - 1}
                                onClick={() => void reorderSlot(idx, idx + 1)}
                              >
                                <Icon name="arrow-down" size={13} />
                              </IconButton>
                              <Button
                                size="xs"
                                variant="ghost"
                                onClick={() => void toggleSlotEnabled(idx)}
                              >
                                {slot.health.kind === 'disabled' ? t('bots.fallbackEnable') : t('bots.fallbackDisable')}
                              </Button>
                              <IconButton
                                label={t('bots.fallbackRemoveSlot')}
                                size="sm"
                                disabled={total <= 1}
                                onClick={() => void removeSlot(idx)}
                              >
                                <Icon name="close" size={13} />
                              </IconButton>
                            </div>
                          </li>
                        )
                      })}
                    </ol>
                  )}

                  <div className="flex items-center gap-2 pt-1">
                    <div className="w-56">
                      <NativeSelect
                        aria-label={t('bots.fallbackAddSlot')}
                        value={newSlotBackendId}
                        onChange={(e) => setNewSlotBackendId(e.target.value)}
                        className="h-8 text-[12px]"
                      >
                        {backends.map((b) => (
                          <option key={b.backend_id} value={b.backend_id}>
                            {b.display_name} ({b.available_models[0] ?? 'default'})
                          </option>
                        ))}
                      </NativeSelect>
                    </div>
                    <Button size="sm" onClick={() => void addSlot()}>
                      <Icon name="plus" size={13} />
                      {t('bots.fallbackAddSlot')}
                    </Button>
                  </div>
                </CardContent>
              </Card>

              {/* Card 3: Dual-Layer Memory (Workspace Memory > Global Memory, 5s Toast Undo) */}
              <Card data-bot-card="memory">
                <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2">
                  <div>
                    <CardTitle>{t('bots.cardMemoryTitle')}</CardTitle>
                    <p className="text-[12px] text-ink-3">{t('bots.memoryPrecedence')}</p>
                  </div>
                  <Segmented
                    value={memoryLayer}
                    onValueChange={(v) => setMemoryLayer(v as 'workspace' | 'global')}
                    aria-label={t('bots.cardMemoryTitle')}
                  >
                    <SegmentedItem value="workspace">
                      {t('bots.memoryTabWorkspace')}
                      {activeWorkspaceScope && activeWorkspaceScope.kind !== 'unbound'
                        ? ` (${activeWorkspaceScope.display_name})`
                        : ''}
                    </SegmentedItem>
                    <SegmentedItem value="global">{t('bots.memoryTabGlobal')}</SegmentedItem>
                  </Segmented>
                </CardHeader>
                <CardContent>
                  {memoryLayer === 'workspace' ? (
                    <MemoryListPanel
                      entries={workspaceMemories}
                      scope={
                        activeWorkspaceScope && activeWorkspaceScope.kind !== 'unbound'
                          ? { kind: 'workspace', scope_id: activeWorkspaceScope.scope_id }
                          : null
                      }
                      emptyHint={t('bots.memoryUnboundHint')}
                    />
                  ) : (
                    <MemoryListPanel
                      entries={globalMemories}
                      scope={{ kind: 'bot_experience', bot_id: selectedBot.bot_id }}
                    />
                  )}
                </CardContent>
              </Card>
            </div>
          ) : selectedGroup ? (
            /* Group Detail */
            <div className="mx-auto flex max-w-[760px] flex-col gap-5" data-slot="group-detail">
              <Card>
                <CardHeader className="flex flex-row items-center justify-between gap-2">
                  <div className="flex items-center gap-2.5">
                    <Icon name="users" size={18} className="text-ink-2" />
                    <CardTitle>{selectedGroup.display_name}</CardTitle>
                  </div>
                  <Button
                    size="sm"
                    variant="primary"
                    onClick={() =>
                      void createNewSession(
                        { kind: 'group_chat', group_id: selectedGroup.group_id },
                        activeWorkspaceScope ?? { kind: 'unbound' },
                        selectedGroup.display_name,
                      )
                    }
                  >
                    <Icon name="message" size={13} />
                    {t('bots.groupStartChat')}
                  </Button>
                </CardHeader>
                <CardContent className="flex flex-col gap-4">
                  <div>
                    <div className="mb-2 text-[12.5px] font-medium text-ink">
                      {t('bots.groupMembersTitle')}
                    </div>
                    <div className="flex flex-wrap gap-2">
                      {bots.map((b) => {
                        const active = selectedGroup.member_bot_ids.includes(b.bot_id)
                        return (
                          <Button
                            key={b.bot_id}
                            size="xs"
                            variant={active ? 'primary' : 'default'}
                            onClick={() => void toggleGroupMember(b.bot_id)}
                          >
                            <Avatar agentId={b.bot_id} name={b.display_name} size={18} />
                            <span>{b.display_name}</span>
                            {active && <Icon name="check" size={11} />}
                          </Button>
                        )
                      })}
                    </div>
                  </div>

                  <div>
                    <div className="mb-2 flex items-center justify-between">
                      <span className="text-[12.5px] font-medium text-ink">
                        {t('bots.groupPolicyTitle')}
                      </span>
                      <span className="font-mono text-[11.5px] text-ink-3">
                        {t('bots.groupMaxHops', { count: selectedGroup.policy.max_bot_hops })}
                      </span>
                    </div>

                    <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                      {(
                        [
                          {
                            kind: 'smart_route' as const,
                            title: t('bots.groupRoutingSmart'),
                            desc: t('bots.groupRoutingSmartDesc'),
                          },
                          {
                            kind: 'mention_only' as const,
                            title: t('bots.groupRoutingMention'),
                            desc: t('bots.groupRoutingMentionDesc'),
                          },
                          {
                            kind: 'lead_bot' as const,
                            title: t('bots.groupRoutingLead'),
                            desc: t('bots.groupRoutingLeadDesc'),
                          },
                        ] as const
                      ).map((opt) => {
                        const selected = selectedGroup.policy.routing_mode.kind === opt.kind
                        return (
                          <button
                            key={opt.kind}
                            type="button"
                            data-routing-mode={opt.kind}
                            onClick={() => {
                              const routing_mode =
                                opt.kind === 'smart_route'
                                  ? ({ kind: 'smart_route', max_active_bots: 2 } as const)
                                  : opt.kind === 'mention_only'
                                    ? ({ kind: 'mention_only' } as const)
                                    : ({
                                        kind: 'lead_bot',
                                        lead_bot_id: selectedGroup.member_bot_ids[0] ?? bots[0]?.bot_id ?? 'bot-architect',
                                      } as const)
                              void updateGroupPolicy({ ...selectedGroup.policy, routing_mode })
                            }}
                            className={[
                              'hx-focus flex cursor-pointer flex-col gap-1 rounded-[var(--r-card)] p-3 text-left transition-colors',
                              selected
                                ? 'bg-accent-tint ring-1 ring-primary'
                                : 'bg-inset hover:bg-hover',
                            ].join(' ')}
                          >
                            <span className="text-[13px] font-medium text-ink">{opt.title}</span>
                            <span className="text-[11.5px] text-ink-2">{opt.desc}</span>
                          </button>
                        )
                      })}
                    </div>

                    {selectedGroup.policy.routing_mode.kind === 'lead_bot' && (
                      <div className="mt-3 max-w-xs">
                        <Field label={t('bots.groupLeadBotLabel')}>
                          <NativeSelect
                            value={selectedGroup.policy.routing_mode.lead_bot_id}
                            onChange={(e) =>
                              void updateGroupPolicy({
                                ...selectedGroup.policy,
                                routing_mode: { kind: 'lead_bot', lead_bot_id: e.target.value },
                              })
                            }
                          >
                            {bots
                              .filter((b) => selectedGroup.member_bot_ids.includes(b.bot_id))
                              .map((b) => (
                                <option key={b.bot_id} value={b.bot_id}>
                                  {b.display_name}
                                </option>
                              ))}
                          </NativeSelect>
                        </Field>
                      </div>
                    )}
                  </div>
                </CardContent>
              </Card>

              <Card>
                <CardHeader>
                  <CardTitle>{t('bots.groupSharedMemoryTitle')}</CardTitle>
                </CardHeader>
                <CardContent>
                  <MemoryListPanel
                    entries={groupMemories}
                    scope={{ kind: 'group_convention', group_id: selectedGroup.group_id }}
                  />
                </CardContent>
              </Card>
            </div>
          ) : (
            <Empty icon="bot" title={t('bots.emptySelection')} />
          )}
        </div>
      </div>
    </div>
  )
}
