// W34A-v3.4.1 Archived Sessions Management Panel inside Settings -> Storage & Memory (<= 260L, D37 neutral).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Archive, ArchiveRestore, RefreshCw, Search, Trash2 } from 'lucide-react'
import type { SessionSummary } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { buildProjectDisplayNameMap, buildUnifiedProjectItems } from '@/lib/projectsModel'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'

type SessionWithOptionalArchivedAt = SessionSummary & { archived_at_ms?: number | null }

function formatArchivedTimestamp(session: SessionWithOptionalArchivedAt): string {
  const raw = session.archived_at_ms ?? session.updated_at_ms
  if (typeof raw !== 'number' || !Number.isFinite(raw) || raw <= 0) return '—'
  try {
    return new Date(raw).toLocaleString(undefined, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })
  } catch {
    return '—'
  }
}

export function ArchivedSessionsPanel() {
  const { t } = useTranslation()
  const archivedSessions = useAppStore((s) => s.archivedSessions)
  const archivedSessionsLoading = useAppStore((s) => s.archivedSessionsLoading)
  const refreshArchivedSessions = useAppStore((s) => s.refreshArchivedSessions)
  const unarchiveSession = useAppStore((s) => s.unarchiveSession)
  const deleteSession = useAppStore((s) => s.deleteSession)
  const projects = useAppStore((s) => s.projects)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const sessions = useAppStore((s) => s.sessions)
  const worktreesByScope = useAppStore((s) => s.worktreesByScope)
  const bots = useAppStore((s) => s.bots)
  const groups = useAppStore((s) => s.groups)

  const [search, setSearch] = useState('')
  const [restoringIds, setRestoringIds] = useState<Record<string, boolean>>({})
  const [deleteTarget, setDeleteTarget] = useState<SessionSummary | null>(null)
  const [deleting, setDeleting] = useState(false)
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null)

  useEffect(() => {
    void refreshArchivedSessions()
  }, [refreshArchivedSessions])

  const projectDisplayNameMap = useMemo(() => {
    const unified = buildUnifiedProjectItems(projects, boundWorkspaces, sessions, worktreesByScope, t('chat.workspaceBoundLabel'))
    return buildProjectDisplayNameMap(unified, projects, t('chat.workspaceBoundLabel'))
  }, [projects, boundWorkspaces, sessions, worktreesByScope, t])

  const botNameById = useMemo(() => new Map(bots.map((b) => [b.bot_id, b.display_name])), [bots])
  const groupNameById = useMemo(() => new Map(groups.map((g) => [g.group_id, g.display_name])), [groups])

  const resolveBadgeLabel = useCallback(
    (sess: SessionSummary): string => {
      if (sess.workspace.kind !== 'unbound') {
        return projectDisplayNameMap.get(sess.workspace.scope_id) ?? readableWorkspaceName(sess.workspace, t('chat.workspaceBoundLabel'))
      }
      return sess.target.kind === 'group_chat'
        ? (groupNameById.get(sess.target.group_id) ?? t('sessions.catGroup'))
        : (botNameById.get(sess.target.bot_id) ?? t('sessions.catSingle'))
    },
    [projectDisplayNameMap, botNameById, groupNameById, t],
  )

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase()
    if (!q) return archivedSessions
    return archivedSessions.filter((sess) => sess.title.toLowerCase().includes(q) || resolveBadgeLabel(sess).toLowerCase().includes(q))
  }, [archivedSessions, search, resolveBadgeLabel])

  const handleRestore = async (sessionId: string) => {
    if (restoringIds[sessionId]) return
    setRestoringIds((prev) => ({ ...prev, [sessionId]: true }))
    try {
      await unarchiveSession(sessionId)
    } finally {
      setRestoringIds((prev) => {
        const next = { ...prev }
        delete next[sessionId]
        return next
      })
    }
  }

  const handleConfirmDelete = async () => {
    if (!deleteTarget || deleting) return
    setDeleting(true)
    try {
      const ok = await deleteSession(deleteTarget.session_id)
      if (ok) {
        await refreshArchivedSessions()
        setDeleteTarget(null)
      }
    } finally {
      setDeleting(false)
    }
  }

  return (
    <section
      data-slot="archived-sessions-panel"
      aria-label={t('storage.archivedSessionsTitle')}
      className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <Archive className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
          <h3 className="truncate text-[13.5px] font-semibold text-ink" title={t('storage.archivedSessionsTitle')}>
            {t('storage.archivedSessionsTitle')}
          </h3>
          <Badge variant="neutral" data-archived-sessions-count>
            <span className="font-mono tabular-nums">{archivedSessions.length}</span>
          </Badge>
        </div>
        <IconButton size="sm" label={t('common.refresh')} loading={archivedSessionsLoading} data-archived-sessions-refresh onClick={() => void refreshArchivedSessions()}>
          <RefreshCw className="size-3.5" />
        </IconButton>
      </div>

      <Input
        value={search}
        onChange={(e) => setSearch(e.target.value)}
        placeholder={t('storage.archivedSessionsSearchPlaceholder')}
        title={t('storage.archivedSessionsSearchPlaceholder')}
        aria-label={t('storage.archivedSessionsSearchPlaceholder')}
        data-archived-sessions-search
        leading={<Search className="size-3.5 text-ink-3" />}
        className="h-8 min-w-0 text-[12px]"
      />

      {filtered.length === 0 ? (
        <div data-slot="archived-sessions-empty" className="rounded-[var(--r-sm)] bg-inset px-3 py-4 text-center text-[12px] text-ink-3">
          {archivedSessions.length === 0 ? t('storage.archivedSessionsEmpty') : t('storage.archivedSessionsNoMatches')}
        </div>
      ) : (
        <div data-slot="archived-sessions-list" className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset shadow-[inset_0_0_0_1px_var(--line-soft)]">
          {filtered.map((sess) => {
            const restoring = Boolean(restoringIds[sess.session_id])
            const badgeLabel = resolveBadgeLabel(sess)
            return (
              <div key={sess.session_id} data-archived-session-row={sess.session_id} className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-[12px]">
                <div className="min-w-0 flex-1">
                  <div className="flex min-w-0 items-center gap-1.5">
                    <span className="min-w-0 truncate font-medium text-ink" title={sess.title}>{sess.title}</span>
                    <Badge variant="neutral" data-archived-session-badge={sess.session_id} className="max-w-[140px] shrink-0">
                      <span className="min-w-0 truncate" title={badgeLabel}>{badgeLabel}</span>
                    </Badge>
                  </div>
                  <div className="mt-0.5 font-mono text-[11px] text-ink-3 tabular-nums" data-archived-session-time>
                    {formatArchivedTimestamp(sess)}
                  </div>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button size="xs" variant="default" loading={restoring} disabled={restoring || deleting} data-archived-session-restore={sess.session_id} title={t('storage.archivedSessionRestoreBtn')} onClick={() => void handleRestore(sess.session_id)}>
                    <ArchiveRestore className="size-3 shrink-0" />
                    <span className="min-w-0 truncate">{t('storage.archivedSessionRestoreBtn')}</span>
                  </Button>
                  <Button size="xs" variant="ghost" className="text-red-ink" disabled={sess.is_running || restoring || deleting} data-archived-session-delete={sess.session_id} title={t('common.delete')} onClick={() => setDeleteTarget(sess)}>
                    <Trash2 className="size-3 shrink-0" />
                    <span className="min-w-0 truncate">{t('common.delete')}</span>
                  </Button>
                </div>
              </div>
            )
          })}
        </div>
      )}

      <Dialog open={Boolean(deleteTarget)} onOpenChange={(next) => { if (!next && !deleting) setDeleteTarget(null) }}>
        <DialogContent
          busy={deleting}
          data-slot="archived-delete-confirm-dialog"
          className="w-[min(440px,calc(100vw-32px))]"
          onOpenAutoFocus={(e) => { e.preventDefault(); cancelBtnRef.current?.focus() }}
          onEscapeKeyDown={(e) => { if (deleting) { e.preventDefault(); return } e.stopPropagation() }}
        >
          <DialogHeader>
            <DialogIcon tone="err"><Trash2 className="size-4" /></DialogIcon>
            <div className="min-w-0 flex-1">
              <DialogTitle>{t('sessions.deleteDialogTitle')}</DialogTitle>
              <DialogDescription className="mt-1">{t('sessions.deleteDialogDesc', { title: deleteTarget?.title ?? '' })}</DialogDescription>
            </div>
          </DialogHeader>
          <div data-slot="archived-delete-ledger-note" className="rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] leading-relaxed text-ink-2 ring-1 ring-line-soft">
            {t('sessions.deleteDialogLedgerNote')}
          </div>
          <DialogFooter>
            <Button ref={cancelBtnRef} size="sm" variant="default" disabled={deleting} data-archived-delete-cancel onClick={() => setDeleteTarget(null)}>
              {t('common.cancel')}
            </Button>
            <Button size="sm" variant="danger" loading={deleting} data-archived-delete-confirm onClick={() => void handleConfirmDelete()}>
              {t('sessions.deletePermanently')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </section>
  )
}
