// Wave 3.4A External Ecosystem Read-Only Import Modal (540px Dialog, W34A-UX §3.2.3).
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, Download, Lock, RefreshCw, Sparkles, X } from 'lucide-react'
import type { EcosystemImportItem, EcosystemItemKind, EcosystemSourceKind } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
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

const SOURCE_META: { kind: EcosystemSourceKind; label: string; iconKey: string }[] = [
  { kind: 'claude_code', label: 'Claude Code', iconKey: 'claude-code' },
  { kind: 'codex', label: 'Codex', iconKey: 'codex' },
  { kind: 'cursor', label: 'Cursor', iconKey: 'cursor' },
]

const ITEM_GROUP_ORDER: EcosystemItemKind[] = ['mcp_server', 'skill', 'rule_file', 'slash_command']

function buildDefaultSelectedIds(discovered: readonly EcosystemImportItem[]): Record<string, boolean> {
  const defaults: Record<string, boolean> = {}
  for (const item of discovered) {
    if (item.diff_status !== 'already_exists') {
      defaults[item.item_id] = true
    }
  }
  return defaults
}

function itemGroupLabelKey(kind: EcosystemItemKind): string {
  switch (kind) {
    case 'mcp_server':
      return 'ecosystem.groupMcp'
    case 'skill':
      return 'ecosystem.groupSkills'
    case 'rule_file':
      return 'ecosystem.groupRules'
    case 'slash_command':
      return 'ecosystem.groupSlashCommands'
  }
}

export function EcosystemImportPanel() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.ecosystemImportOpen)
  const setOpen = useAppStore((s) => s.setEcosystemImportOpen)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const sessions = useAppStore((s) => s.sessions)
  const items = useAppStore((s) => s.ecosystemItems)
  const aiHint = useAppStore((s) => s.ecosystemAiHint)
  const scanning = useAppStore((s) => s.ecosystemScanning)
  const importing = useAppStore((s) => s.ecosystemImporting)
  const lastResult = useAppStore((s) => s.ecosystemLastResult)
  const scanEcosystemConfigs = useAppStore((s) => s.scanEcosystemConfigs)
  const applyEcosystemImport = useAppStore((s) => s.applyEcosystemImport)

  const activeSession = useMemo(
    () => sessions.find((s) => s.session_id === activeSessionId) ?? null,
    [sessions, activeSessionId],
  )
  const activeWorkspaceScopeId =
    activeSession && activeSession.workspace.kind !== 'unbound'
      ? activeSession.workspace.scope_id
      : null

  const [prevOpen, setPrevOpen] = useState(open)
  const [step, setStep] = useState<1 | 2 | 3>(1)
  const [selectedIds, setSelectedIds] = useState<Record<string, boolean>>({})
  const [overwriteConflicts, setOverwriteConflicts] = useState(false)
  const mountedRef = useRef(true)
  const openRef = useRef(open)
  const scanSeqRef = useRef(0)

  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      scanSeqRef.current += 1
    }
  }, [])

  if (open !== prevOpen) {
    setPrevOpen(open)
    if (open) {
      setStep(1)
      setOverwriteConflicts(false)
    }
  }

  const handleOpenChange = (next: boolean) => {
    if (!next) {
      openRef.current = false
      scanSeqRef.current += 1
      setStep(1)
      setOverwriteConflicts(false)
    }
    setOpen(next)
  }

  const runScan = useCallback(async () => {
    const seq = ++scanSeqRef.current
    const discovered = await scanEcosystemConfigs(activeWorkspaceScopeId)
    if (!mountedRef.current || !openRef.current || seq !== scanSeqRef.current) return
    setSelectedIds(buildDefaultSelectedIds(discovered))
  }, [activeWorkspaceScopeId, scanEcosystemConfigs])

  useEffect(() => {
    openRef.current = open
    if (!open) {
      scanSeqRef.current += 1
      return
    }
    void runScan()
    return () => {
      scanSeqRef.current += 1
    }
  }, [open, runScan])

  const handleRescan = async () => {
    await runScan()
  }

  const countsBySource = useMemo(() => {
    const map = new Map<EcosystemSourceKind, number>()
    for (const item of items) {
      map.set(item.source, (map.get(item.source) ?? 0) + 1)
    }
    return map
  }, [items])

  const hasWorkspaceLocal = (countsBySource.get('workspace_local') ?? 0) > 0
  const visibleSources = hasWorkspaceLocal
    ? [...SOURCE_META, { kind: 'workspace_local' as const, label: t('ecosystem.sourceWorkspaceLocal'), iconKey: 'mcp' }]
    : SOURCE_META

  const groupedItems = useMemo(() => {
    return ITEM_GROUP_ORDER.map((kind) => ({
      kind,
      entries: items.filter((i) => i.kind === kind),
    })).filter((g) => g.entries.length > 0)
  }, [items])

  const selectedItemIds = useMemo(
    () => items.filter((i) => selectedIds[i.item_id]).map((i) => i.item_id),
    [items, selectedIds],
  )

  const handleImport = async () => {
    const summary = await applyEcosystemImport({
      workspaceScopeId: activeWorkspaceScopeId,
      selectedItemIds,
      overwriteConflicts,
    })
    if (summary) {
      setStep(3)
    }
  }

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent
        data-slot="ecosystem-import-dialog"
        className="flex max-h-[84vh] w-[min(540px,calc(100vw-32px))] flex-col overflow-hidden p-0"
      >
        <div className="border-b border-line-soft px-5 py-3.5">
          <DialogHeader>
            <DialogIcon tone="mute">
              <Download className="size-4" />
            </DialogIcon>
            <div className="min-w-0 flex-1">
              <DialogTitle>{t('ecosystem.title')}</DialogTitle>
              <DialogDescription>{t('ecosystem.subtitle')}</DialogDescription>
            </div>
            <IconButton label={t('common.close')} size="sm" onClick={() => handleOpenChange(false)}>
              <X className="size-3.5" />
            </IconButton>
          </DialogHeader>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
          {step === 1 && (
            <div className="flex flex-col gap-3" data-ecosystem-step="1">
              <div className="flex items-center justify-between gap-2">
                <span className="text-[12px] font-medium text-ink-2">{t('ecosystem.step1Heading')}</span>
                <Button
                  size="xs"
                  variant="ghost"
                  loading={scanning}
                  data-ecosystem-rescan-btn
                  onClick={() => void handleRescan()}
                >
                  <RefreshCw className="size-3" />
                  {t('common.refresh')}
                </Button>
              </div>

              <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                {visibleSources.map((src) => {
                  const count = countsBySource.get(src.kind) ?? 0
                  return (
                    <div
                      key={src.kind}
                      data-ecosystem-source={src.kind}
                      className="flex flex-col gap-2 rounded-[var(--r-card)] bg-inset p-3 ring-1 ring-line-soft"
                    >
                      <div className="flex items-center gap-2">
                        <ProviderIcon iconKey={src.iconKey} size={20} />
                        <span className="truncate text-[12.5px] font-semibold text-ink">{src.label}</span>
                      </div>
                      <div className="text-[11.5px] text-ink-2">
                        {count > 0
                          ? t('ecosystem.foundCount', { count })
                          : t('ecosystem.notFoundOnMachine')}
                      </div>
                    </div>
                  )
                })}
              </div>

              <p className="m-0 text-[11.5px] text-ink-3">{t('ecosystem.readOnlyGuarantee')}</p>
            </div>
          )}

          {step === 2 && (
            <div className="flex flex-col gap-3" data-ecosystem-step="2">
              {aiHint && (
                <div
                  data-slot="ecosystem-ai-hint"
                  className="flex items-start gap-2 rounded-[var(--r-sm)] bg-inset p-2.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
                >
                  <Sparkles className="mt-0.5 size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
                  <span>{aiHint}</span>
                </div>
              )}

              <label className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink ring-1 ring-line-soft">
                <span className="truncate">{t('ecosystem.overwriteConflictsLabel')}</span>
                <Switch
                  checked={overwriteConflicts}
                  aria-label={t('ecosystem.overwriteConflictsLabel')}
                  data-ecosystem-overwrite-switch
                  onCheckedChange={setOverwriteConflicts}
                />
              </label>

              {groupedItems.map((group) => (
                <div key={group.kind} className="flex flex-col gap-1.5">
                  <span className="text-[11.5px] font-semibold text-ink-2">{t(itemGroupLabelKey(group.kind))}</span>
                  <div className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset ring-1 ring-line-soft">
                    {group.entries.map((item) => {
                      const checked = Boolean(selectedIds[item.item_id])
                      const hasSecrets = (item.redacted_secret_keys?.length ?? 0) > 0
                      return (
                        <label
                          key={item.item_id}
                          data-ecosystem-item={item.item_id}
                          className="flex cursor-pointer items-start gap-2.5 px-3 py-2 text-[12px] hover:bg-hover/60"
                        >
                          <input
                            type="checkbox"
                            checked={checked}
                            data-ecosystem-checkbox={item.item_id}
                            onChange={(e) =>
                              setSelectedIds((prev) => ({ ...prev, [item.item_id]: e.target.checked }))
                            }
                            className="mt-0.5 shrink-0"
                          />
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <span className="truncate font-mono font-medium text-ink">{item.name}</span>
                              <Badge variant="neutral" data-ecosystem-diff={item.diff_status}>
                                {t(`ecosystem.diff.${item.diff_status}`)}
                              </Badge>
                            </div>
                            <div className="mt-0.5 truncate text-[11px] text-ink-2" title={item.summary}>
                              {item.summary}
                            </div>
                            {hasSecrets && (
                              <div
                                data-ecosystem-secret-notice={item.item_id}
                                className="mt-1 flex items-center gap-1 text-[11px] text-ink-3"
                              >
                                <Lock className="size-3 shrink-0" aria-hidden="true" />
                                <span>{t('ecosystem.secretRedactedNotice')}</span>
                              </div>
                            )}
                          </div>
                        </label>
                      )
                    })}
                  </div>
                </div>
              ))}
            </div>
          )}

          {step === 3 && lastResult && (
            <div className="flex flex-col gap-3" data-ecosystem-step="3">
              <div className="flex items-center gap-2 rounded-[var(--r-sm)] bg-inset p-3 text-[12.5px] text-ink ring-1 ring-line-soft">
                <Check className="size-4 shrink-0 text-ink" aria-hidden="true" />
                <span data-ecosystem-summary-text>
                  {t('ecosystem.importSummary', {
                    imported: lastResult.importedCount,
                    skipped: lastResult.skippedCount,
                  })}
                </span>
              </div>
              {lastResult.pendingKeychainBindings.length > 0 && (
                <div
                  data-ecosystem-pending-keychain
                  className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-3 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
                >
                  <div className="flex items-center gap-1.5 font-medium text-ink">
                    <Lock className="size-3.5 shrink-0" aria-hidden="true" />
                    <span>{t('ecosystem.pendingKeychainHeading')}</span>
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {lastResult.pendingKeychainBindings.map((key) => (
                      <Badge key={key} variant="line" className="font-mono">
                        {key}
                      </Badge>
                    ))}
                  </div>
                </div>
              )}
            </div>
          )}
        </div>

        <div className="border-t border-line-soft px-5 py-3">
          <DialogFooter>
            {step === 1 && (
              <>
                <Button size="sm" variant="default" onClick={() => handleOpenChange(false)}>
                  {t('common.cancel')}
                </Button>
                <Button
                  size="sm"
                  variant="ink"
                  disabled={scanning || items.length === 0}
                  data-ecosystem-next-btn
                  onClick={() => setStep(2)}
                >
                  {t('ecosystem.reviewItemsBtn', { count: items.length })}
                </Button>
              </>
            )}
            {step === 2 && (
              <>
                <Button size="sm" variant="default" onClick={() => setStep(1)}>
                  {t('common.back')}
                </Button>
                <Button
                  size="sm"
                  variant="ink"
                  loading={importing}
                  disabled={selectedItemIds.length === 0}
                  data-ecosystem-apply-btn
                  onClick={() => void handleImport()}
                >
                  {t('ecosystem.importSelectedBtn', { count: selectedItemIds.length })}
                </Button>
              </>
            )}
            {step === 3 && (
              <Button size="sm" variant="ink" data-ecosystem-done-btn onClick={() => handleOpenChange(false)}>
                {t('common.done')}
              </Button>
            )}
          </DialogFooter>
        </div>
      </DialogContent>
    </Dialog>
  )
}
