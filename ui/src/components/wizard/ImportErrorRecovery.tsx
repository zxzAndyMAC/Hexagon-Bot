// 导入既有项目错误恢复与路由引导块（components E10b §4，SPEC-18 §8/§9/§13.2 #6，R3 CreateInterrupted）：
// 固定三层结构（发生了什么 + 目录现状与手动指引 + 确定性下一步行动）+ 默认折叠的技术详情。
// 铁律：严禁向用户直接展示裸 Rust Debug/panic、原始 io::Error 或 IPC JSON 原文；
// 严禁对 .hexagon 冲突 / state.db 损坏 / CreateInterrupted 提供「覆盖导入」按钮。
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { ImportBlocker } from '../../api'
import { useUiStore } from '../../store'
import { cn } from '@/lib/utils'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { CodeChip } from '@/components/ui/code-chip'
import { Icon } from '../Icon'

export type ImportErrorCode =
  | ImportBlocker
  | 'already_project'
  | 'not_a_project'
  | 'no_git'
  | 'missing_git_branch'
  | 'import_missing'
  | 'import_not_directory'
  | 'import_unreadable'
  | 'import_unwritable'
  | 'import_writes_instructions'
  | 'missing_keys'
  | 'missing'
  | 'rollback_incomplete'
  | string

/**
 * 规范化错误码：把 core 的 import_* 变体对齐到统一前端恢复策略键。
 * 注意 `missing` 在两个语境有不同含义：preflight 侧是 ImportBlocker::Missing（路径不存在），
 * init 侧是 CredError::Missing（缺模型密钥）；用 source 显式区分，防止把「路径不存在」误判成缺钥匙。
 */
function normalizeKind(code: string, source: 'preflight' | 'init'): string {
  switch (code) {
    case 'import_missing': return 'missing'
    case 'import_not_directory': return 'not_directory'
    case 'import_unreadable': return 'unreadable'
    case 'import_unwritable': return 'unwritable'
    case 'missing': return source === 'init' ? 'missing_keys' : 'missing'
    default: return code
  }
}

/** 从 RollbackIncomplete 的标准格式抽取残留路径列表；只保留路径段，不透出原始栈。 */
function extractResiduePaths(rawMessage?: string): string[] {
  if (!rawMessage) return []
  const marker = rawMessage.match(/(?:残留|residue)\s*[:：]\s*(.+)$/i)
  if (!marker) return []
  return marker[1]
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean)
}

/** 构造脱敏的技术摘要：只保留已登记领域码与截断的安全单行提示，绝不暴露 Rust Debug/JSON/panic 栈。 */
function sanitizeTechDetail(code: string, rawMessage?: string): string {
  const safeCode = /^[a-z0-9_]+$/i.test(code) ? code : 'unknown'
  if (!rawMessage) return safeCode
  const trimmed = rawMessage.replace(/\s+/g, ' ').trim()
  const looksRaw = /panicked at|stack backtrace|Os\s*\{\s*code:|^\s*\{.*"code"\s*:|Error\s*\(/i.test(trimmed)
  if (looksRaw) return safeCode
  return `${safeCode} · ${trimmed.slice(0, 140)}`
}

async function copyText(text: string, successMessage: string) {
  try {
    await navigator.clipboard.writeText(text)
    useUiStore.getState().pushToast(successMessage, 'ok')
  } catch {
    useUiStore.getState().pushToast(text, 'info')
  }
}

export function ImportErrorRecovery({
  code,
  dir,
  source = 'preflight',
  rawMessage,
  gitRetained,
  busy,
  autoFocusPrimary,
  onOpenExisting,
  onImportAsExisting,
  onRepick,
  onRecheck,
  onBackToPreflight,
  onGoProviders,
}: {
  code: ImportErrorCode
  dir: string
  source?: 'preflight' | 'init'
  rawMessage?: string
  /** 显式选择的 .git 已建立但后续初始化失败：不自动删除，必须告知用户已保留。 */
  gitRetained?: boolean
  busy?: boolean
  /** 预检阻断或初始化失败出现时把焦点移到主行动钮（accessibility §2）。 */
  autoFocusPrimary?: boolean
  onOpenExisting?: () => void
  onImportAsExisting?: () => void
  onRepick?: () => void
  onRecheck?: () => void
  onBackToPreflight?: () => void
  onGoProviders?: () => void
}) {
  const { t, i18n } = useTranslation()
  const primaryRef = useRef<HTMLButtonElement>(null)
  const [copied, setCopied] = useState(false)
  const kind = normalizeKind(code, source)
  const isRoute = kind === 'already_project' || kind === 'not_a_project'
  const isModelKey = kind === 'missing_keys' || kind.startsWith('model_')
  const residue = kind === 'rollback_incomplete' ? extractResiduePaths(rawMessage) : []
  const lockPath = dir ? `${dir.replace(/\/+$/, '')}/.hexagon/create.lock` : '.hexagon/create.lock'
  const hexDirPath = dir ? `${dir.replace(/\/+$/, '')}/.hexagon` : '.hexagon'

  useEffect(() => {
    if (autoFocusPrimary) primaryRef.current?.focus({ preventScroll: true })
  }, [autoFocusPrimary, kind])

  const registeredCode =
    code && code !== 'unknown' && code !== 'internal' && code !== 'invalid_input' && i18n.exists(`errors.${code}`)
      ? code
      : undefined

  const titleKey = `wizard.import.err.${kind}.title`
  const statusKey = `wizard.import.err.${kind}.status`
  const title = i18n.exists(titleKey)
    ? t(titleKey)
    : isModelKey
      ? t('wizard.import.err.missing_keys.title')
      : t('wizard.import.err.generic.title')
  const statusText = i18n.exists(statusKey)
    ? t(statusKey, { dir, lockPath, hexDirPath })
    : isModelKey
      ? t('wizard.import.err.missing_keys.status')
      : t('wizard.import.err.generic.status')

  const handleCopyPath = (targetPath: string, toastKey: string) => {
    void copyText(targetPath, t(toastKey))
    setCopied(true)
    setTimeout(() => setCopied(false), 1800)
  }

  // 按原因码确定性映射下一步行动（E10b §4）：不可重试类不给无效「重试」，绝不提供「覆盖导入」。
  const renderActions = () => {
    if (kind === 'already_project') {
      return (
        <>
          {onOpenExisting && (
            <Button ref={primaryRef} size="sm" variant="primary" loading={busy} onClick={onOpenExisting}>
              {t('wizard.import.openExistingNow')}
            </Button>
          )}
          {onRepick && (
            <Button size="sm" variant="default" disabled={busy} onClick={onRepick}>
              {t('wizard.import.repickFolder')}
            </Button>
          )}
        </>
      )
    }
    if (kind === 'not_a_project') {
      return (
        <>
          {onImportAsExisting && (
            <Button ref={primaryRef} size="sm" variant="primary" loading={busy} onClick={onImportAsExisting}>
              {t('wizard.import.asExistingProject')}
            </Button>
          )}
          {onRepick && (
            <Button size="sm" variant="default" disabled={busy} onClick={onRepick}>
              {t('wizard.import.repickFolder')}
            </Button>
          )}
        </>
      )
    }
    if (kind === 'no_git' || kind === 'missing_git_branch') {
      return (
        <>
          {onBackToPreflight && (
            <Button ref={primaryRef} size="sm" variant="primary" disabled={busy} onClick={onBackToPreflight}>
              {t('wizard.import.backToGitChoice')}
            </Button>
          )}
          {onRepick && (
            <Button size="sm" variant="default" disabled={busy} onClick={onRepick}>
              {t('wizard.import.repickFolder')}
            </Button>
          )}
        </>
      )
    }
    if (kind === 'missing' || kind === 'not_directory' || kind === 'unreadable' || kind === 'unwritable') {
      return (
        <>
          {onRepick && (
            <Button ref={primaryRef} size="sm" variant="primary" disabled={busy} onClick={onRepick}>
              {t('wizard.import.repickFolder')}
            </Button>
          )}
        </>
      )
    }
    if (kind === 'hexagon_conflict' || kind === 'hexagon_corrupt') {
      return (
        <>
          <Button
            ref={primaryRef}
            size="sm"
            variant="default"
            disabled={busy}
            onClick={() => handleCopyPath(hexDirPath, 'wizard.import.pathCopied')}
          >
            <Icon name="copy" size={14} />
            {copied ? t('wizard.import.copied') : t('wizard.import.copyHexPath')}
          </Button>
          {onRepick && (
            <Button size="sm" variant="ghost" disabled={busy} onClick={onRepick}>
              {t('wizard.import.repickFolder')}
            </Button>
          )}
        </>
      )
    }
    if (kind === 'create_interrupted') {
      // REVIEW-18-UI P2-1（components E10b §4）：底栏严格只保留 2 个动作（重新预检 primary + 重新选择文件夹 ghost）；
      // 复制锁路径按规范收进手动指引区 A8 inset 内，与锁路径 CodeChip 同行排布为 A1 default xs。
      return (
        <>
          {onRecheck && (
            <Button ref={primaryRef} size="sm" variant="primary" loading={busy} onClick={onRecheck}>
              <Icon name="refresh" size={14} />
              {t('wizard.import.recheckDir')}
            </Button>
          )}
          {onRepick && (
            <Button size="sm" variant="ghost" disabled={busy} onClick={onRepick}>
              {t('wizard.import.repickFolder')}
            </Button>
          )}
        </>
      )
    }
    if (isModelKey) {
      return (
        <>
          {onGoProviders && (
            <Button ref={primaryRef} size="sm" variant="primary" disabled={busy} onClick={onGoProviders}>
              <Icon name="settings" size={14} />
              {t('wizard.import.goProviderConfig')}
            </Button>
          )}
          {onBackToPreflight && (
            <Button size="sm" variant="ghost" disabled={busy} onClick={onBackToPreflight}>
              {t('wizard.import.backToPreflight')}
            </Button>
          )}
        </>
      )
    }
    return (
      <>
        {(onBackToPreflight || onRecheck) && (
          <Button
            ref={primaryRef}
            size="sm"
            variant="primary"
            loading={busy}
            onClick={onBackToPreflight ?? onRecheck}
          >
            <Icon name="refresh" size={14} />
            {t('wizard.import.recheckDir')}
          </Button>
        )}
        {onRepick && (
          <Button size="sm" variant="default" disabled={busy} onClick={onRepick}>
            {t('wizard.import.repickFolder')}
          </Button>
        )}
      </>
    )
  }

  return (
    <div
      role={isRoute ? 'status' : 'alert'}
      aria-live={isRoute ? 'polite' : undefined}
      data-import-recovery={kind}
      data-import-tier={isRoute ? 'open_existing' : 'blocker'}
      className={cn(
        'rounded-[var(--r-card)] px-3.5 py-3',
        isRoute
          ? 'bg-accent-tint shadow-[inset_0_0_0_1px_color-mix(in_oklch,var(--accent)_calc(24%*var(--tint-ring)),transparent)]'
          : 'bg-red-tint shadow-[inset_0_0_0_1px_color-mix(in_oklch,var(--red)_calc(26%*var(--tint-ring)),transparent)]',
      )}
    >
      <div className="flex flex-wrap items-center gap-2">
        <Icon
          name={isRoute ? 'hex' : 'circle-x'}
          size={16}
          className={isRoute ? 'text-accent-ink' : 'text-red-ink'}
        />
        <span className="min-w-0 flex-1 text-[13px] font-semibold text-ink">{title}</span>
        <Badge variant={isRoute ? 'info' : 'err'}>
          {isRoute ? t('wizard.import.badgeExisting') : t('wizard.import.badgeBlocked')}
        </Badge>
      </div>

      <p className="mt-1.5 text-[12.5px] leading-[1.55] text-ink-2">{statusText}</p>

      {/* DSPEC-18-FU2 #5：初始化失败恢复文案如实描述回滚边界（不夸大也不隐瞒）。 */}
      {source === 'init' && !isRoute && (
        <p data-rollback-boundary-note className="mt-1.5 text-[12px] leading-[1.55] text-ink-2">
          {t('wizard.import.initRollbackBoundary')}
        </p>
      )}

      {/* R3 / REVIEW-18-UI P2-1 硬约束（components E10b §4）：CreateInterrupted 呈现 A8 inset 三步手动清理指引，
          锁路径 A5 CodeChip（等宽 break-all）与「复制锁路径」A1 default xs 同行排布，禁止提供强删/覆盖按钮。 */}
      {kind === 'create_interrupted' && (
        <div
          data-interrupted-guide
          className="mt-2 rounded-[var(--r-sm)] bg-inset px-3 py-2.5 text-[12px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          <div className="font-medium text-ink">{t('wizard.import.err.create_interrupted.guideTitle')}</div>
          <ol className="mt-1 list-decimal space-y-1.5 pl-4">
            <li>{t('wizard.import.err.create_interrupted.step1')}</li>
            <li>
              <div>{t('wizard.import.err.create_interrupted.step2')}</div>
              <div data-lock-path-row className="mt-1.5 flex flex-wrap items-center gap-1.5">
                <CodeChip className="h-auto min-h-[22px] max-w-full py-0.5 whitespace-normal break-all [&>span]:overflow-visible [&>span]:whitespace-normal [&>span]:break-all">
                  {lockPath}
                </CodeChip>
                <Button
                  size="xs"
                  variant="default"
                  data-copy-lock-path
                  disabled={busy}
                  onClick={() => handleCopyPath(lockPath, 'wizard.import.lockPathCopied')}
                >
                  <Icon name="copy" size={12} />
                  {copied ? t('wizard.import.copied') : t('wizard.import.copyLockPath')}
                </Button>
              </div>
            </li>
            <li>{t('wizard.import.err.create_interrupted.step3')}</li>
          </ol>
        </div>
      )}

      {(kind === 'hexagon_conflict' || kind === 'hexagon_corrupt') && (
        <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[12px] text-ink-2">
          <span>{t('wizard.import.conflictLocation')}</span>
          <CodeChip>{hexDirPath}</CodeChip>
        </div>
      )}

      {residue.length > 0 && (
        <div data-rollback-residue className="mt-2 rounded-[var(--r-sm)] bg-surface/70 px-3 py-2 text-[12px] text-ink-2">
          <div className="font-medium text-ink">{t('wizard.import.residueTitle')}</div>
          <ul className="mt-1 flex list-none flex-col gap-1 p-0">
            {residue.map((path) => (
              <li key={path}><CodeChip>{path}</CodeChip></li>
            ))}
          </ul>
        </div>
      )}

      {gitRetained && (
        <p data-git-retained-note className="mt-2 text-[12px] text-orange-ink">
          {t('wizard.import.gitRetainedNote')}
        </p>
      )}

      <div data-import-recovery-actions className="mt-2.5 flex flex-wrap items-center gap-2">
        {renderActions()}
      </div>

      {!isRoute && (
        <details className="mt-2.5 text-[12px] text-ink-3">
          <summary className="hx-focus inline-flex cursor-pointer rounded-[var(--r-xs)] live:hover:text-ink-2">
            {t('wizard.import.techDetails')}
          </summary>
          <div className="mt-1 font-mono text-[11.5px] text-ink-3">
            {registeredCode ? `${t('wizard.import.reasonCodeLabel')}: ${registeredCode}` : sanitizeTechDetail(code, rawMessage)}
          </div>
        </details>
      )}
    </div>
  )
}
