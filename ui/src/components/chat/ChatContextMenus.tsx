// D29-11 Unified FileContextMenu & Selection-Aware MessageContextMenu.
// Auto-switches to FileMenu when right-clicking a file chip inside a message (zero double menus);
// NEVER attaches to approval buttons.
import { useRef, useState, type HTMLAttributes, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { Copy, FileCode2, GitBranch, MessageSquarePlus, MessageSquareQuote, Pencil, Reply } from 'lucide-react'
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuTrigger,
} from '@/components/ui/context-menu'
import { useAppStore } from '@/store'
import { toastOk } from '@/toast'

const SNAPSHOT_MS = 1000
const IS_MAC =
  typeof navigator !== 'undefined' && /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent)

function selectionWithin(host: HTMLElement): string | null {
  const sel = window.getSelection()
  if (!sel || sel.isCollapsed || sel.rangeCount === 0) return null
  const text = sel.toString().trim()
  if (!text) return null
  if (sel.anchorNode && host.contains(sel.anchorNode) && sel.focusNode && host.contains(sel.focusNode)) {
    return text
  }
  return null
}

function fileHitAt(target: EventTarget | null): { path: string; line?: number } | null {
  const el = target instanceof Element ? target : null
  if (!el) return null
  const fileEl = el.closest<HTMLElement>('[data-file-path]')
  if (fileEl?.dataset.filePath) {
    const rawLine = fileEl.dataset.fileLine
    const line = rawLine ? Number.parseInt(rawLine, 10) : undefined
    return { path: fileEl.dataset.filePath, line: line && Number.isFinite(line) ? line : undefined }
  }
  return null
}

export function FileMenuItems({
  path,
  line,
  noInsert = false,
  onFocusMove,
}: {
  path: string
  line?: number
  noInsert?: boolean
  onFocusMove?: () => void
}) {
  const { t } = useTranslation()
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const snapshots = useAppStore((s) => s.snapshots)
  const openWorkspaceFile = useAppStore((s) => s.openWorkspaceFile)
  const insertComposerText = useAppStore((s) => s.insertComposerText)

  const ws = activeSessionId ? snapshots[activeSessionId]?.summary.workspace : undefined
  const scopeId = ws && ws.kind !== 'unbound' ? ws.scope_id : null
  const refStr = line ? `${path}:${line}` : path

  return (
    <>
      {activeSessionId && scopeId && (
        <ContextMenuItem
          data-ctx-item="open"
          icon={<FileCode2 className="size-3.5 text-ink-3" />}
          onSelect={() => void openWorkspaceFile(activeSessionId, scopeId, path, line)}
        >
          {t('ctx.openInIde')}
        </ContextMenuItem>
      )}
      {!noInsert && (
        <ContextMenuItem
          data-ctx-item="insert"
          icon={<MessageSquarePlus className="size-3.5 text-ink-3" />}
          onSelect={() => {
            onFocusMove?.()
            insertComposerText(`#${refStr} `)
          }}
        >
          {t('ctx.insertToComposer')}
        </ContextMenuItem>
      )}
      <ContextMenuSeparator />
      <ContextMenuItem
        data-ctx-item="copyPath"
        icon={<Copy className="size-3.5 text-ink-3" />}
        onSelect={() => {
          void navigator.clipboard?.writeText(refStr).catch(() => {})
          toastOk(t('ctx.copiedPath'))
        }}
      >
        {t('ctx.copyPath')}
      </ContextMenuItem>
    </>
  )
}

export function FileContextMenu({ path, line, noInsert, children }: { path: string; line?: number; noInsert?: boolean; children: ReactNode }) {
  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>{children}</ContextMenuTrigger>
      <ContextMenuContent className="z-[90] bg-surface">
        <FileMenuItems path={path} line={line} noInsert={noInsert} />
      </ContextMenuContent>
    </ContextMenu>
  )
}

export interface MessageContextMenuProps extends HTMLAttributes<HTMLDivElement> {
  messageKey: string
  body: string
  onQuickReply: (selectedText?: string | null) => void
  onEditAndRegenerate?: () => void
  editDisabled?: boolean
  onForkFromHere?: () => void
  forkDisabled?: boolean
  children: ReactNode
}

export function MessageContextMenu({
  messageKey,
  body,
  onQuickReply,
  onEditAndRegenerate,
  editDisabled,
  onForkFromHere,
  forkDisabled,
  children,
  ...rest
}: MessageContextMenuProps) {
  const { t } = useTranslation()
  const insertComposerText = useAppStore((s) => s.insertComposerText)
  const snapshot = useRef<{ text: string | null; at: number } | null>(null)
  const skipRestore = useRef(false)
  const [scopedText, setScopedText] = useState<string | null>(null)
  const [fileHit, setFileHit] = useState<{ path: string; line?: number } | null>(null)

  const hasSelection = scopedText !== null

  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <div
          data-msg-menu-host={messageKey}
          {...rest}
          onMouseDownCapture={(e) => {
            if (e.button !== 2 && !(IS_MAC && e.ctrlKey)) return
            snapshot.current = { text: selectionWithin(e.currentTarget), at: Date.now() }
          }}
          onContextMenu={(e) => {
            const target = e.target === e.currentTarget ? document.activeElement : e.target
            setFileHit(fileHitAt(target))
            const snap = snapshot.current
            snapshot.current = null
            setScopedText(snap && Date.now() - snap.at < SNAPSHOT_MS ? snap.text : selectionWithin(e.currentTarget))
          }}
        >
          {children}
        </div>
      </ContextMenuTrigger>
      <ContextMenuContent
        data-msg-menu={messageKey}
        className="z-[90] bg-surface"
        onCloseAutoFocus={(e) => {
          if (skipRestore.current) {
            skipRestore.current = false
            e.preventDefault()
          }
        }}
      >
        {fileHit ? (
          <FileMenuItems
            path={fileHit.path}
            line={fileHit.line}
            onFocusMove={() => {
              skipRestore.current = true
            }}
          />
        ) : (
          <>
            <ContextMenuItem
              data-ctx-item="quickReply"
              icon={<Reply className="size-3.5 text-ink-3" />}
              onSelect={() => {
                skipRestore.current = true
                onQuickReply(scopedText)
              }}
            >
              {t(hasSelection ? 'ctx.quickReplySelection' : 'ctx.quickReply')}
            </ContextMenuItem>
            <ContextMenuItem
              data-ctx-item="copy"
              icon={<Copy className="size-3.5 text-ink-3" />}
              onSelect={() => {
                void navigator.clipboard?.writeText(scopedText ?? body).catch(() => {})
                toastOk(t('common.copied'))
              }}
            >
              {t(hasSelection ? 'ctx.copySelection' : 'ctx.copy')}
            </ContextMenuItem>
            <ContextMenuItem
              data-ctx-item="quote"
              icon={<MessageSquareQuote className="size-3.5 text-ink-3" />}
              onSelect={() => {
                skipRestore.current = true
                const text = (scopedText ?? body).slice(0, 320)
                insertComposerText(`> ${text.replace(/\n/g, '\n> ')}\n\n`)
              }}
            >
              {t(hasSelection ? 'ctx.quoteSelection' : 'ctx.quoteToComposer')}
            </ContextMenuItem>
            {(onEditAndRegenerate || onForkFromHere) && <ContextMenuSeparator />}
            {onEditAndRegenerate && (
              <ContextMenuItem
                data-ctx-item="editAndRegenerate"
                disabled={editDisabled}
                icon={<Pencil className="size-3.5 text-ink-3" />}
                onSelect={() => {
                  skipRestore.current = true
                  onEditAndRegenerate()
                }}
              >
                {t('chat.editAndRegenerate')}
              </ContextMenuItem>
            )}
            {onForkFromHere && (
              <ContextMenuItem
                data-ctx-item="forkFromHere"
                disabled={forkDisabled}
                icon={<GitBranch className="size-3.5 text-ink-3" />}
                onSelect={() => {
                  skipRestore.current = true
                  onForkFromHere()
                }}
              >
                {t('chat.forkFromHere')}
              </ContextMenuItem>
            )}
          </>
        )}
      </ContextMenuContent>
    </ContextMenu>
  )
}
