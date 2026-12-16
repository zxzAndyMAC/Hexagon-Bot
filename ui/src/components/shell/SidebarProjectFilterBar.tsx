// Active project filter chip bar inside SidebarSessionsList (D39-4).
import { useTranslation } from 'react-i18next'
import { Folder, FolderGit2, MessageSquarePlus, X } from 'lucide-react'
import type { UnifiedProjectItem } from '@/lib/projectsModel'

export function SidebarProjectFilterBar({
  project,
  onNewChat,
  onClear,
}: {
  project: UnifiedProjectItem
  onNewChat: () => void
  onClear: () => void
}) {
  const { t } = useTranslation()
  return (
    <div
      data-slot="sidebar-project-filter-bar"
      data-filter-scope-id={project.scopeId}
      className="mx-2 mb-1.5 flex items-center gap-1.5 rounded-[var(--r-sm)] bg-hover-2 px-2 py-1 text-[11.5px] text-ink ring-1 ring-line"
    >
      {project.kind === 'git_repo' ? (
        <FolderGit2 className="size-3 shrink-0 text-ink-2" />
      ) : (
        <Folder className="size-3 shrink-0 text-ink-2" />
      )}
      <span className="min-w-0 flex-1 truncate font-medium">{project.displayName}</span>
      <button
        type="button"
        data-project-filter-new-chat
        aria-label={t('projects.newChatInProject')}
        title={t('projects.newChatInProject')}
        onClick={onNewChat}
        className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-xs)] text-ink-2 transition-colors hover:bg-hover hover:text-ink"
      >
        <MessageSquarePlus className="size-3" />
      </button>
      <button
        type="button"
        data-project-filter-clear
        aria-label={t('projects.clearProjectFilter')}
        title={t('projects.clearProjectFilter')}
        onClick={onClear}
        className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-xs)] text-ink-2 transition-colors hover:bg-hover hover:text-ink"
      >
        <X className="size-3" />
      </button>
    </div>
  )
}
