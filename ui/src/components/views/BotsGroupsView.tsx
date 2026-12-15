// View 2: Bots & Groups Workspace (interaction.md §3.2; W1-UX-POLISH P1-1 & P1-3).
// - Persistent top AI one-sentence Describe-to-Assemble bar (mod+G) with full multi-member chip
//   selection, inline member name & Soul editing, and recommended routing mode picker
// - Master-Detail: left 260px Groups/Bots list (clean display without r1, hover/context-menu
//   Rename & Delete with 5s undo Toast); right strictly 3 flat cards for Bot detail
//   (1. Identity & Soul with AI polish, 2. Ordered Fallback Chain with human engine names, drag
//    grip, --accent insertion line, Alt+↑/↓ + aria-live, and engine+model slot picker,
//    3. Dual-layer Memory with Workspace > Global precedence & 5s Toast Undo)
// - Group detail: member chip pool, 3 routing modes (smart_route / mention_only / lead_bot), shared memory.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  MEMORY_UNDO_WINDOW_MS,
  type Bot,
  type BotDraft,
  type BotId,
  type ComposeDraftKind,
  type FallbackSlot,
  type Group,
  type GroupId,
  type GroupPolicy,
  type MemoryEntry,
  type MemoryKind,
  type MemoryScope,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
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
import { customAvatarKey } from '@/lib/customAvatars'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { GroupAvatar } from '@/components/ui/GroupAvatar'
import { AvatarSetupDialog } from '@/components/ui/AvatarSetupDialog'
import { SelectableOptionCard } from '@/components/ui/SelectableOptionCard'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { BotCapabilitiesPanel } from './BotCapabilitiesPanel'
import { GroupMembersEditorCard } from './GroupMembersEditorCard'
import { Field, Input, Textarea } from '@/components/ui/input'
import { NativeSelect } from '@/components/ui/native-select'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { ShortcutKbd } from '@/components/ui/kbd'
import { InlineError } from '@/components/ui/inline-error'
import { Empty } from '@/components/ui/empty'
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuTrigger,
} from '@/components/ui/context-menu'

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
  const dedupeMemories = useAppStore((s) => s.dedupeMemories)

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
  const renameBot = useAppStore((s) => s.renameBot)
  const deleteBot = useAppStore((s) => s.deleteBot)
  const restoreBot = useAppStore((s) => s.restoreBot)
  const createManualGroup = useAppStore((s) => s.createManualGroup)
  const renameGroup = useAppStore((s) => s.renameGroup)
  const deleteGroup = useAppStore((s) => s.deleteGroup)
  const restoreGroup = useAppStore((s) => s.restoreGroup)
  const saveGroup = useAppStore((s) => s.saveGroup)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const skillManifests = useAppStore((s) => s.skillManifests)
  const hasWorkspaceSkills = skillManifests.some((sk) => sk.scope.kind === 'workspace')
  const skillBindings = useAppStore((s) => s.skillBindings)
  const skillUpdatingKey = useAppStore((s) => s.skillUpdatingKey)
  const bindBotSkill = useAppStore((s) => s.bindBotSkill)
  const unbindBotSkill = useAppStore((s) => s.unbindBotSkill)
  const setCustomAvatar = useAppStore((s) => s.setCustomAvatar)
  const avatarHashes = useMemo(
    () => [...bots.map((b) => b.avatar?.hash), ...groups.map((g) => g.avatar?.hash)],
    [bots, groups],
  )
  const resolveAvatar = useAvatarResolver(avatarHashes)

  const [avatarDialogTarget, setAvatarDialogTarget] = useState<
    | { mode: 'bot'; entityId: string; entityName: string; colorToken?: string }
    | { mode: 'group'; entityId: string; entityName: string }
    | null
  >(null)

  const [composePrompt, setComposePrompt] = useState('')
  const [composeMode, setComposeMode] = useState<'auto' | ComposeDraftKind>('auto')
  const [composeGroupSize, setComposeGroupSize] = useState<2 | 3>(2)
  const [selectedDraftBotIdx, setSelectedDraftBotIdx] = useState(0)
  const composeInputRef = useRef<HTMLInputElement>(null)
  const slotListRef = useRef<HTMLOListElement>(null)
  const pointerDragRef = useRef<{
    pointerId: number
    fromIdx: number
    startY: number
    active: boolean
    targetIdx: number
  } | null>(null)

  const [renamingTarget, setRenamingTarget] = useState<
    { kind: 'bot'; id: BotId } | { kind: 'group'; id: GroupId } | null
  >(null)
  const [renameDraft, setRenameDraft] = useState('')

  const selectedBot = bots.find((b) => b.bot_id === selectedBotId) ?? null
  const selectedGroup = groups.find((g) => g.group_id === selectedGroupId) ?? null

  const [nameDraft, setNameDraft] = useState(selectedBot?.display_name ?? '')
  const [soulDraft, setSoulDraft] = useState(selectedBot?.soul.markdown ?? '')
  const [memoryLayer, setMemoryLayer] = useState<'workspace' | 'global'>('workspace')
  const [fallbackAnnouncement, setFallbackAnnouncement] = useState('')
  const [dragIdx, setDragIdx] = useState<number | null>(null)
  const [dropIndicatorIdx, setDropIndicatorIdx] = useState<number | null>(null)
  const [newSlotBackendId, setNewSlotBackendId] = useState(backends[0]?.backend_id ?? 'claude-code')
  const [newSlotModelId, setNewSlotModelId] = useState(backends[0]?.available_models[0] ?? 'default')

  useEffect(() => {
    setSelectedDraftBotIdx(0)
  }, [composeDraft?.draft_id])

  useEffect(() => {
    if (selectedBot) {
      setNameDraft(selectedBot.display_name)
      setSoulDraft(selectedBot.soul.markdown)
    }
  }, [selectedBot?.bot_id, selectedBot?.soul.soul_rev, selectedBot?.display_name])

  // Keep add-slot backend & model selectors synchronized with available backends.
  const selectedNewSlotBackend = useMemo(
    () => backends.find((b) => b.backend_id === newSlotBackendId) ?? backends[0] ?? null,
    [backends, newSlotBackendId],
  )
  const newSlotModels = useMemo(
    () =>
      selectedNewSlotBackend && selectedNewSlotBackend.available_models.length > 0
        ? selectedNewSlotBackend.available_models
        : ['default'],
    [selectedNewSlotBackend],
  )

  useEffect(() => {
    if (!selectedNewSlotBackend) return
    if (selectedNewSlotBackend.backend_id !== newSlotBackendId) {
      setNewSlotBackendId(selectedNewSlotBackend.backend_id)
    }
    if (!newSlotModels.includes(newSlotModelId)) {
      setNewSlotModelId(newSlotModels[0])
    }
  }, [selectedNewSlotBackend, newSlotBackendId, newSlotModels, newSlotModelId])

  const backendDisplayName = (backendId: string) =>
    backends.find((b) => b.backend_id === backendId)?.display_name ?? backendId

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
  const soulWordCount = useMemo(() => {
    const trimmed = soulDraft.trim()
    return trimmed ? trimmed.split(/\s+/).length : 0
  }, [soulDraft])

  const computePointerDropTarget = (clientY: number, fallbackIdx: number): number => {
    const items = slotListRef.current?.querySelectorAll<HTMLElement>('[data-fallback-slot]')
    if (!items || items.length === 0) return fallbackIdx
    const rects = [...items].map((el) => el.getBoundingClientRect())
    for (let i = 0; i < rects.length; i += 1) {
      const r = rects[i]
      if (clientY >= r.top && clientY <= r.bottom) return i
      if (clientY < r.top) return i
    }
    return rects.length - 1
  }

  const handleComposeSubmit = () => {
    const trimmed = composePrompt.trim()
    if (!trimmed) return
    const preferredKind: ComposeDraftKind | null = composeMode === 'auto' ? null : composeMode
    const effectivePrompt =
      composeMode === 'group' && composeGroupSize === 3
        ? `${trimmed} (${t('bots.composeGroupSizePromptHint', { count: 3 })})`
        : trimmed
    void startComposeDraft(effectivePrompt, preferredKind)
  }

  const handleAddDraftMember = () => {
    if (!composeDraft) return
    const nextOrdinal = composeDraft.bots.length + 1
    let seq = nextOrdinal
    const existingIds = new Set(composeDraft.bots.map((b) => b.temp_id))
    while (existingIds.has(`tmp-bot-${seq}`)) seq += 1
    const tempId = `tmp-bot-${seq}`
    const defaultName = t('bots.composeDefaultMemberName', { n: nextOrdinal })
    const palette = ['c1', 'c2', 'c3', 'c4', 'c5', 'c6', 'c7', 'c8']
    const colorToken = palette[(nextOrdinal - 1) % palette.length]
    const templateSlots = (composeDraft.bots[0]?.recommended_slots ?? []).map((s) => ({ ...s }))
    const newMember: BotDraft = {
      temp_id: tempId,
      display_name: defaultName,
      color_token: colorToken,
      soul_markdown: t('bots.composeDefaultMemberSoul', { name: defaultName }),
      recommended_slots: templateSlots,
      tool_permissions: { kind: 'standard_workspace' },
    }
    const nextBots = [...composeDraft.bots, newMember]
    const nextGroup = composeDraft.group
      ? {
          ...composeDraft.group,
          member_temp_ids: nextBots.map((b) => b.temp_id),
        }
      : nextBots.length >= 2
        ? {
            display_name: composeDraft.bots[0]?.display_name || t('bots.newGroup'),
            color_token: 'c6',
            policy: {
              routing_mode: { kind: 'smart_route' as const, max_active_bots: 2 },
              max_bot_hops: 3,
            },
            member_temp_ids: nextBots.map((b) => b.temp_id),
          }
        : null
    updateComposeDraft({
      ...composeDraft,
      kind: nextGroup ? 'group' : composeDraft.kind,
      bots: nextBots,
      group: nextGroup,
    })
    setSelectedDraftBotIdx(nextBots.length - 1)
  }

  const handleRemoveDraftMember = (removeIdx: number) => {
    if (!composeDraft || composeDraft.bots.length <= 1) return
    const removed = composeDraft.bots[removeIdx]
    const nextBots = composeDraft.bots.filter((_, i) => i !== removeIdx)
    let nextGroup = composeDraft.group
    if (nextGroup) {
      const nextMemberIds = nextBots.map((b) => b.temp_id)
      const nextRouting =
        nextGroup.policy.routing_mode.kind === 'lead_bot' &&
        nextGroup.policy.routing_mode.lead_bot_id === removed?.temp_id
          ? { kind: 'lead_bot' as const, lead_bot_id: nextBots[0]?.temp_id ?? 'tmp-bot-1' }
          : nextGroup.policy.routing_mode
      nextGroup = {
        ...nextGroup,
        member_temp_ids: nextMemberIds,
        policy: { ...nextGroup.policy, routing_mode: nextRouting },
      }
    }
    updateComposeDraft({
      ...composeDraft,
      bots: nextBots,
      group: nextGroup,
    })
    setSelectedDraftBotIdx((cur) => Math.min(cur, nextBots.length - 1))
  }

  const reorderSlot = async (fromIdx: number, toIdx: number) => {
    if (!currentChain) return
    if (toIdx < 0 || toIdx >= currentChain.slots.length || fromIdx === toIdx) return
    const next = [...currentChain.slots]
    const [moved] = next.splice(fromIdx, 1)
    next.splice(toIdx, 0, moved)
    const label = `${backendDisplayName(moved.backend_id)} (${moved.model_id})`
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
    const targetBackend = selectedNewSlotBackend ?? backends[0]
    if (!targetBackend) return
    const chosenModel = newSlotModelId || targetBackend.available_models[0] || 'default'
    const next: FallbackSlot[] = [
      ...currentChain.slots,
      {
        backend_id: targetBackend.backend_id,
        model_id: chosenModel,
        effort: 'medium',
        permission_profile: 'standard_workspace',
        health: { kind: 'ready' },
      },
    ]
    await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, next)
  }

  const startRename = (target: { kind: 'bot'; id: BotId } | { kind: 'group'; id: GroupId }, currentName: string) => {
    setRenamingTarget(target)
    setRenameDraft(currentName)
  }

  const commitRename = async () => {
    if (!renamingTarget) return
    const trimmed = renameDraft.trim()
    const target = renamingTarget
    setRenamingTarget(null)
    if (!trimmed) return
    const ok =
      target.kind === 'bot'
        ? await renameBot(target.id, trimmed)
        : await renameGroup(target.id, trimmed)
    if (ok) toastOk(t('common.saved'))
  }

  const handleDeleteBot = async (bot: Bot) => {
    const deleted = await deleteBot(bot.bot_id)
    if (!deleted) return
    toastUndo(
      t('bots.botDeletedToast', { name: deleted.display_name }),
      t('common.undo'),
      async () => {
        const restored = await restoreBot(deleted)
        if (restored) toastOk(t('bots.botRestoredToast', { name: restored.display_name }))
      },
      MEMORY_UNDO_WINDOW_MS,
    )
  }

  const handleDeleteGroup = async (group: Group) => {
    const deleted = await deleteGroup(group.group_id)
    if (!deleted) return
    toastUndo(
      t('bots.groupDeletedToast', { name: deleted.display_name }),
      t('common.undo'),
      async () => {
        const restored = await restoreGroup(deleted)
        if (restored) toastOk(t('bots.groupRestoredToast', { name: restored.display_name }))
      },
      MEMORY_UNDO_WINDOW_MS,
    )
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

  const activeDraftBotIdx =
    composeDraft && composeDraft.bots.length > 0
      ? Math.min(selectedDraftBotIdx, composeDraft.bots.length - 1)
      : 0
  const activeDraftBot = composeDraft?.bots[activeDraftBotIdx] ?? null

  return (
    <div data-slot="bots-groups-view" className="flex h-full flex-col overflow-hidden">
      {/* Persistent Top AI One-Sentence Describe-to-Assemble Bar (mod+G) */}
      <header className="shrink-0 border-b border-line bg-surface px-5 py-3">
        <form
          className="flex flex-wrap items-center gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            handleComposeSubmit()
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
          <Segmented
            value={composeMode}
            onValueChange={(v) => {
              if (v === 'auto' || v === 'bot' || v === 'group') setComposeMode(v)
            }}
            aria-label={t('bots.composeModeLabel')}
            data-slot="compose-mode-segmented"
          >
            <SegmentedItem value="auto" data-compose-mode="auto">
              {t('bots.composeModeAuto')}
            </SegmentedItem>
            <SegmentedItem value="bot" data-compose-mode="bot">
              {t('bots.composeModeBot')}
            </SegmentedItem>
            <SegmentedItem value="group" data-compose-mode="group">
              {t('bots.composeModeGroup')}
            </SegmentedItem>
          </Segmented>
          {composeMode === 'group' && (
            <Segmented
              value={String(composeGroupSize)}
              onValueChange={(v) => setComposeGroupSize(v === '3' ? 3 : 2)}
              aria-label={t('bots.composeGroupSizeLabel')}
              data-slot="compose-group-size"
            >
              <SegmentedItem value="2" data-compose-size="2">
                {t('bots.composeGroupSizeOption', { count: 2 })}
              </SegmentedItem>
              <SegmentedItem value="3" data-compose-size="3">
                {t('bots.composeGroupSizeOption', { count: 3 })}
              </SegmentedItem>
            </Segmented>
          )}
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
            <InlineError title={composeError.message} code={composeError.code} details={composeError.details} />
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

        {/* Streamable Editable AI Assembly Draft Card (P1-1: all members + inline edit + routing mode) */}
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
                  {composeDraft.ready_backend_count === 1
                    ? t('bots.composeReadyBackendsOne', { count: composeDraft.ready_backend_count })
                    : t('bots.composeReadyBackends', { count: composeDraft.ready_backend_count })}
                </Badge>
              </div>
              {/* Render verbatim rationale from daemon without inferring draft provenance or billing. */}
              <span className="text-[12px] text-ink-2" data-compose-rationale>
                {composeDraft.rationale}
              </span>
            </div>

            {/* Group metadata & recommended routing mode when composing a group */}
            {composeDraft.group && (
              <div className="flex flex-col gap-2.5 rounded-[var(--r-sm)] bg-inset p-3 shadow-[inset_0_0_0_1px_var(--line-soft)]">
                <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                  <Field label={t('bots.composeGroupName')}>
                    <Input
                      data-compose-draft-group-name
                      value={composeDraft.group.display_name}
                      onChange={(e) =>
                        updateComposeDraft({
                          ...composeDraft,
                          group: composeDraft.group
                            ? { ...composeDraft.group, display_name: e.target.value }
                            : null,
                        })
                      }
                    />
                  </Field>
                  <div className="flex flex-col gap-1.5">
                    <span className="text-[12px] font-medium text-ink-2">
                      {t('bots.composeRoutingLabel')}
                    </span>
                    <div className="flex flex-wrap gap-1.5" data-slot="compose-routing-picker">
                      {(
                        [
                          { kind: 'smart_route' as const, label: t('bots.groupRoutingSmart') },
                          { kind: 'mention_only' as const, label: t('bots.groupRoutingMention') },
                          { kind: 'lead_bot' as const, label: t('bots.groupRoutingLead') },
                        ] as const
                      ).map((opt) => {
                        const selected = composeDraft.group?.policy.routing_mode.kind === opt.kind
                        return (
                          <Button
                            key={opt.kind}
                            size="xs"
                            variant={selected ? 'primary' : 'default'}
                            data-compose-routing-mode={opt.kind}
                            aria-pressed={selected}
                            onClick={() => {
                              if (!composeDraft.group) return
                              const routing_mode =
                                opt.kind === 'smart_route'
                                  ? ({ kind: 'smart_route', max_active_bots: 2 } as const)
                                  : opt.kind === 'mention_only'
                                    ? ({ kind: 'mention_only' } as const)
                                    : ({
                                        kind: 'lead_bot',
                                        lead_bot_id:
                                          composeDraft.bots[0]?.temp_id ??
                                          composeDraft.group.member_temp_ids[0] ??
                                          'tmp-bot-1',
                                      } as const)
                              updateComposeDraft({
                                ...composeDraft,
                                group: {
                                  ...composeDraft.group,
                                  policy: { ...composeDraft.group.policy, routing_mode },
                                },
                              })
                            }}
                          >
                            {opt.label}
                          </Button>
                        )
                      })}
                    </div>
                  </div>
                </div>
              </div>
            )}

            {/* Editable member chips with 1-click Add / Remove across both online & offline (ready_backend_count === 0) drafts */}
            {composeDraft.bots.length > 0 && (
              <div className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-3 py-2.5 shadow-[inset_0_0_0_1px_var(--line-soft)]">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="text-[11.5px] text-ink-2">
                    {composeDraft.bots.length === 1
                      ? t('bots.composeMembersHintOne', { count: composeDraft.bots.length })
                      : t('bots.composeMembersHint', { count: composeDraft.bots.length })}
                  </span>
                  <Button
                    type="button"
                    size="xs"
                    variant="default"
                    data-compose-add-member
                    onClick={handleAddDraftMember}
                  >
                    <Icon name="plus" size={12} />
                    {t('bots.composeAddMember')}
                  </Button>
                </div>
                <div className="flex flex-wrap items-center gap-1.5" data-slot="compose-member-chips">
                  {composeDraft.bots.map((member, idx) => {
                    const isSelected = idx === activeDraftBotIdx
                    const canRemove = composeDraft.bots.length > 1
                    return (
                      <div
                        key={member.temp_id}
                        className={[
                          'inline-flex items-center rounded-full transition-colors',
                          isSelected
                            ? 'border-2 border-[var(--accent)] bg-surface text-ink'
                            : 'bg-surface text-ink-2 shadow-[var(--shadow-xs)] hover:bg-hover hover:text-ink',
                        ].join(' ')}
                      >
                        <button
                          type="button"
                          data-compose-member-chip={idx}
                          aria-pressed={isSelected}
                          onClick={() => setSelectedDraftBotIdx(idx)}
                          className={[
                            'hx-focus hx-press inline-flex cursor-pointer items-center gap-1.5 rounded-full py-1 text-[12px]',
                            canRemove ? 'pl-2.5 pr-1.5' : 'px-2.5',
                            isSelected ? 'font-medium text-accent-ink' : 'text-inherit',
                          ].join(' ')}
                        >
                          <Avatar agentId={member.temp_id} name={member.display_name} size={18} />
                          <span>{member.display_name}</span>
                        </button>
                        {canRemove && (
                          <button
                            type="button"
                            data-compose-remove-member={idx}
                            aria-label={t('bots.composeRemoveMember', { name: member.display_name })}
                            onClick={() => handleRemoveDraftMember(idx)}
                            className="hx-focus mr-1 inline-flex size-5 cursor-pointer items-center justify-center rounded-full text-ink-3 hover:bg-hover-2 hover:text-ink"
                          >
                            <Icon name="close" size={11} />
                          </button>
                        )}
                      </div>
                    )
                  })}
                </div>
              </div>
            )}

            {/* Inline editing for active member (or single Bot) */}
            {activeDraftBot && (
              <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                <Field label={t('bots.displayName')}>
                  <Input
                    data-compose-draft-name
                    value={activeDraftBot.display_name}
                    onChange={(e) => {
                      const nextBots = [...composeDraft.bots]
                      nextBots[activeDraftBotIdx] = {
                        ...nextBots[activeDraftBotIdx],
                        display_name: e.target.value,
                      }
                      updateComposeDraft({ ...composeDraft, bots: nextBots })
                    }}
                  />
                </Field>
                <Field label={t('bots.soulLabel')}>
                  <Textarea
                    rows={3}
                    data-compose-draft-soul
                    value={activeDraftBot.soul_markdown}
                    onChange={(e) => {
                      const nextBots = [...composeDraft.bots]
                      nextBots[activeDraftBotIdx] = {
                        ...nextBots[activeDraftBotIdx],
                        soul_markdown: e.target.value,
                      }
                      updateComposeDraft({ ...composeDraft, bots: nextBots })
                    }}
                  />
                </Field>
              </div>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-1.5 text-[12px] text-ink-2">
                {(activeDraftBot?.recommended_slots ?? []).map((s, idx) => (
                  <Badge key={`${s.backend_id}-${idx}`} variant="line">
                    #{idx + 1} {backendDisplayName(s.backend_id)} · {s.model_id}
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
        {/* Left Master List (260px) — P1-1 hover/context-menu Rename & Delete + P1-3 clean display */}
        <aside className="flex w-[260px] shrink-0 flex-col overflow-y-auto border-r border-line bg-page p-3">
          <div className="mb-1.5 px-2 text-[11.5px] font-medium text-ink-3">
            {t('bots.sectionGroups')} ({groups.length})
          </div>
          <div className="mb-4 flex flex-col gap-0.5">
            {groups.map((g) => {
              const active = selectedGroupId === g.group_id
              const isRenaming = renamingTarget?.kind === 'group' && renamingTarget.id === g.group_id
              if (isRenaming) {
                return (
                  <div key={g.group_id} className="flex items-center gap-1 px-1 py-0.5">
                    <Input
                      autoFocus
                      data-inline-rename-input
                      aria-label={t('bots.renameLabel')}
                      value={renameDraft}
                      onChange={(e) => setRenameDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') {
                          e.preventDefault()
                          void commitRename()
                        } else if (e.key === 'Escape') {
                          e.preventDefault()
                          setRenamingTarget(null)
                        }
                      }}
                      onBlur={() => void commitRename()}
                      className="h-8 text-[12.5px]"
                    />
                  </div>
                )
              }
              return (
                <ContextMenu key={g.group_id}>
                  <ContextMenuTrigger asChild>
                    <div
                      className={[
                        'group/row flex h-9 items-center gap-1 rounded-[var(--r-sm)] pr-1 transition-colors',
                        active ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                      ].join(' ')}
                    >
                      <button
                        type="button"
                        data-group-item={g.group_id}
                        onClick={() => selectGroup(g.group_id)}
                        className={[
                          'hx-focus flex h-full min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-left text-[13px]',
                          active ? 'font-medium text-ink' : '',
                        ].join(' ')}
                      >
                        <GroupAvatar
                          name={g.display_name}
                          members={g.member_bot_ids
                            .map((id) => bots.find((b) => b.bot_id === id))
                            .filter((b): b is Bot => Boolean(b))
                            .map((m) => ({
                              id: m.bot_id,
                              name: m.display_name,
                              colorToken: m.color_token,
                              customAvatar: resolveAvatar('bot', m.bot_id, m.avatar?.hash),
                            }))}
                          customAvatar={resolveAvatar('group', g.group_id, g.avatar?.hash)}
                          variant="list"
                          cutoutBg="page"
                        />
                        <span className="min-w-0 flex-1 truncate">{g.display_name}</span>
                        <span className="font-mono text-[11px] text-ink-3 group-hover/row:hidden group-focus-within/row:hidden">
                          {g.member_bot_ids.length}
                        </span>
                      </button>
                      <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity duration-150 group-hover/row:opacity-100 group-focus-within/row:opacity-100">
                        <IconButton
                          label={t('bots.renameAction')}
                          size="sm"
                          data-rename-group={g.group_id}
                          onClick={() => startRename({ kind: 'group', id: g.group_id }, g.display_name)}
                        >
                          <Icon name="edit" size={12} />
                        </IconButton>
                        <IconButton
                          label={t('common.delete')}
                          size="sm"
                          data-delete-group={g.group_id}
                          onClick={() => void handleDeleteGroup(g)}
                        >
                          <Icon name="trash" size={12} />
                        </IconButton>
                      </div>
                    </div>
                  </ContextMenuTrigger>
                  <ContextMenuContent>
                    <ContextMenuItem
                      icon={<Icon name="edit" size={14} />}
                      onSelect={() => startRename({ kind: 'group', id: g.group_id }, g.display_name)}
                    >
                      {t('bots.renameAction')}
                    </ContextMenuItem>
                    <ContextMenuItem
                      icon={<Icon name="trash" size={14} />}
                      className="text-red-ink [&_svg]:text-red"
                      onSelect={() => void handleDeleteGroup(g)}
                    >
                      {t('common.delete')}
                    </ContextMenuItem>
                  </ContextMenuContent>
                </ContextMenu>
              )
            })}
          </div>

          <div className="mb-1.5 px-2 text-[11.5px] font-medium text-ink-3">
            {t('bots.sectionBots')} ({bots.length})
          </div>
          <div className="flex flex-col gap-0.5">
            {bots.map((b) => {
              const active = selectedBotId === b.bot_id
              const isRenaming = renamingTarget?.kind === 'bot' && renamingTarget.id === b.bot_id
              if (isRenaming) {
                return (
                  <div key={b.bot_id} className="flex items-center gap-1 px-1 py-0.5">
                    <Input
                      autoFocus
                      data-inline-rename-input
                      aria-label={t('bots.renameLabel')}
                      value={renameDraft}
                      onChange={(e) => setRenameDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === 'Enter') {
                          e.preventDefault()
                          void commitRename()
                        } else if (e.key === 'Escape') {
                          e.preventDefault()
                          setRenamingTarget(null)
                        }
                      }}
                      onBlur={() => void commitRename()}
                      className="h-8 text-[12.5px]"
                    />
                  </div>
                )
              }
              return (
                <ContextMenu key={b.bot_id}>
                  <ContextMenuTrigger asChild>
                    <div
                      className={[
                        'group/row flex h-9 items-center gap-1 rounded-[var(--r-sm)] pr-1 transition-colors',
                        active ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
                      ].join(' ')}
                    >
                      <button
                        type="button"
                        data-bot-item={b.bot_id}
                        onClick={() => selectBot(b.bot_id)}
                        className={[
                          'hx-focus flex h-full min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-[var(--r-sm)] px-2.5 text-left text-[13px]',
                          active ? 'font-medium text-ink' : '',
                        ].join(' ')}
                      >
                        <BotAvatarWithPresence
                          id={b.bot_id}
                          name={b.display_name}
                          colorToken={b.color_token}
                          customAvatar={resolveAvatar('bot', b.bot_id, b.avatar?.hash)}
                          variant="menu"
                          cutoutBg="page"
                        />
                        <span className="min-w-0 flex-1 truncate">{b.display_name}</span>
                      </button>
                      <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity duration-150 group-hover/row:opacity-100 group-focus-within/row:opacity-100">
                        <IconButton
                          label={t('bots.renameAction')}
                          size="sm"
                          data-rename-bot={b.bot_id}
                          onClick={() => startRename({ kind: 'bot', id: b.bot_id }, b.display_name)}
                        >
                          <Icon name="edit" size={12} />
                        </IconButton>
                        <IconButton
                          label={t('common.delete')}
                          size="sm"
                          data-delete-bot={b.bot_id}
                          onClick={() => void handleDeleteBot(b)}
                        >
                          <Icon name="trash" size={12} />
                        </IconButton>
                      </div>
                    </div>
                  </ContextMenuTrigger>
                  <ContextMenuContent>
                    <ContextMenuItem
                      icon={<Icon name="edit" size={14} />}
                      onSelect={() => startRename({ kind: 'bot', id: b.bot_id }, b.display_name)}
                    >
                      {t('bots.renameAction')}
                    </ContextMenuItem>
                    <ContextMenuItem
                      icon={<Icon name="trash" size={14} />}
                      className="text-red-ink [&_svg]:text-red"
                      onSelect={() => void handleDeleteBot(b)}
                    >
                      {t('common.delete')}
                    </ContextMenuItem>
                  </ContextMenuContent>
                </ContextMenu>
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
                    <BotAvatarWithPresence
                      id={selectedBot.bot_id}
                      name={selectedBot.display_name}
                      colorToken={selectedBot.color_token}
                      customAvatar={resolveAvatar('bot', selectedBot.bot_id, selectedBot.avatar?.hash)}
                      variant="detail"
                      editable
                      onEditAvatar={() =>
                        setAvatarDialogTarget({
                          mode: 'bot',
                          entityId: selectedBot.bot_id,
                          entityName: selectedBot.display_name,
                          colorToken: selectedBot.color_token,
                        })
                      }
                    />
                    <div>
                      <CardTitle>{t('bots.cardIdentityTitle')}</CardTitle>
                      <div className="flex items-center gap-2 text-[11.5px] text-ink-2">
                        <span className="font-mono">{t('bots.soulRev', { rev: selectedBot.soul.soul_rev })}</span>
                        <span>·</span>
                        <span className="font-mono tabular-nums" data-soul-word-count>
                          {soulWordCount === 1
                            ? t('bots.soulWordsOne', { count: soulWordCount })
                            : t('bots.soulWordsOther', { count: soulWordCount })}
                        </span>
                        <span>·</span>
                        <span className="font-mono tabular-nums">
                          {estimatedSoulTokens === 1
                            ? t('bots.soulTokensOne', { count: estimatedSoulTokens })
                            : t('bots.soulTokens', { count: estimatedSoulTokens })}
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

                  {/* Lightweight Bot Skills capsule strip (inside Card 1 so Bot detail stays <= 3 flat cards) */}
                  <div
                    data-slot="bot-skills-strip"
                    className="flex flex-col gap-1.5 border-t border-line-soft pt-3"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[12px] font-medium text-ink">{t('skills.botStripTitle')}</span>
                      <span className="text-[11.5px] text-ink-3">{t('skills.botStripHint')}</span>
                    </div>
                    {skillManifests.length === 0 ? (
                      <span className="text-[12px] text-ink-3">{t('skills.empty')}</span>
                    ) : (
                      <div className="flex flex-wrap gap-1.5">
                        {skillManifests.map((sk) => {
                          const isBound = skillBindings.some(
                            (b) =>
                              b.target.kind === 'bot' &&
                              b.target.bot_id === selectedBot.bot_id &&
                              b.skill_name === sk.name &&
                              b.enabled,
                          )
                          const busy = skillUpdatingKey === `${selectedBot.bot_id}:${sk.name}`
                          const wsScopeId =
                            activeWorkspaceScope && activeWorkspaceScope.kind !== 'unbound'
                              ? activeWorkspaceScope.scope_id
                              : null
                          return (
                            <Button
                              key={sk.name}
                              type="button"
                              size="xs"
                              variant={isBound ? 'primary' : 'default'}
                              loading={busy}
                              aria-pressed={isBound}
                              data-bot-skill={sk.name}
                              data-skill-bound={isBound ? 'true' : 'false'}
                              onClick={() => {
                                if (isBound) {
                                  void unbindBotSkill(selectedBot.bot_id, sk.name, wsScopeId)
                                } else {
                                  void bindBotSkill(selectedBot.bot_id, sk.name, sk.content_digest, wsScopeId)
                                }
                              }}
                            >
                              {isBound && <Icon name="check" size={11} />}
                              <span className="font-mono">{sk.name}</span>
                            </Button>
                          )
                        })}
                      </div>
                    )}
                    {(skillManifests.length === 0 || !hasWorkspaceSkills) && (
                      <p
                        data-skills-workspace-rebind-hint
                        className="text-[11.5px] text-ink-3"
                      >
                        {t('skills.workspaceReselectHint')}
                      </p>
                    )}
                  </div>
                </CardContent>
              </Card>

              {/* Card 2: Ordered Multi-Engine Fallback Chain (P1-3: human display_name, drag handle, --accent insertion line, model selector) */}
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
                    <ol ref={slotListRef} className="flex flex-col gap-1.5" data-fallback-list>
                      {currentChain.slots.map((slot, idx) => {
                        const total = currentChain.slots.length
                        const engineLabel = backendDisplayName(slot.backend_id)
                        const isDropTarget = dropIndicatorIdx === idx && dragIdx !== null && dragIdx !== idx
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
                            tabIndex={0}
                            data-fallback-slot={idx}
                            data-slot-backend={slot.backend_id}
                            data-dragging={dragIdx === idx ? 'true' : undefined}
                            onPointerDown={(e) => {
                              if (e.button !== 0) return
                              const targetEl = e.target as HTMLElement | null
                              if (targetEl?.closest('button, input, select, textarea, a')) return
                              pointerDragRef.current = {
                                pointerId: e.pointerId,
                                fromIdx: idx,
                                startY: e.clientY,
                                active: false,
                                targetIdx: idx,
                              }
                              try {
                                e.currentTarget.setPointerCapture?.(e.pointerId)
                              } catch {
                                // happy-dom/jsdom may not implement pointer capture
                              }
                            }}
                            onPointerMove={(e) => {
                              const drag = pointerDragRef.current
                              if (!drag || drag.pointerId !== e.pointerId) return
                              const target = computePointerDropTarget(e.clientY, drag.fromIdx)
                              if (!drag.active && (Math.abs(e.clientY - drag.startY) >= 4 || target !== drag.fromIdx)) {
                                drag.active = true
                              }
                              if (drag.active) {
                                drag.targetIdx = target
                                setDragIdx(drag.fromIdx)
                                setDropIndicatorIdx(target !== drag.fromIdx ? target : null)
                              }
                            }}
                            onPointerUp={(e) => {
                              const drag = pointerDragRef.current
                              if (!drag || drag.pointerId !== e.pointerId) return
                              try {
                                e.currentTarget.releasePointerCapture?.(e.pointerId)
                              } catch {
                                // ignore in synthetic environments
                              }
                              const finalTarget = drag.active
                                ? computePointerDropTarget(e.clientY, drag.targetIdx)
                                : drag.fromIdx
                              pointerDragRef.current = null
                              setDragIdx(null)
                              setDropIndicatorIdx(null)
                              if (drag.active && finalTarget !== drag.fromIdx) {
                                void reorderSlot(drag.fromIdx, finalTarget)
                              }
                            }}
                            onPointerCancel={(e) => {
                              const drag = pointerDragRef.current
                              if (!drag || drag.pointerId !== e.pointerId) return
                              try {
                                e.currentTarget.releasePointerCapture?.(e.pointerId)
                              } catch {
                                // ignore in synthetic environments
                              }
                              pointerDragRef.current = null
                              setDragIdx(null)
                              setDropIndicatorIdx(null)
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
                            className={[
                              'hx-focus relative flex touch-none select-none flex-wrap items-center gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12.5px] shadow-[inset_0_0_0_1px_var(--line-soft)] transition-opacity',
                              dragIdx === idx ? 'opacity-60' : '',
                            ].join(' ')}
                          >
                            {isDropTarget && (
                              <div
                                data-drop-indicator={idx}
                                aria-hidden
                                className={[
                                  'pointer-events-none absolute right-2 left-2 h-0.5 rounded-full bg-[var(--accent)]',
                                  dragIdx !== null && idx > dragIdx ? '-bottom-1' : '-top-1',
                                ].join(' ')}
                              />
                            )}
                            <span
                              data-drag-handle
                              aria-hidden
                              className="inline-flex cursor-grab items-center text-ink-3 active:cursor-grabbing"
                            >
                              <Icon name="grip" size={14} />
                            </span>
                            <span className="w-5 font-mono text-[11.5px] font-medium text-ink-3 tabular-nums">
                              #{idx + 1}
                            </span>
                            <ProviderIcon iconKey={iconKeyForBackend(slot.backend_id)} size={16} />
                            <span className="font-medium text-ink" data-slot-engine-name>
                              {engineLabel}
                            </span>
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

                  <div className="flex flex-wrap items-center gap-2 pt-1">
                    <div className="w-48">
                      <NativeSelect
                        aria-label={t('bots.fallbackSelectEngine')}
                        data-fallback-backend-select
                        value={newSlotBackendId}
                        onChange={(e) => {
                          const nextId = e.target.value
                          setNewSlotBackendId(nextId)
                          const nextBackend = backends.find((b) => b.backend_id === nextId)
                          setNewSlotModelId(nextBackend?.available_models[0] ?? 'default')
                        }}
                        className="h-8 text-[12px]"
                      >
                        {backends.map((b) => (
                          <option key={b.backend_id} value={b.backend_id}>
                            {b.display_name}
                          </option>
                        ))}
                      </NativeSelect>
                    </div>
                    <div className="w-48">
                      <NativeSelect
                        aria-label={t('bots.fallbackSelectModel')}
                        data-fallback-model-select
                        value={newSlotModelId}
                        onChange={(e) => setNewSlotModelId(e.target.value)}
                        className="h-8 font-mono text-[12px]"
                      >
                        {newSlotModels.map((m) => (
                          <option key={m} value={m}>
                            {m}
                          </option>
                        ))}
                      </NativeSelect>
                    </div>
                    <Button size="sm" data-fallback-add-slot-btn onClick={() => void addSlot()}>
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
                        ? ` (${readableWorkspaceName(activeWorkspaceScope, t('chat.workspaceBoundLabel'))})`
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

              <BotCapabilitiesPanel bot={selectedBot} />
            </div>
          ) : selectedGroup ? (
            /* Group Detail */
            <div className="mx-auto flex max-w-[760px] flex-col gap-5" data-slot="group-detail">
              <GroupMembersEditorCard
                group={selectedGroup}
                bots={bots}
                onEditAvatar={() =>
                  setAvatarDialogTarget({
                    mode: 'group',
                    entityId: selectedGroup.group_id,
                    entityName: selectedGroup.display_name,
                  })
                }
                onUpdateMembers={async (nextMembers) => {
                  await saveGroup(selectedGroup.group_id, selectedGroup.display_name, nextMembers, selectedGroup.policy)
                }}
                onQuickCreateBot={async () => {
                  const created = await createManualBot(t('bots.newBotDefaultName', { index: bots.length + 1 }))
                  if (created) {
                    await saveGroup(
                      selectedGroup.group_id,
                      selectedGroup.display_name,
                      [...selectedGroup.member_bot_ids, created.bot_id],
                      selectedGroup.policy,
                    )
                  }
                }}
              />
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
                          <SelectableOptionCard
                            key={opt.kind}
                            selected={selected}
                            data-routing-mode={opt.kind}
                            title={opt.title}
                            description={opt.desc}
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
                          />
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

      {avatarDialogTarget && (
        <AvatarSetupDialog
          open
          onOpenChange={(next) => {
            if (!next) setAvatarDialogTarget(null)
          }}
          mode={avatarDialogTarget.mode}
          entityId={avatarDialogTarget.entityId}
          entityName={avatarDialogTarget.entityName}
          colorToken={avatarDialogTarget.mode === 'bot' ? avatarDialogTarget.colorToken : undefined}
          groupMembers={
            avatarDialogTarget.mode === 'group' && selectedGroup
              ? selectedGroup.member_bot_ids
                  .map((id) => bots.find((b) => b.bot_id === id))
                  .filter((b): b is Bot => Boolean(b))
                  .map((m) => ({
                    id: m.bot_id,
                    name: m.display_name,
                    colorToken: m.color_token,
                    customAvatar: resolveAvatar('bot', m.bot_id, m.avatar?.hash),
                  }))
              : []
          }
          currentAvatar={resolveAvatar(
            avatarDialogTarget.mode,
            avatarDialogTarget.entityId,
            avatarDialogTarget.mode === 'bot'
              ? bots.find((b) => b.bot_id === avatarDialogTarget.entityId)?.avatar?.hash ?? null
              : groups.find((g) => g.group_id === avatarDialogTarget.entityId)?.avatar?.hash ?? null,
          )}
          avatarHash={
            avatarDialogTarget.mode === 'bot'
              ? bots.find((b) => b.bot_id === avatarDialogTarget.entityId)?.avatar?.hash ?? null
              : groups.find((g) => g.group_id === avatarDialogTarget.entityId)?.avatar?.hash ?? null
          }
          onSave={(meta) => {
            setCustomAvatar(customAvatarKey(avatarDialogTarget.mode, avatarDialogTarget.entityId), meta)
            setAvatarDialogTarget(null)
          }}
        />
      )}
    </div>
  )
}
