// ADE-CORE-P2 Wave P2-B: Multi-Repo `WorkspaceSetPanel`.
// Manages `primary` + up to 8 independently authorized `linked` repos (`read_only` toggle,
// independent scope status badge, `<alias>://rel/path` preview hint, never merges parent dir).
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { FolderGit2, Link2, Plus, ShieldCheck, Trash2 } from 'lucide-react'
import { MAX_LINKED_WORKSPACE_ROOTS, type LinkedWorkspaceRoot } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  EMPTY_WORKSPACE_SETS,
  formatCrossRepoUri,
  validateWorkspaceAlias,
} from '@/stores/workspaceWorkbenchSlice'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { matchesWorkspaceSetSearch } from '@/lib/projectsModel'
import { readableWorkspaceDisplayName, readableWorkspaceName } from '@/lib/workspaceScope'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'

function generateUniqueAlias(displayName: string, existingAliases: ReadonlySet<string>): string {
  const base =
    displayName
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, '-')
      .replace(/^[-_]+|[-_]+$/g, '')
      .slice(0, 24) || 'repo'
  if (!existingAliases.has(base) && validateWorkspaceAlias(base)) return base
  for (let i = 2; i < 100; i += 1) {
    const candidate = `${base.slice(0, 28)}-${i}`
    if (!existingAliases.has(candidate) && validateWorkspaceAlias(candidate)) return candidate
  }
  return `repo-${existingAliases.size + 1}`
}

export interface WorkspaceSetPanelProps {
  searchQuery?: string
  collapsibleCreateForm?: boolean
}

export function WorkspaceSetPanel({
  searchQuery = '',
  collapsibleCreateForm = false,
}: WorkspaceSetPanelProps = {}) {
  const { t } = useTranslation()
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const workspaceSets = useAppStore((s) => s.workspaceSets ?? EMPTY_WORKSPACE_SETS)
  const workbenchP2Error = useAppStore((s) => s.workbenchP2Error)
  const refreshWorkspaceSets = useAppStore((s) => s.refreshWorkspaceSets)
  const upsertWorkspaceSet = useAppStore((s) => s.upsertWorkspaceSet)
  const deleteWorkspaceSet = useAppStore((s) => s.deleteWorkspaceSet)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)

  const [displayName, setDisplayName] = useState('')
  const [primaryScopeId, setPrimaryScopeId] = useState('')
  const [linkedRoots, setLinkedRoots] = useState<LinkedWorkspaceRoot[]>([])
  const [newAlias, setNewAlias] = useState('')
  const [newLinkedScopeId, setNewLinkedScopeId] = useState('')
  const [newReadOnly, setNewReadOnly] = useState(true)
  const [pickingLinked, setPickingLinked] = useState(false)
  const [localError, setLocalError] = useState<string | null>(null)
  const [formExpanded, setFormExpanded] = useState(false)

  useEffect(() => {
    void refreshWorkspaceSets()
  }, [refreshWorkspaceSets])

  const boundScopeMap = useMemo(() => {
    const map = new Map<string, string>()
    for (const ws of boundWorkspaces) {
      map.set(ws.scope_id, readableWorkspaceName(ws, t('chat.workspaceBoundLabel')))
    }
    return map
  }, [boundWorkspaces, t])

  const filteredWorkspaceSets = useMemo(() => {
    if (!searchQuery.trim()) return workspaceSets
    return workspaceSets.filter((wsSet) => matchesWorkspaceSetSearch(wsSet, boundScopeMap, searchQuery))
  }, [workspaceSets, boundScopeMap, searchQuery])

  const showCreateForm = !collapsibleCreateForm || workspaceSets.length === 0 || formExpanded

  const linkedScopeIds = useMemo(
    () => new Set(linkedRoots.map((r) => r.workspace_scope_id)),
    [linkedRoots],
  )

  const fallbackPrimary = useMemo(
    () =>
      boundWorkspaces.find((ws) => !linkedScopeIds.has(ws.scope_id))?.scope_id ??
      boundWorkspaces[0]?.scope_id ??
      '',
    [boundWorkspaces, linkedScopeIds],
  )

  const effectivePrimary = primaryScopeId || fallbackPrimary
  const hasDuplicatePrimaryLinked = Boolean(effectivePrimary && linkedScopeIds.has(effectivePrimary))
  const hasPendingLinkedDraft = Boolean(newAlias.trim() || newLinkedScopeId)

  const handleAddLinkedRoot = () => {
    const alias = newAlias.trim().toLowerCase()
    if (!validateWorkspaceAlias(alias)) {
      setLocalError(t('p2b.workspaceSetAliasInvalid'))
      return
    }
    if (!newLinkedScopeId || newLinkedScopeId === effectivePrimary) {
      setLocalError(t('p2b.workspaceSetDistinctScopeRequired'))
      return
    }
    if (linkedRoots.length >= MAX_LINKED_WORKSPACE_ROOTS) {
      setLocalError(t('p2b.workspaceSetMaxLinked', { max: MAX_LINKED_WORKSPACE_ROOTS }))
      return
    }
    if (
      linkedRoots.some((r) => r.alias === alias || r.workspace_scope_id === newLinkedScopeId)
    ) {
      setLocalError(t('p2b.workspaceSetDuplicate'))
      return
    }
    if (!primaryScopeId && effectivePrimary) {
      setPrimaryScopeId(effectivePrimary)
    }
    setLocalError(null)
    setLinkedRoots((prev) => [
      ...prev,
      {
        alias,
        workspace_scope_id: newLinkedScopeId,
        display_name: boundScopeMap.get(newLinkedScopeId) ?? newLinkedScopeId,
        read_only: newReadOnly,
      },
    ])
    setNewAlias('')
    setNewLinkedScopeId('')
  }

  const handlePickLinkedRepository = async () => {
    if (pickingLinked) return
    if (linkedRoots.length >= MAX_LINKED_WORKSPACE_ROOTS) {
      setLocalError(t('p2b.workspaceSetMaxLinked', { max: MAX_LINKED_WORKSPACE_ROOTS }))
      return
    }
    // V42-P1-7 (INV-V42-11): Pin primaryScopeId BEFORE pickAndBindWorkspace head-inserts into boundWorkspaces[0].
    const lockedPrimary = primaryScopeId || fallbackPrimary
    if (!primaryScopeId && lockedPrimary) {
      setPrimaryScopeId(lockedPrimary)
    }
    setPickingLinked(true)
    try {
      const picked = await pickAndBindWorkspace(null, { registerOnly: true })
      if (!picked || picked.status !== 'bound' || picked.scope.kind === 'unbound') return
      const pickedScope = picked.scope
      if (pickedScope.scope_id === lockedPrimary) {
        setLocalError(t('p2b.workspaceSetDistinctScopeRequired'))
        return
      }
      if (linkedRoots.some((r) => r.workspace_scope_id === pickedScope.scope_id)) {
        setLocalError(t('p2b.workspaceSetDuplicate'))
        return
      }
      const existingAliases = new Set(linkedRoots.map((r) => r.alias))
      const label = readableWorkspaceName(pickedScope, pickedScope.scope_id)
      const alias = generateUniqueAlias(label, existingAliases)
      setLocalError(null)
      setLinkedRoots((prev) => [
        ...prev,
        {
          alias,
          workspace_scope_id: pickedScope.scope_id,
          display_name: label,
          read_only: newReadOnly,
        },
      ])
    } finally {
      setPickingLinked(false)
    }
  }

  const handleSaveSet = async () => {
    if (!displayName.trim() || !effectivePrimary) return
    if (linkedScopeIds.has(effectivePrimary)) {
      setLocalError(t('p2b.workspaceSetDistinctScopeRequired'))
      return
    }
    if (hasPendingLinkedDraft) {
      setLocalError(t('p2b.workspaceSetPendingLinkedDraft'))
      return
    }
    const saved = await upsertWorkspaceSet({
      displayName: displayName.trim(),
      primaryScopeId: effectivePrimary,
      linkedRoots,
    })
    if (saved) {
      setDisplayName('')
      setLinkedRoots([])
      setLocalError(null)
      if (collapsibleCreateForm) {
        setFormExpanded(false)
      }
    }
  }

  return (
    <section
      id="workspace-set-panel"
      data-slot="workspace-set-panel"
      aria-labelledby="workspace-set-panel-heading"
      className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <FolderGit2 className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
          <h3 id="workspace-set-panel-heading" className="text-[13.5px] font-semibold text-ink">
            {t('p2b.workspaceSetTitle')}
          </h3>
          <Badge variant="neutral">
            {t('p2b.workspaceSetLimitBadge', { max: MAX_LINKED_WORKSPACE_ROOTS })}
          </Badge>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1 text-[11.5px] text-ink-3">
            <ShieldCheck className="size-3.5 shrink-0 text-green-ink" />
            {t('p2b.workspaceSetIsolationNotice')}
          </span>
          {collapsibleCreateForm && workspaceSets.length > 0 && (
            showCreateForm ? (
              <Button
                size="xs"
                variant="ghost"
                data-projects-cancel-ws-set-btn
                onClick={() => {
                  setFormExpanded(false)
                  setLocalError(null)
                }}
              >
                {t('common.cancel')}
              </Button>
            ) : (
              <Button
                size="xs"
                variant="primary"
                data-projects-new-ws-set-btn
                onClick={() => setFormExpanded(true)}
              >
                <Plus className="size-3" />
                {t('projects.newWorkspaceSetBtn')}
              </Button>
            )
          )}
        </div>
      </div>

      {showCreateForm && (
        <form
          aria-labelledby="workspace-set-panel-heading"
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault()
            void handleSaveSet()
          }}
        >
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <div>
              <label htmlFor="workspace-set-name-input" className="sr-only">
                {t('p2b.workspaceSetNamePlaceholder')}
              </label>
              <Input
                id="workspace-set-name-input"
                type="text"
                value={displayName}
                onChange={(e) => setDisplayName(e.target.value)}
                placeholder={t('p2b.workspaceSetNamePlaceholder')}
                aria-label={t('p2b.workspaceSetNamePlaceholder')}
                aria-describedby="workspace-set-error"
                data-ws-set-name-input
              />
            </div>
            <Select
              value={effectivePrimary}
              onValueChange={(nextPrimary) => {
                if (linkedScopeIds.has(nextPrimary)) {
                  setLocalError(t('p2b.workspaceSetDistinctScopeRequired'))
                  return
                }
                setLocalError(null)
                setPrimaryScopeId(nextPrimary)
                if (newLinkedScopeId === nextPrimary) setNewLinkedScopeId('')
              }}
            >
              <SelectTrigger aria-label={t('p2b.workspaceSetPrimaryLabel')} data-ws-set-primary-select>
                <SelectValue placeholder={t('p2b.workspaceSetPrimaryLabel')} />
              </SelectTrigger>
              <SelectContent>
                {boundWorkspaces.map((ws) => (
                  <SelectItem
                    key={ws.scope_id}
                    value={ws.scope_id}
                    disabled={linkedScopeIds.has(ws.scope_id)}
                  >
                    {readableWorkspaceName(ws, t('chat.workspaceBoundLabel'))}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>

          <div className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5">
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-[120px_1fr_auto_auto]">
              <div>
                <label htmlFor="workspace-set-alias-input" className="sr-only">
                  {t('p2b.workspaceSetAliasPlaceholder')}
                </label>
                <Input
                  id="workspace-set-alias-input"
                  type="text"
                  value={newAlias}
                  onChange={(e) => {
                    const next = e.target.value
                    setNewAlias(next)
                    if (!next.trim() && !newLinkedScopeId) setLocalError(null)
                  }}
                  placeholder={t('p2b.workspaceSetAliasPlaceholder')}
                  aria-label={t('p2b.workspaceSetAliasPlaceholder')}
                  aria-describedby="workspace-set-error"
                  data-ws-set-alias-input
                  className="font-mono text-[12px]"
                />
              </div>
              <Select
                value={newLinkedScopeId}
                onValueChange={(next) => {
                  setNewLinkedScopeId(next)
                  if (!newAlias.trim() && !next) setLocalError(null)
                }}
              >
                <SelectTrigger aria-label={t('p2b.workspaceSetLinkedScopeLabel')} data-ws-set-linked-select>
                  <SelectValue placeholder={t('p2b.workspaceSetLinkedScopeLabel')} />
                </SelectTrigger>
                <SelectContent>
                  {boundWorkspaces
                    .filter((ws) => ws.scope_id !== effectivePrimary)
                    .map((ws) => (
                      <SelectItem
                        key={ws.scope_id}
                        value={ws.scope_id}
                        disabled={linkedScopeIds.has(ws.scope_id)}
                      >
                        {readableWorkspaceName(ws, t('chat.workspaceBoundLabel'))}
                      </SelectItem>
                    ))}
                </SelectContent>
              </Select>
              <label className="flex items-center gap-1.5 text-[12px] text-ink-2">
                <Switch
                  checked={newReadOnly}
                  onCheckedChange={setNewReadOnly}
                  aria-label={t('p2b.workspaceSetReadOnly')}
                  data-ws-set-readonly-switch
                />
                <span>{t('p2b.workspaceSetReadOnly')}</span>
              </label>
              <Button
                size="sm"
                variant="default"
                disabled={linkedRoots.length >= MAX_LINKED_WORKSPACE_ROOTS}
                data-ws-set-add-linked-btn
                data-ws-set-pending-draft={hasPendingLinkedDraft ? 'true' : undefined}
                className={hasPendingLinkedDraft ? 'ring-1 ring-ring text-accent-ink' : undefined}
                onClick={handleAddLinkedRoot}
              >
                <Plus className="size-3.5" />
                {t('p2b.workspaceSetAddLinked')}
              </Button>
            </div>

            {hasPendingLinkedDraft && (
              <p data-ws-set-pending-draft-hint className="text-[11.5px] text-ink-2">
                {t('p2b.workspaceSetPendingLinkedDraft')}
              </p>
            )}

            <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
              <Button
                size="xs"
                variant="default"
                loading={pickingLinked}
                disabled={linkedRoots.length >= MAX_LINKED_WORKSPACE_ROOTS}
                data-ws-set-pick-linked-btn
                onClick={() => void handlePickLinkedRepository()}
              >
                <Plus className="size-3" />
                {t('p2b.workspaceSetPickLinkedRepo')}
              </Button>
              <span className="font-mono text-[11px] text-ink-3 tabular-nums">
                {linkedRoots.length} / {MAX_LINKED_WORKSPACE_ROOTS}
              </span>
            </div>

            {linkedRoots.length > 0 && (
              <div className="flex flex-col gap-1.5" data-ws-set-draft-linked-list>
                {linkedRoots.map((root, idx) => (
                  <div
                    key={root.alias}
                    data-ws-set-draft-root={root.alias}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-xs)] bg-surface px-2.5 py-1.5 text-[12px]"
                  >
                    <div className="flex flex-wrap items-center gap-2">
                      <Badge variant="info" shape="sq" className="font-mono">
                        {formatCrossRepoUri(root.alias, 'rel/path')}
                      </Badge>
                      <span className="text-ink">
                        {readableWorkspaceDisplayName(root.display_name, t('chat.workspaceBoundLabel'))}
                      </span>
                      <Badge variant={root.read_only ? 'warn' : 'ok'}>
                        {root.read_only ? t('p2b.workspaceSetReadOnly') : t('p2b.workspaceSetReadWrite')}
                      </Badge>
                    </div>
                    <div className="flex items-center gap-2">
                      <Switch
                        checked={Boolean(root.read_only)}
                        aria-label={t('p2b.workspaceSetToggleReadOnly', { alias: root.alias })}
                        data-ws-set-toggle-ro={root.alias}
                        onCheckedChange={(checked) => {
                          setLinkedRoots((prev) =>
                            prev.map((item, i) => (i === idx ? { ...item, read_only: checked } : item)),
                          )
                        }}
                      />
                      <Button
                        size="xs"
                        variant="ghost"
                        aria-label={t('common.remove')}
                        onClick={() => setLinkedRoots((prev) => prev.filter((_, i) => i !== idx))}
                      >
                        <Trash2 className="size-3" aria-hidden="true" />
                      </Button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>

          {(hasDuplicatePrimaryLinked || localError || workbenchP2Error) && (
            <p id="workspace-set-error" role="alert" data-ws-set-error className="text-[12px] text-red-ink">
              {hasDuplicatePrimaryLinked
                ? t('p2b.workspaceSetDistinctScopeRequired')
                : (localError ?? (workbenchP2Error ? formatProtocolErrorMessage(workbenchP2Error) : ''))}
            </p>
          )}

          <div className="flex justify-end gap-1.5">
            {collapsibleCreateForm && workspaceSets.length > 0 && (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  setFormExpanded(false)
                  setLocalError(null)
                }}
              >
                {t('common.cancel')}
              </Button>
            )}
            <Button
              type="submit"
              size="sm"
              variant="primary"
              disabled={!displayName.trim() || !effectivePrimary || hasDuplicatePrimaryLinked}
              data-ws-set-save-btn
            >
              <Link2 className="size-3.5" aria-hidden="true" />
              {t('p2b.workspaceSetSave')}
            </Button>
          </div>
        </form>
      )}

      {filteredWorkspaceSets.length > 0 && (
        <div
          className={
            showCreateForm
              ? 'flex flex-col gap-2 border-t border-line-soft pt-2.5'
              : 'flex flex-col gap-2'
          }
          data-ws-set-saved-list
        >
          {filteredWorkspaceSets.map((wsSet) => {
            const primaryValid = boundScopeMap.has(wsSet.primary_scope_id)
            const primaryDisplayName =
              boundScopeMap.get(wsSet.primary_scope_id) ??
              readableWorkspaceDisplayName(wsSet.primary_scope_id, t('chat.workspaceBoundLabel'))
            return (
              <div
                key={wsSet.set_id}
                data-ws-set-card={wsSet.set_id}
                className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2.5"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="truncate text-[13px] font-medium text-ink" title={wsSet.display_name}>
                        {wsSet.display_name}
                      </span>
                      <Badge variant={primaryValid ? 'ok' : 'warn'}>
                        {primaryValid ? t('p2b.scopeValid') : t('p2b.scopeStale')}
                      </Badge>
                    </div>
                    <div
                      className="mt-0.5 truncate text-[11.5px] text-ink-3"
                      data-ws-set-primary-name={primaryDisplayName}
                      title={t('projects.primaryRepoLabel', { name: primaryDisplayName })}
                    >
                      {t('projects.primaryRepoLabel', { name: primaryDisplayName })}
                    </div>
                  </div>
                  <Button
                    size="xs"
                    variant="ghost"
                    aria-label={t('common.delete')}
                    data-ws-set-delete-btn={wsSet.set_id}
                    onClick={() => void deleteWorkspaceSet(wsSet.set_id)}
                  >
                    <Trash2 className="size-3" aria-hidden="true" />
                  </Button>
                </div>
                <div className="flex flex-wrap items-center gap-1.5">
                  {(wsSet.linked_roots ?? []).map((r) => {
                    const valid = boundScopeMap.has(r.workspace_scope_id)
                    return (
                      <Badge
                        key={r.alias}
                        variant={valid ? (r.read_only ? 'warn' : 'info') : 'err'}
                        shape="sq"
                        className="font-mono"
                      >
                        {r.alias}:// · {r.read_only ? t('p2b.readOnlyShort') : t('p2b.readWriteShort')}
                      </Badge>
                    )
                  })}
                </div>
              </div>
            )
          })}
        </div>
      )}
    </section>
  )
}
