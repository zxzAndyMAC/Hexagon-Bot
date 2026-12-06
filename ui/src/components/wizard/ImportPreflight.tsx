// 导入预检区 ImportPreflight（components E10b §1，SPEC-18 §7.2/§9/§10.7，R3/R5）：
// 严格只消费 core DirReport 真值，不在前端重写权限裁决或路径归属。
// 包含：项目根与别名/外层 Git 子目录/显示名块 → 只读体检清单 → 三档分级（可继续警告 / 必须选择 / 阻断）
// 以及特例「已有项目」路由卡；慢 inspect_dir 加载态支持「放弃等待」（绝不假装已杀后台进程）。
import { useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import type { DirReport } from '../../api'
import { dirPicker } from '../../dirPicker'
import { bindingFor, formatBinding } from '../../keymap'
import { cn } from '@/lib/utils'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { CodeChip } from '@/components/ui/code-chip'
import { Field, Input } from '@/components/ui/input'
import { RadioGroup, RadioGroupItem } from '@/components/ui/radio-group'
import { Spinner } from '@/components/ui/spinner'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { Icon } from '../Icon'
import { ImportErrorRecovery } from './ImportErrorRecovery'
import type { Draft } from './draft'

export type PreflightState = 'idle' | 'loading' | 'ready' | 'abandoned' | 'error'

export function ImportPreflight({
  draft,
  set,
  report,
  preflightState,
  preflightError,
  gitRetainedNotice,
  busy,
  onBrowse,
  onRecheck,
  onAbandonWait,
  onOpenExisting,
  onNameManualEdit,
  onFocusHeading,
}: {
  draft: Draft
  set: (patch: Partial<Draft>) => void
  report: DirReport | null
  preflightState: PreflightState
  preflightError: { code: string; message: string } | null
  gitRetainedNotice: boolean
  busy: boolean
  onBrowse: () => void
  onRecheck: () => void
  onAbandonWait: () => void
  onOpenExisting: () => void
  onNameManualEdit: () => void
  onFocusHeading: () => void
}) {
  const { t } = useTranslation()
  const canPick = dirPicker.available()
  const openBtnRef = useRef<HTMLButtonElement>(null)
  const recheckBtnRef = useRef<HTMLButtonElement>(null)
  const radioWrapRef = useRef<HTMLDivElement>(null)
  const prevStateRef = useRef<PreflightState>(preflightState)

  // accessibility §2：预检从 loading 落定后把焦点交给首个待处理交互项或步骤标题，不回落 body。
  useEffect(() => {
    const prev = prevStateRef.current
    prevStateRef.current = preflightState
    if (prev !== 'loading' || preflightState === 'loading') return
    if (preflightState === 'abandoned') {
      recheckBtnRef.current?.focus({ preventScroll: true })
      return
    }
    if (preflightState === 'ready' && report) {
      if (report.import_status === 'open_existing') {
        openBtnRef.current?.focus({ preventScroll: true })
      } else if (report.import_status === 'needs_git_init') {
        radioWrapRef.current?.querySelector<HTMLElement>('[role="radio"]')?.focus({ preventScroll: true })
      } else if (report.import_status === 'ready') {
        onFocusHeading()
      }
      // blocked / error 交由 ImportErrorRecovery 的 autoFocusPrimary 接焦
    }
  }, [preflightState, report, onFocusHeading])

  const abandonBinding = bindingFor('cancelImportPreflight')
  const abandonTooltip = abandonBinding
    ? `${t('wizard.import.abandonWait')} · ${formatBinding(abandonBinding)}`
    : t('wizard.import.abandonWaitHint')

  const hasAlias = Boolean(report?.canonical_dir && draft.dir && report.canonical_dir !== draft.dir)
  const hasOuterGit = Boolean(
    report?.import_warnings.includes('git_root_outside_selection')
    || (report?.git_root && report?.canonical_dir && report.git_root !== report.canonical_dir),
  )

  const continuableWarnings: { id: string; title: string; desc: string }[] = []
  if (gitRetainedNotice) {
    continuableWarnings.push({
      id: 'git_retained',
      title: t('wizard.import.warn.gitRetainedTitle'),
      desc: t('wizard.import.warn.gitRetainedDesc'),
    })
  }
  if (report && report.import_status !== 'blocked' && report.import_status !== 'open_existing') {
    if (report.hexagon_state === 'empty') {
      continuableWarnings.push({
        id: 'empty_hexagon',
        title: t('wizard.import.warn.emptyHexTitle'),
        desc: t('wizard.import.warn.emptyHexDesc'),
      })
    }
    if (report.import_warnings.includes('alias_path') || hasAlias) {
      continuableWarnings.push({
        id: 'alias_path',
        title: t('wizard.import.warn.aliasTitle'),
        desc: t('wizard.import.warn.aliasDesc'),
      })
    }
    if (hasOuterGit) {
      continuableWarnings.push({
        id: 'git_root_outside_selection',
        title: t('wizard.import.warn.outerGitTitle'),
        desc: t('wizard.import.warn.outerGitDesc'),
      })
    }
    if (report.import_warnings.includes('git_status_unknown') || (report.is_git && !report.git_status_known)) {
      continuableWarnings.push({
        id: 'git_status_unknown',
        title: t('wizard.import.warn.gitUnknownTitle'),
        desc: t('wizard.import.warn.gitUnknownDesc'),
      })
    }
  }

  return (
    <div data-import-preflight className="flex max-w-[560px] flex-col gap-3">
      {/* 1. 项目根与显示名块（E10b §1.1） */}
      <div className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-inset px-3.5 py-3 shadow-[inset_0_0_0_1px_var(--line-soft)]">
        <div className="flex items-center gap-2">
          <Icon name="folder" size={16} className="shrink-0 text-ink-2" />
          <div className="min-w-0 flex-1">
            <div className="text-[11.5px] text-ink-3">{t('wizard.import.selectedFolder')}</div>
            <div className="truncate font-mono text-[12px] text-ink" title={draft.dir}>
              {draft.dir || t('wizard.import.noFolderPicked')}
            </div>
          </div>
          {canPick ? (
            <Button size="xs" variant="default" data-import-repick onClick={onBrowse}>
              {t('wizard.import.repickShort')}
            </Button>
          ) : (
            <Tooltip>
              <TooltipTrigger asChild>
                <Button size="xs" variant="default" data-import-repick disabled onClick={onBrowse}>
                  {t('wizard.import.repickShort')}
                </Button>
              </TooltipTrigger>
              <TooltipContent>{t('launch.desktopOnly')}</TooltipContent>
            </Tooltip>
          )}
        </div>

        {/* 别名对照行：仅在所选路径 ≠ canonical path 时显示（SPEC-18 §7.2 #3、§10.7） */}
        {hasAlias && report?.canonical_dir && (
          <div data-import-alias className="flex flex-col gap-1 border-t border-line-soft pt-2">
            <div className="flex flex-wrap items-center gap-1.5">
              <Icon name="link" size={14} className="shrink-0 text-ink-2" />
              <span className="text-[12px] text-ink-3">{t('wizard.import.canonicalRoot')}</span>
              <code className="min-w-0 flex-1 truncate font-mono text-[12px] text-ink-2" title={report.canonical_dir}>
                {report.canonical_dir}
              </code>
              <Badge variant="info">{t('wizard.import.badgeSymlink')}</Badge>
            </div>
            <p className="text-[12px] text-ink-3">{t('wizard.import.canonicalHint')}</p>
          </div>
        )}

        {/* 外层 Git 仓库子目录提示行（SPEC-18 §9） */}
        {hasOuterGit && (
          <div data-import-outer-git className="flex items-start gap-2 border-t border-line-soft pt-2 text-[12.5px] text-ink-2">
            <Icon name="branch" size={14} className="mt-0.5 shrink-0 text-ink-2" />
            <div className="min-w-0 flex-1">
              <span>{t('wizard.import.outerGitHint')}</span>
              {report?.git_root && (
                <span className="ml-1.5 inline-block align-middle">
                  <CodeChip>{report.git_root}</CodeChip>
                </span>
              )}
            </div>
          </div>
        )}

        {/* 项目显示名（不改电脑上的文件夹名） */}
        <div className="border-t border-line-soft pt-2.5">
          <Field label={t('wizard.nameLabel')} help={t('wizard.import.nameHelp')}>
            <Input
              aria-label={t('wizard.nameLabel')}
              value={draft.name}
              onChange={(e) => {
                onNameManualEdit()
                set({ name: e.target.value })
              }}
            />
          </Field>
        </div>
      </div>

      {/* 2. 慢 Git 预检加载态 + 放弃等待（R5：无硬取消 IPC，不假装杀后台进程） */}
      {preflightState === 'loading' && (
        <div
          data-preflight-loading
          role="status"
          aria-busy="true"
          className="flex items-start gap-2.5 rounded-[var(--r-card)] bg-inset px-3.5 py-3 shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          <Spinner className="mt-0.5" />
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-medium text-ink">{t('wizard.import.preflightLoading')}</div>
            <div className="mt-0.5 text-[12px] text-ink-3">{t('wizard.import.preflightLoadingHint')}</div>
          </div>
          <Tooltip>
            <TooltipTrigger asChild>
              <Button size="xs" variant="ghost" data-abandon-preflight onClick={onAbandonWait}>
                {t('wizard.import.abandonWait')}
              </Button>
            </TooltipTrigger>
            <TooltipContent>{abandonTooltip}</TooltipContent>
          </Tooltip>
        </div>
      )}

      {/* 放弃等待后的诚实状态块（R5） */}
      {preflightState === 'abandoned' && (
        <div
          data-preflight-abandoned
          role="status"
          aria-live="polite"
          className="rounded-[var(--r-card)] bg-inset px-3.5 py-3 shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          <div className="flex items-center gap-2">
            <Icon name="info" size={16} className="shrink-0 text-ink-2" />
            <span className="flex-1 text-[13px] font-medium text-ink">{t('wizard.import.preflightAbandonedTitle')}</span>
            <Badge variant="neutral">{t('wizard.import.badgeStoppedWaiting')}</Badge>
          </div>
          <p className="mt-1 text-[12.5px] leading-[1.55] text-ink-2">
            {t('wizard.import.preflightAbandonedDesc')}
          </p>
          <div className="mt-2.5 flex flex-wrap gap-2">
            <Button ref={recheckBtnRef} size="sm" variant="primary" onClick={onRecheck}>
              <Icon name="refresh" size={14} />
              {t('wizard.import.recheckDir')}
            </Button>
            <Button size="sm" variant="default" disabled={!canPick} onClick={onBrowse}>
              {t('wizard.import.repickFolder')}
            </Button>
          </div>
        </div>
      )}

      {/* 预检 IPC 异常 */}
      {preflightState === 'error' && preflightError && (
        <ImportErrorRecovery
          code={preflightError.code}
          dir={draft.dir}
          rawMessage={preflightError.message}
          autoFocusPrimary
          onRecheck={onRecheck}
          onRepick={canPick ? onBrowse : undefined}
        />
      )}

      {/* 3. 只读体检清单（E10b §1.2） */}
      {preflightState === 'ready' && report && (
        <>
          <div
            data-import-checklist
            aria-live="polite"
            className="divide-y divide-line-soft rounded-[var(--r-card)] bg-inset px-3.5 py-1 shadow-[inset_0_0_0_1px_var(--line-soft)]"
          >
            {/* .hexagon 状态 */}
            <ChecklistRow
              icon={
                report.hexagon_state === 'absent'
                  ? 'circle-check'
                  : report.hexagon_state === 'empty'
                    ? 'warn'
                    : report.hexagon_state === 'ready'
                      ? 'hex'
                      : 'circle-x'
              }
              iconTone={
                report.hexagon_state === 'absent'
                  ? 'text-green-ink'
                  : report.hexagon_state === 'empty'
                    ? 'text-orange-ink'
                    : report.hexagon_state === 'ready'
                      ? 'text-accent-ink'
                      : 'text-red-ink'
              }
              text={
                report.hexagon_state === 'absent'
                  ? t('wizard.import.check.hexAbsent')
                  : report.hexagon_state === 'empty'
                    ? t('wizard.import.check.hexEmpty')
                    : report.hexagon_state === 'ready'
                      ? t('wizard.import.check.hexReady')
                      : report.hexagon_state === 'corrupt'
                        ? t('wizard.import.check.hexCorrupt')
                        : report.hexagon_state === 'interrupted'
                          ? t('wizard.import.check.hexInterrupted')
                          : t('wizard.import.check.hexConflict')
              }
              badge={
                <Badge
                  variant={
                    report.hexagon_state === 'absent'
                      ? 'neutral'
                      : report.hexagon_state === 'empty'
                        ? 'warn'
                        : report.hexagon_state === 'ready'
                          ? 'info'
                          : 'err'
                  }
                >
                  {report.hexagon_state === 'absent'
                    ? t('wizard.import.check.badgeWillCreateHex')
                    : report.hexagon_state === 'empty'
                      ? t('wizard.import.badgeContinuable')
                      : report.hexagon_state === 'ready'
                        ? t('wizard.import.badgeExisting')
                        : t('wizard.import.badgeBlocked')}
                </Badge>
              }
            />

            {/* Git 状态（中性陈述，严禁「脏仓库」等恐吓词） */}
            <ChecklistRow
              icon={
                report.is_git
                  ? !report.git_status_known
                    ? 'warn'
                    : report.dirty
                      ? 'info'
                      : 'circle-check'
                  : 'branch'
              }
              iconTone={
                report.is_git
                  ? !report.git_status_known
                    ? 'text-orange-ink'
                    : report.dirty
                      ? 'text-ink-2'
                      : 'text-green-ink'
                  : 'text-orange-ink'
              }
              text={
                report.is_git
                  ? !report.git_status_known
                    ? t('wizard.import.check.gitUnknown')
                    : report.dirty
                      ? t('wizard.import.check.gitModifiedKept')
                      : t('wizard.import.check.gitClean')
                  : t('wizard.import.check.gitAbsent')
              }
              badge={
                <Badge
                  variant={
                    report.is_git
                      ? !report.git_status_known
                        ? 'warn'
                        : report.dirty
                          ? 'neutral'
                          : 'ok'
                      : 'warn'
                  }
                >
                  {report.is_git
                    ? !report.git_status_known
                      ? t('wizard.import.check.badgeUnknown')
                      : report.dirty
                        ? t('wizard.import.check.badgeKeptAsIs')
                        : t('wizard.import.check.badgeGitRepo')
                    : t('wizard.import.badgeChoiceRequired')}
                </Badge>
              }
            />

            {/* 说明文件（AGENTS.md / CLAUDE.md） */}
            <ChecklistRow
              icon="file-text"
              iconTone={report.instructions ? 'text-green-ink' : 'text-ink-2'}
              text={
                report.instructions ? (
                  <span className="flex flex-wrap items-center gap-1.5">
                    <span>{t('wizard.import.check.instructionsFound')}</span>
                    <CodeChip>{report.instructions}</CodeChip>
                  </span>
                ) : (
                  t('wizard.import.check.instructionsMissing')
                )
              }
              badge={
                <Badge variant={report.instructions ? 'ok' : 'neutral'}>
                  {report.instructions
                    ? t('wizard.import.check.badgeReadOnlyRef')
                    : t('wizard.import.check.badgeNoInstructions')}
                </Badge>
              }
            />

            {/* 读写权限 */}
            <ChecklistRow
              icon={!report.readable || report.write_access === 'obviously_blocked' ? 'circle-x' : 'lock'}
              iconTone={!report.readable || report.write_access === 'obviously_blocked' ? 'text-red-ink' : 'text-green-ink'}
              text={
                !report.readable
                  ? t('wizard.import.check.unreadable')
                  : report.write_access === 'obviously_blocked'
                    ? t('wizard.import.check.unwritable')
                    : t('wizard.import.check.accessOk')
              }
              badge={
                <Badge variant={!report.readable || report.write_access === 'obviously_blocked' ? 'err' : 'ok'}>
                  {!report.readable || report.write_access === 'obviously_blocked'
                    ? t('wizard.import.badgeBlocked')
                    : t('wizard.import.check.badgeReadable')}
                </Badge>
              }
            />
          </div>

          {/* 特例 · 已有 .hexagon/state.db（转打开，非红错，E10b §1.3） */}
          {report.import_status === 'open_existing' && (
            <div
              data-import-tier="open_existing"
              role="status"
              aria-live="polite"
              className="rounded-[var(--r-card)] bg-accent-tint px-3.5 py-3 shadow-[inset_0_0_0_1px_color-mix(in_oklch,var(--accent)_calc(24%*var(--tint-ring)),transparent)]"
            >
              <div className="flex flex-wrap items-center gap-2">
                <Icon name="hex" size={16} className="shrink-0 text-accent-ink" />
                <span className="min-w-0 flex-1 text-[13px] font-semibold text-ink">
                  {t('wizard.import.existingTitle')}
                </span>
                <Badge variant="info">{t('wizard.import.badgeExisting')}</Badge>
              </div>
              <p className="mt-1.5 text-[12.5px] leading-[1.55] text-ink-2">
                {t('wizard.import.existingDesc')}
              </p>
              <div className="mt-2.5 flex flex-wrap gap-2">
                <Button ref={openBtnRef} size="sm" variant="primary" loading={busy} onClick={onOpenExisting}>
                  {t('wizard.import.openExistingNow')}
                </Button>
                <Button size="sm" variant="default" disabled={!canPick || busy} onClick={onBrowse}>
                  {t('wizard.import.repickFolder')}
                </Button>
              </div>
            </div>
          )}

          {/* 档位 A · 可继续警告（不禁用下一步） */}
          {continuableWarnings.length > 0 && (
            <div
              data-import-tier="warning"
              className="flex flex-col gap-2 rounded-[var(--r-card)] bg-orange-tint px-3 py-2.5 shadow-[inset_0_0_0_1px_color-mix(in_oklch,var(--orange)_calc(30%*var(--tint-ring)),transparent)]"
            >
              {continuableWarnings.map((w) => (
                <div key={w.id} data-import-warning={w.id} className="flex flex-col gap-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    <Icon name="warn" size={16} className="shrink-0 text-orange-ink" />
                    <span className="min-w-0 flex-1 text-[13px] font-medium text-ink">{w.title}</span>
                    <Badge variant="warn">{t('wizard.import.badgeContinuable')}</Badge>
                  </div>
                  <p className="pl-6 text-[12.5px] leading-[1.5] text-ink-2">{w.desc}</p>
                </div>
              ))}
            </div>
          )}

          {/* 档位 B · 必须选择（非 Git 目录是否初始化 Git，E10b §1.3） */}
          {report.import_status === 'needs_git_init' && (
            <div
              ref={radioWrapRef}
              data-import-tier="choice"
              className="rounded-[var(--r-card)] bg-surface px-3.5 py-3 shadow-[inset_0_0_0_1.5px_var(--accent)]"
            >
              <div className="flex flex-wrap items-center gap-2">
                <Icon name="branch" size={16} className="shrink-0 text-orange-ink" />
                <span className="min-w-0 flex-1 text-[13px] font-semibold text-ink">
                  {t('wizard.import.gitChoiceTitle')}
                </span>
                <Badge variant="warn">{t('wizard.import.badgeChoiceRequired')}</Badge>
              </div>

              <RadioGroup
                aria-label={t('wizard.import.gitChoiceTitle')}
                value={draft.gitChoice === 'unset' ? '' : draft.gitChoice}
                onValueChange={(value) => {
                  if (value === 'init') {
                    set({ gitChoice: 'init', initGit: true, gitBranch: draft.gitBranch || 'main' })
                  } else if (value === 'repick') {
                    set({ gitChoice: 'repick', initGit: false })
                  }
                }}
                className="mt-2.5 gap-1.5"
              >
                <label
                  data-git-choice="init"
                  className={cn(
                    'flex cursor-pointer items-start gap-2.5 rounded-[var(--r-sm)] px-2.5 py-2 live:hover:bg-hover',
                    draft.gitChoice === 'init' && 'bg-accent-tint',
                  )}
                >
                  <RadioGroupItem value="init" className="mt-0.5" />
                  <span className="min-w-0 flex-1">
                    <span className="block text-[13px] font-medium text-ink">
                      {t('wizard.import.gitChoiceInitTitle')}
                    </span>
                    <span className="mt-0.5 block text-[12px] text-ink-2">
                      {t('wizard.import.gitChoiceInitDesc')}
                    </span>
                  </span>
                </label>

                {draft.gitChoice === 'init' && (
                  <div className="ml-6.5 mb-1 max-w-[260px]">
                    <Field
                      label={t('wizard.import.gitBranchLabel')}
                      help={t('wizard.import.gitBranchHelp')}
                      error={!draft.gitBranch.trim() ? t('wizard.import.gitBranchRequired') : undefined}
                    >
                      <Input
                        data-import-git-branch
                        aria-label={t('wizard.import.gitBranchLabel')}
                        value={draft.gitBranch}
                        placeholder="main"
                        onChange={(e) => set({ gitBranch: e.target.value })}
                      />
                    </Field>
                  </div>
                )}

                <label
                  data-git-choice="repick"
                  className={cn(
                    'flex cursor-pointer items-start gap-2.5 rounded-[var(--r-sm)] px-2.5 py-2 live:hover:bg-hover',
                    draft.gitChoice === 'repick' && 'bg-accent-tint',
                  )}
                >
                  <RadioGroupItem value="repick" className="mt-0.5" />
                  <span className="min-w-0 flex-1">
                    <span className="block text-[13px] font-medium text-ink">
                      {t('wizard.import.gitChoiceRepickTitle')}
                    </span>
                    <span className="mt-0.5 block text-[12px] text-ink-2">
                      {t('wizard.import.gitChoiceRepickDesc')}
                    </span>
                  </span>
                </label>
              </RadioGroup>

              {draft.gitChoice === 'repick' && (
                <div className="mt-2.5 flex flex-wrap gap-2 pl-6.5">
                  <Button size="sm" variant="default" disabled={!canPick} onClick={onBrowse}>
                    {t('wizard.import.repickFolder')}
                  </Button>
                </div>
              )}
            </div>
          )}

          {/* 档位 C · 阻断（复用 ImportErrorRecovery，含 R3 CreateInterrupted 手动指引） */}
          {report.import_status === 'blocked' && (
            <ImportErrorRecovery
              code={report.import_blocker ?? 'unknown'}
              dir={draft.dir}
              busy={busy}
              autoFocusPrimary
              onRecheck={onRecheck}
              onRepick={canPick ? onBrowse : undefined}
            />
          )}
        </>
      )}
    </div>
  )
}

function ChecklistRow({
  icon,
  iconTone,
  text,
  badge,
}: {
  icon: React.ComponentProps<typeof Icon>['name']
  iconTone: string
  text: React.ReactNode
  badge: React.ReactNode
}) {
  return (
    <div className="grid min-h-9 grid-cols-[20px_1fr_auto] items-center gap-2.5 py-2 text-[12.5px]">
      <Icon name={icon} size={15} className={iconTone} />
      <span className="min-w-0 text-ink-2">{text}</span>
      {badge}
    </div>
  )
}
