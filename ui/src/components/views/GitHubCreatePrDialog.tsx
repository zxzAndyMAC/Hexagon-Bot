// Controlled "Create Pull Request" dialog (`P0-8`, `INV-ADE-02`, B2 + N3, <= 380L).
// Owns all PR form draft state so typing never re-renders WorktreeGitHubPanel.
// Pre-validates title/body/base_branch aligned with `crates/hex-desktop/src/bridge/validation.rs:624-634`
// and rejects same-branch PRs (`approval.rs:568-571`).
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  MAX_GITHUB_PR_BODY_BYTES,
  MAX_GITHUB_PR_TITLE_BYTES,
  type GitRemoteInfo,
  type WorkspaceScopeId,
  type WorktreeSummary,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { isComposingEvent } from '@/keymap'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import { GitHubAvatar } from '@/components/ui/GitHubAvatar'
import { Input } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { Switch } from '@/components/ui/switch'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogError,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'

const utf8Encoder = new TextEncoder()

function utf8ByteLength(value: string): number {
  return utf8Encoder.encode(value).length
}

function hasControlChars(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || (code >= 0x7f && code <= 0x9f)) return true
  }
  return false
}

function isValidBaseBranch(raw: string): boolean {
  const branch = raw.trim()
  if (!branch || branch.length > 256) return false
  if (branch.startsWith('-') || branch.endsWith('.')) return false
  if (branch.includes('..') || branch.includes('@{')) return false
  if (/[\s~^?*[\]\\]/.test(branch) || hasControlChars(branch)) return false
  return branch.split('/').every((part) => part.length > 0 && !part.startsWith('.') && !part.endsWith('.lock'))
}

export interface GitHubCreatePrDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  scopeId: WorkspaceScopeId
  resolvedRemote: GitRemoteInfo | null
  activeWorktrees: WorktreeSummary[]
  onCreated: () => void
}

export function GitHubCreatePrDialog({
  open,
  onOpenChange,
  scopeId,
  resolvedRemote,
  activeWorktrees,
  onCreated,
}: GitHubCreatePrDialogProps) {
  const { t } = useTranslation()
  const clientMode = useAppStore((s) => s.client.mode)
  const connectors = useAppStore((s) => s.connectors)
  const createGitHubPullRequest = useAppStore((s) => s.createGitHubPullRequest)

  const [prWorktreeId, setPrWorktreeId] = useState('')
  const [prTitle, setPrTitle] = useState('')
  const [prBaseBranch, setPrBaseBranch] = useState('main')
  const [prBody, setPrBody] = useState('')
  const [prDraft, setPrDraft] = useState(false)
  const [prDemoConfirm, setPrDemoConfirm] = useState(false)
  const [prSubmitting, setPrSubmitting] = useState(false)
  const [prError, setPrError] = useState<string | null>(null)
  const mountedRef = useRef(true)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  // Workspace-switch hygiene: reset all PR draft fields whenever workspace scope changes.
  const [syncedScopeId, setSyncedScopeId] = useState<WorkspaceScopeId>(scopeId)
  if (scopeId !== syncedScopeId) {
    setSyncedScopeId(scopeId)
    setPrWorktreeId('')
    setPrTitle('')
    setPrBaseBranch('main')
    setPrBody('')
    setPrDraft(false)
    setPrDemoConfirm(false)
    setPrError(null)
  }

  // Clear transient confirmation/error each time the dialog opens fresh.
  const [syncedOpen, setSyncedOpen] = useState(open)
  if (open !== syncedOpen) {
    setSyncedOpen(open)
    if (open) {
      setPrError(null)
      setPrDemoConfirm(false)
      if (!prWorktreeId || !activeWorktrees.some((w) => w.worktree_id === prWorktreeId)) {
        const preferred = activeWorktrees.find((w) => w.branch_name !== prBaseBranch.trim()) ?? activeWorktrees[0]
        setPrWorktreeId(preferred?.worktree_id ?? '')
      }
    }
  }

  const repoSlug = resolvedRemote ? `${resolvedRemote.owner}/${resolvedRemote.repo}` : null
  const connectedGitHub = connectors.find((c) => c.kind === 'github' && c.status === 'connected') ?? null
  const preferredPrWorktree =
    activeWorktrees.find((w) => w.branch_name !== prBaseBranch.trim()) ?? activeWorktrees[0]
  const effectivePrWorktreeId =
    (prWorktreeId && activeWorktrees.some((w) => w.worktree_id === prWorktreeId)
      ? prWorktreeId
      : preferredPrWorktree?.worktree_id) ?? ''
  const selectedPrWorktree = activeWorktrees.find((w) => w.worktree_id === effectivePrWorktreeId) ?? null

  const trimmedTitle = prTitle.trim()
  const trimmedBase = prBaseBranch.trim()

  // Live pre-validation aligned with crates/hex-desktop/src/bridge/validation.rs & approval.rs
  let validationError: string | null = null
  if (trimmedTitle.length > 0 && (utf8ByteLength(prTitle) > MAX_GITHUB_PR_TITLE_BYTES || hasControlChars(prTitle))) {
    validationError = t('git.prTitleInvalid')
  } else if (utf8ByteLength(prBody) > MAX_GITHUB_PR_BODY_BYTES) {
    validationError = t('git.prBodyTooLong')
  } else if (trimmedBase.length > 0 && !isValidBaseBranch(trimmedBase)) {
    validationError = t('git.prBaseBranchInvalid')
  } else if (selectedPrWorktree && trimmedBase.length > 0 && selectedPrWorktree.branch_name === trimmedBase) {
    validationError = t('git.prSameBranchError')
  }

  const displayedPrError = validationError ?? prError

  const handleSubmit = async () => {
    if (prSubmitting || !resolvedRemote || !effectivePrWorktreeId) return
    if (!trimmedTitle || !trimmedBase) {
      setPrError(t('git.prFieldsRequired'))
      return
    }
    if (validationError) {
      setPrError(validationError)
      return
    }

    const capturedClient = useAppStore.getState().client
    const capturedScope = scopeId
    setPrSubmitting(true)
    setPrError(null)
    try {
      const result = await createGitHubPullRequest({
        workspaceScopeId: capturedScope,
        worktreeId: effectivePrWorktreeId,
        title: trimmedTitle,
        body: prBody,
        baseBranch: trimmedBase,
        draft: prDraft,
        demoApproved: clientMode === 'demo' ? prDemoConfirm : false,
      })
      if (!mountedRef.current || useAppStore.getState().client !== capturedClient) return
      if (result.ok) {
        onOpenChange(false)
        setPrTitle('')
        setPrBody('')
        setPrDraft(false)
        setPrDemoConfirm(false)
        setPrError(null)
        onCreated()
      } else if (!result.cancelled) {
        // Preserve user draft on error so nothing is lost.
        setPrError(result.error)
      }
    } finally {
      if (mountedRef.current) setPrSubmitting(false)
    }
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(nextOpen) => {
        if (!nextOpen && prSubmitting) return
        onOpenChange(nextOpen)
      }}
    >
      <DialogContent
        busy={prSubmitting}
        data-slot="github-create-pr-dialog"
        className="w-[min(520px,calc(100vw-32px))] max-h-[85vh] overflow-y-auto"
      >
        <DialogHeader>
          <DialogIcon tone="info">
            <Icon name="branch" size={16} />
          </DialogIcon>
          <div className="min-w-0 flex-1">
            <DialogTitle>{t('git.createPrDialogTitle')}</DialogTitle>
            <DialogDescription className="flex flex-wrap items-center gap-1.5">
              <span>
                {repoSlug ? t('git.createPrDialogDesc', { repo: repoSlug }) : t('git.noRemoteTitle')}
              </span>
              {connectedGitHub && (
                <span
                  data-github-create-pr-account
                  className="inline-flex min-w-0 items-center gap-1 text-[11.5px] text-ink-2"
                >
                  <GitHubAvatar
                    size={20}
                    avatarHash={connectedGitHub.avatar_hash}
                    handle={connectedGitHub.account_display}
                    title={connectedGitHub.account_display ?? connectedGitHub.display_name}
                  />
                  {connectedGitHub.account_display && (
                    <span className="truncate font-mono text-[11px]">{connectedGitHub.account_display}</span>
                  )}
                </span>
              )}
            </DialogDescription>
          </div>
        </DialogHeader>

        <form
          className="flex flex-col gap-2.5 text-[12px]"
          onSubmit={(e) => {
            e.preventDefault()
            void handleSubmit()
          }}
        >
          {activeWorktrees.length > 0 && (
            <div className="flex flex-col gap-1">
              <label className="text-[11px] font-medium text-ink-2">{t('git.prWorktreeLabel')}</label>
              <StyledSelect
                data-pr-worktree-select
                size="sm"
                value={effectivePrWorktreeId}
                onValueChange={setPrWorktreeId}
                options={activeWorktrees.map((wt) => ({
                  value: wt.worktree_id,
                  label: `${wt.branch_name} (${wt.display_label})`,
                }))}
              />
            </div>
          )}

          <div className="flex flex-col gap-1">
            <label className="text-[11px] font-medium text-ink-2">{t('git.prTitleLabel')}</label>
            <Input
              data-pr-title-input
              value={prTitle}
              onChange={(e) => setPrTitle(e.target.value)}
              onKeyDown={(e) => {
                if (isComposingEvent(e)) return
              }}
              placeholder={t('git.prTitlePlaceholder')}
              aria-label={t('git.prTitleLabel')}
              disabled={prSubmitting}
            />
          </div>

          <div className="flex flex-col gap-1">
            <label className="text-[11px] font-medium text-ink-2">{t('git.prBaseBranchLabel')}</label>
            <Input
              data-pr-base-input
              value={prBaseBranch}
              onChange={(e) => setPrBaseBranch(e.target.value)}
              onKeyDown={(e) => {
                if (isComposingEvent(e)) return
              }}
              placeholder="main"
              aria-label={t('git.prBaseBranchLabel')}
              className="font-mono text-[12px]"
              disabled={prSubmitting}
            />
          </div>

          <div className="flex flex-col gap-1">
            <label className="text-[11px] font-medium text-ink-2">{t('git.prBodyLabel')}</label>
            <textarea
              data-pr-body-input
              rows={4}
              value={prBody}
              onChange={(e) => setPrBody(e.target.value)}
              onKeyDown={(e) => {
                if (isComposingEvent(e)) return
              }}
              placeholder={t('git.prBodyPlaceholder')}
              aria-label={t('git.prBodyLabel')}
              disabled={prSubmitting}
              className="hx-focus w-full resize-y rounded-[var(--r-sm)] bg-field px-2.5 py-2 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line)] placeholder:text-ink-3"
            />
          </div>

          <div className="flex items-center justify-between rounded-[var(--r-sm)] bg-inset px-2.5 py-2">
            <span className="text-[12px] text-ink-2">{t('git.prDraftLabel')}</span>
            <Switch
              data-pr-draft-switch
              checked={prDraft}
              disabled={prSubmitting}
              aria-label={t('git.prDraftLabel')}
              onCheckedChange={setPrDraft}
            />
          </div>

          {clientMode === 'demo' ? (
            <label className="flex items-start gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]">
              <Checkbox
                data-pr-demo-confirm-checkbox
                checked={prDemoConfirm}
                disabled={prSubmitting}
                onCheckedChange={(checked) => setPrDemoConfirm(checked === true)}
              />
              <span>{t('git.prDemoApprovalConfirm')}</span>
            </label>
          ) : (
            <div className="rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]">
              {t('git.prLiveApprovalHint')}
            </div>
          )}

          {displayedPrError && <DialogError data-pr-dialog-error>{displayedPrError}</DialogError>}

          <DialogFooter>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              disabled={prSubmitting}
              data-pr-cancel-btn
              onClick={() => onOpenChange(false)}
            >
              {t('common.cancel')}
            </Button>
            <Button
              type="submit"
              size="sm"
              variant="primary"
              loading={prSubmitting}
              disabled={prSubmitting || !trimmedTitle || !trimmedBase || Boolean(validationError)}
              data-pr-submit-btn
            >
              {t('git.createPrSubmit')}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
