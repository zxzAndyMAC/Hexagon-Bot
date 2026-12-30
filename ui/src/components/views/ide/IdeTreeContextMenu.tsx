// D37 File Tree Context Menu (file / directory / blank variants) + pure inline name validation.
// Keyboard navigable (↑/↓/Home/End/Enter/Esc), outside-click dismiss with focus restoration.
// Disables Rename & Move to Trash on `.git`, `.git/**`, and workspace root with honest hint.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  ChevronsDownUp,
  Copy,
  FilePlus,
  FolderOpen,
  FolderPlus,
  GitCompareArrows,
  MessageSquareQuote,
  Pencil,
  RefreshCw,
  Terminal,
  Trash2,
} from 'lucide-react'
import { isProtectedTreeRelPath } from './treeNamePolicy'

export type IdeTreeContextTarget =
  | { kind: 'file'; relPath: string; name: string }
  | { kind: 'directory'; relPath: string; name: string }
  | { kind: 'blank'; relDir: string }

export type IdeTreeContextAction =
  | 'view_diff'
  | 'quote_to_ai'
  | 'new_file'
  | 'new_folder'
  | 'rename'
  | 'copy_rel_path'
  | 'copy_abs_path'
  | 'reveal_in_finder'
  | 'open_in_terminal'
  | 'trash'
  | 'refresh'
  | 'collapse_all'

interface MenuItemSpec {
  type: 'item'
  action: IdeTreeContextAction
  label: string
  icon: typeof FilePlus
  danger?: boolean
  disabled?: boolean
  disabledHint?: string
}

interface MenuDividerSpec {
  type: 'divider'
}

type MenuRowSpec = MenuItemSpec | MenuDividerSpec

export interface IdeTreeContextMenuProps {
  open: boolean
  x: number
  y: number
  target: IdeTreeContextTarget | null
  returnFocusEl?: HTMLElement | null
  aiBusy?: boolean
  aiBusyHint?: string
  onAction: (action: IdeTreeContextAction, target: IdeTreeContextTarget) => void
  onClose: () => void
}

export function IdeTreeContextMenu({
  open,
  x,
  y,
  target,
  returnFocusEl,
  aiBusy = false,
  aiBusyHint,
  onAction,
  onClose,
}: IdeTreeContextMenuProps) {
  const { t } = useTranslation()
  const menuRef = useRef<HTMLDivElement | null>(null)
  const [focusedIdx, setFocusedIdx] = useState(0)

  const rows = useMemo<MenuRowSpec[]>(() => {
    if (!target) return []
    const busyHint = aiBusy ? (aiBusyHint ?? t('ide.aiStreamingBusyActionHint')) : undefined
    if (target.kind === 'blank') {
      return [
        { type: 'item', action: 'new_file', label: t('ide.newFile'), icon: FilePlus, disabled: aiBusy, disabledHint: busyHint },
        { type: 'item', action: 'new_folder', label: t('ide.newFolder'), icon: FolderPlus, disabled: aiBusy, disabledHint: busyHint },
        { type: 'divider' },
        { type: 'item', action: 'refresh', label: t('ide.refreshTree'), icon: RefreshCw },
        { type: 'item', action: 'collapse_all', label: t('ide.collapseAll'), icon: ChevronsDownUp },
      ]
    }
    const protectedEntry = isProtectedTreeRelPath(target.relPath)
    const protectedHint = protectedEntry ? t('ide.protectedEntryHint') : undefined
    const mutatingDisabled = protectedEntry || aiBusy
    const mutatingHint = protectedEntry ? protectedHint : busyHint

    if (target.kind === 'file') {
      return [
        { type: 'item', action: 'view_diff', label: t('ide.ctxViewDiff'), icon: GitCompareArrows },
        { type: 'item', action: 'quote_to_ai', label: t('ide.ctxQuoteFileToAi'), icon: MessageSquareQuote },
        { type: 'divider' },
        {
          type: 'item',
          action: 'rename',
          label: t('ide.ctxRename'),
          icon: Pencil,
          disabled: mutatingDisabled,
          disabledHint: mutatingHint,
        },
        { type: 'item', action: 'copy_rel_path', label: t('ide.ctxCopyRelPath'), icon: Copy },
        { type: 'item', action: 'copy_abs_path', label: t('ide.ctxCopyAbsPath'), icon: Copy },
        { type: 'divider' },
        { type: 'item', action: 'reveal_in_finder', label: t('ide.revealInFinder'), icon: FolderOpen },
        { type: 'item', action: 'open_in_terminal', label: t('ide.ctxOpenTerminal'), icon: Terminal },
        { type: 'divider' },
        {
          type: 'item',
          action: 'trash',
          label: t('ide.ctxMoveToTrash'),
          icon: Trash2,
          danger: true,
          disabled: mutatingDisabled,
          disabledHint: mutatingHint,
        },
      ]
    }

    return [
      { type: 'item', action: 'new_file', label: t('ide.newFile'), icon: FilePlus, disabled: aiBusy, disabledHint: busyHint },
      { type: 'item', action: 'new_folder', label: t('ide.newFolder'), icon: FolderPlus, disabled: aiBusy, disabledHint: busyHint },
      { type: 'item', action: 'quote_to_ai', label: t('ide.ctxQuoteDirToAi'), icon: MessageSquareQuote },
      { type: 'divider' },
      {
        type: 'item',
        action: 'rename',
        label: t('ide.ctxRename'),
        icon: Pencil,
        disabled: mutatingDisabled,
        disabledHint: mutatingHint,
      },
      { type: 'item', action: 'copy_rel_path', label: t('ide.ctxCopyRelPath'), icon: Copy },
      { type: 'item', action: 'copy_abs_path', label: t('ide.ctxCopyAbsPath'), icon: Copy },
      { type: 'divider' },
      { type: 'item', action: 'reveal_in_finder', label: t('ide.revealInFinder'), icon: FolderOpen },
      { type: 'item', action: 'open_in_terminal', label: t('ide.ctxOpenTerminalHere'), icon: Terminal },
      { type: 'divider' },
      {
        type: 'item',
        action: 'trash',
        label: t('ide.ctxMoveToTrash'),
        icon: Trash2,
        danger: true,
        disabled: mutatingDisabled,
        disabledHint: mutatingHint,
      },
    ]
  }, [target, t, aiBusy, aiBusyHint])

  const enabledIndices = useMemo(
    () =>
      rows.reduce<number[]>((acc, row, idx) => {
        if (row.type === 'item' && !row.disabled) acc.push(idx)
        return acc
      }, []),
    [rows],
  )

  const activeFocusedIdx = enabledIndices.includes(focusedIdx) ? focusedIdx : (enabledIndices[0] ?? 0)

  useEffect(() => {
    if (!open) return
    requestAnimationFrame(() => menuRef.current?.focus())
  }, [open])

  useEffect(() => {
    if (!open) return
    const handlePointerDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        onClose()
        returnFocusEl?.focus()
      }
    }
    const handleWindowBlur = () => onClose()
    window.addEventListener('mousedown', handlePointerDown, true)
    window.addEventListener('blur', handleWindowBlur)
    return () => {
      window.removeEventListener('mousedown', handlePointerDown, true)
      window.removeEventListener('blur', handleWindowBlur)
    }
  }, [open, onClose, returnFocusEl])

  if (!open || !target) return null

  const clampedX = typeof window !== 'undefined' ? Math.min(x, Math.max(8, window.innerWidth - 210)) : x
  const clampedY = typeof window !== 'undefined' ? Math.min(y, Math.max(8, window.innerHeight - 300)) : y

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key === 'Escape') {
      e.preventDefault()
      e.stopPropagation()
      onClose()
      returnFocusEl?.focus()
      return
    }
    if (enabledIndices.length === 0) return
    const curPos = enabledIndices.indexOf(activeFocusedIdx)
    if (e.key === 'ArrowDown') {
      e.preventDefault()
      const next = enabledIndices[(curPos + 1) % enabledIndices.length]
      setFocusedIdx(next)
    } else if (e.key === 'ArrowUp') {
      e.preventDefault()
      const prev = enabledIndices[(curPos - 1 + enabledIndices.length) % enabledIndices.length]
      setFocusedIdx(prev)
    } else if (e.key === 'Home') {
      e.preventDefault()
      setFocusedIdx(enabledIndices[0])
    } else if (e.key === 'End') {
      e.preventDefault()
      setFocusedIdx(enabledIndices[enabledIndices.length - 1])
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      const row = rows[activeFocusedIdx]
      if (row && row.type === 'item' && !row.disabled) {
        onClose()
        onAction(row.action, target)
      }
    }
  }

  return (
    <div
      ref={menuRef}
      role="menu"
      tabIndex={-1}
      data-slot="ide-tree-context-menu"
      data-ide-context-kind={target.kind}
      style={{ left: `${clampedX}px`, top: `${clampedY}px` }}
      onKeyDown={handleKeyDown}
      className="fixed z-40 min-w-[188px] rounded-[var(--r-card)] bg-surface p-1 text-[12px] text-ink shadow-[var(--shadow-overlay)] ring-1 ring-line-strong outline-none"
    >
      {rows.map((row, idx) => {
        if (row.type === 'divider') {
          return <div key={`div-${idx}`} role="separator" className="my-1 h-px bg-line-soft" />
        }
        const IconComp = row.icon
        const active = idx === activeFocusedIdx && !row.disabled
        return (
          <button
            key={row.action}
            type="button"
            role="menuitem"
            disabled={row.disabled}
            data-ide-ctx-action={row.action}
            title={row.disabledHint}
            onMouseEnter={() => {
              if (!row.disabled) setFocusedIdx(idx)
            }}
            onClick={() => {
              if (row.disabled) return
              onClose()
              onAction(row.action, target)
            }}
            className={[
              'flex h-7 w-full min-w-0 cursor-pointer items-center gap-2 rounded-[6px] px-2 text-left transition-colors',
              row.disabled
                ? 'cursor-not-allowed opacity-45'
                : active
                  ? 'bg-hover-2'
                  : 'hover:bg-hover',
              row.danger ? 'text-red-ink' : 'text-ink',
            ].join(' ')}
          >
            <IconComp className="size-3.5 shrink-0 opacity-80" aria-hidden="true" />
            <span className="min-w-0 flex-1 truncate">{row.label}</span>
          </button>
        )
      })}
    </div>
  )
}
