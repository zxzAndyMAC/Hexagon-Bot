// ADE-CORE-P2 Wave P2-B: Hardened `SafeCloneDialog`.
// Enforces strict URL allowlist (`https://`, `ssh://`, `git@`), blocking `ext::`, `file://`,
// `fd::`, `http://`, leading `-`, userinfo `@` on `https://`, and whitespace/control characters.
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Download, ShieldAlert, ShieldCheck, X } from 'lucide-react'
import { useAppStore } from '@/store'
import { validateSafeCloneUrl } from '@/stores/workspaceWorkbenchSlice'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'

export function SafeCloneDialog() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.safeCloneDialogOpen)
  const setOpen = useAppStore((s) => s.setSafeCloneDialogOpen)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const activeCloneId = useAppStore((s) => s.activeCloneId)
  const cloneProgressById = useAppStore((s) => s.cloneProgressById)
  const cloneBusy = useAppStore((s) => Boolean(s.workbenchP2BusyByKey['clone:active']))
  const cloneRepository = useAppStore((s) => s.cloneRepository)

  const [urlDraft, setUrlDraft] = useState('')
  const [targetDirName, setTargetDirName] = useState('')
  const [parentScopeId, setParentScopeId] = useState('')
  const [shallow, setShallow] = useState(true)

  const effectiveParent = parentScopeId || boundWorkspaces[0]?.scope_id || ''
  const urlValidation = useMemo(
    () => (urlDraft.length > 0 ? validateSafeCloneUrl(urlDraft) : null),
    [urlDraft],
  )
  const progress = activeCloneId ? (cloneProgressById[activeCloneId] ?? null) : null
  const canSubmit =
    Boolean(urlValidation?.ok) &&
    targetDirName.trim().length > 0 &&
    !targetDirName.trim().startsWith('.') &&
    Boolean(effectiveParent) &&
    !cloneBusy

  const handleSubmit = async () => {
    if (!canSubmit) return
    await cloneRepository({
      repositoryUrl: urlDraft,
      parentWorkspaceScopeId: effectiveParent,
      targetDirName: targetDirName.trim(),
      shallow,
    })
  }

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent
        data-slot="safe-clone-dialog"
        className="flex w-[min(520px,calc(100vw-32px))] flex-col gap-4 p-5"
      >
        <DialogHeader>
          <DialogIcon tone="mute">
            <Download className="size-4" />
          </DialogIcon>
          <div className="min-w-0 flex-1">
            <DialogTitle>{t('p2b.safeCloneTitle')}</DialogTitle>
            <DialogDescription>{t('p2b.safeCloneSubtitle')}</DialogDescription>
          </div>
          <IconButton label={t('common.close')} size="sm" onClick={() => setOpen(false)}>
            <X className="size-3.5" />
          </IconButton>
        </DialogHeader>

        <div className="flex flex-col gap-3">
          <div className="flex flex-col gap-1">
            <label className="text-[12px] font-medium text-ink-2" htmlFor="safe-clone-url">
              {t('p2b.safeCloneUrlLabel')}
            </label>
            <Input
              id="safe-clone-url"
              value={urlDraft}
              onChange={(e) => setUrlDraft(e.target.value)}
              placeholder="https://github.com/owner/repo.git"
              data-safe-clone-url-input
              className="font-mono text-[12px]"
            />
            {urlValidation && !urlValidation.ok && (
              <p
                role="alert"
                data-safe-clone-url-error={urlValidation.code}
                className="flex items-center gap-1 text-[11.5px] text-red-ink"
              >
                <ShieldAlert className="size-3.5 shrink-0" />
                <span>{t(`p2b.cloneUrlError.${urlValidation.code}`)}</span>
              </p>
            )}
            {urlValidation?.ok && (
              <p
                data-safe-clone-url-valid
                className="flex items-center gap-1 text-[11.5px] text-green-ink"
              >
                <ShieldCheck className="size-3.5 shrink-0" />
                <span>{t('p2b.cloneUrlSafe')}</span>
              </p>
            )}
          </div>

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <div className="flex flex-col gap-1">
              <label className="text-[12px] font-medium text-ink-2" htmlFor="safe-clone-dir">
                {t('p2b.safeCloneDirLabel')}
              </label>
              <Input
                id="safe-clone-dir"
                value={targetDirName}
                onChange={(e) => setTargetDirName(e.target.value)}
                placeholder="my-repo"
                data-safe-clone-dir-input
                className="font-mono text-[12px]"
              />
            </div>

            <div className="flex flex-col gap-1">
              <span className="text-[12px] font-medium text-ink-2">
                {t('p2b.safeCloneParentLabel')}
              </span>
              <Select value={effectiveParent} onValueChange={setParentScopeId}>
                <SelectTrigger aria-label={t('p2b.safeCloneParentLabel')} data-safe-clone-parent-select>
                  <SelectValue placeholder={t('p2b.safeCloneParentLabel')} />
                </SelectTrigger>
                <SelectContent>
                  {boundWorkspaces.map((ws) => (
                    <SelectItem key={ws.scope_id} value={ws.scope_id}>
                      {readableWorkspaceName(ws, ws.scope_id)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          </div>

          <label className="flex items-center gap-2 text-[12px] text-ink-2">
            <Switch
              checked={shallow}
              onCheckedChange={setShallow}
              aria-label={t('p2b.safeCloneShallow')}
              data-safe-clone-shallow-switch
            />
            <span>{t('p2b.safeCloneShallow')}</span>
          </label>

          {progress && (
            <div
              data-slot="safe-clone-progress"
              className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2.5"
            >
              <div className="flex items-center justify-between text-[12px]">
                <span className="font-medium text-ink">
                  {t(`p2b.cloneStage.${progress.stage ?? 'starting'}`)}
                </span>
                <span className="font-mono text-ink-2 tabular-nums">
                  {progress.percent ?? 0}%
                </span>
              </div>
              <div
                role="progressbar"
                aria-valuenow={progress.percent ?? 0}
                aria-valuemin={0}
                aria-valuemax={100}
                className="h-1.5 w-full overflow-hidden rounded-full bg-hover"
              >
                <div
                  className="h-full rounded-full bg-primary transition-[width] duration-150"
                  style={{ width: `${Math.min(100, progress.percent ?? 0)}%` }}
                />
              </div>
              {progress.message && (
                <p className="text-[11.5px] text-ink-3">{progress.message}</p>
              )}
            </div>
          )}
        </div>

        <DialogFooter>
          <Button size="sm" variant="default" onClick={() => setOpen(false)}>
            {t('common.close')}
          </Button>
          <Button
            size="sm"
            variant="primary"
            loading={cloneBusy}
            disabled={!canSubmit}
            data-safe-clone-submit-btn
            onClick={() => void handleSubmit()}
          >
            <Download className="size-3.5" />
            {t('p2b.safeCloneSubmit')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
