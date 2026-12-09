// 确认页写盘承诺清单 WriteCommitmentList（components E10b §2，SPEC-18 §7.2 #6、§13.2 #4）：
// 让负责人在 10 秒内回答三个问题：会写哪里 / 不会碰什么（用户内容零写入）/ 会不会自动跑命令。
// 纯静态声明卡，严格复用 A8 card + A4 Badge + A5 CodeChip，无新增颜色、圆角或阴影。
import { useTranslation } from 'react-i18next'
import { Badge } from '@/components/ui/badge'
import { CodeChip } from '@/components/ui/code-chip'
import { Icon } from '../Icon'

export function WriteCommitmentList({
  dir,
  initGit,
  gitBranch,
}: {
  dir: string
  initGit: boolean
  gitBranch: string
}) {
  const { t } = useTranslation()
  const base = dir ? dir.replace(/\/+$/, '') : '.'
  const hexPath = `${base}/.hexagon/`
  const gitPath = `${base}/.git/`

  return (
    <section
      data-write-commitment
      aria-labelledby="import-commitment-heading"
      className="mt-4 max-w-[560px] divide-y divide-line-soft rounded-[var(--r-card)] bg-surface shadow-[var(--shadow-card)]"
    >
      <h4 id="import-commitment-heading" className="sr-only">
        {t('wizard.import.commit.heading')}
      </h4>
      <p id="import-commitment-summary" className="sr-only">
        {initGit
          ? t('wizard.import.commit.summaryWithGit', { hexPath, gitPath, branch: gitBranch || 'main' })
          : t('wizard.import.commit.summary', { hexPath })}
      </p>

      {/* 1. 会写哪里 */}
      <div data-commitment-section="write" className="px-3.5 py-3">
        <div className="flex flex-wrap items-center gap-2">
          <Icon name="edit" size={14} className="shrink-0 text-accent-ink" />
          <span className="text-[13px] font-semibold text-ink">{t('wizard.import.commit.whereTitle')}</span>
        </div>
        <ul className="mt-2 flex list-none flex-col gap-1.5 p-0 text-[12.5px] leading-[1.5] text-ink-2">
          <li className="flex flex-wrap items-center gap-1.5">
            <span aria-hidden className="text-ink-3">·</span>
            <span>{t('wizard.import.commit.whereHexPrefix')}</span>
            <CodeChip>{hexPath}</CodeChip>
            <span>{t('wizard.import.commit.whereHexSuffix')}</span>
          </li>
          {initGit && (
            <li data-commitment-git-init className="flex flex-wrap items-center gap-1.5">
              <span aria-hidden className="text-ink-3">·</span>
              <span>{t('wizard.import.commit.whereGitPrefix')}</span>
              <CodeChip>{gitPath}</CodeChip>
              <span>{t('wizard.import.commit.whereGitMid')}</span>
              <CodeChip>{gitBranch || 'main'}</CodeChip>
              <span>{t('wizard.import.commit.whereGitSuffix')}</span>
              <Badge variant="warn">{t('wizard.import.commit.badgeSelected')}</Badge>
            </li>
          )}
        </ul>
      </div>

      {/* 2. 不会碰什么（用户内容零写入） */}
      <div data-commitment-section="untouched" className="px-3.5 py-3">
        <div className="flex flex-wrap items-center gap-2">
          <Icon name="shield" size={14} className="shrink-0 text-green-ink" />
          <span className="text-[13px] font-semibold text-ink">{t('wizard.import.commit.untouchedTitle')}</span>
          <Badge variant="ok">{t('wizard.import.commit.badgeZeroWrite')}</Badge>
        </div>
        <ul className="mt-2 flex list-none flex-col gap-1.5 p-0 text-[12.5px] leading-[1.5] text-ink-2">
          <li className="flex items-start gap-1.5">
            <span aria-hidden className="text-ink-3">·</span>
            <span>{t('wizard.import.commit.untouchedInPlace')}</span>
          </li>
          <li className="flex items-start gap-1.5">
            <span aria-hidden className="text-ink-3">·</span>
            <span>{t('wizard.import.commit.untouchedFiles')}</span>
          </li>
          <li className="flex items-start gap-1.5">
            <span aria-hidden className="text-ink-3">·</span>
            <span>{t('wizard.import.commit.untouchedGit')}</span>
          </li>
        </ul>
      </div>

      {/* 3. 会不会自动跑命令 */}
      <div data-commitment-section="commands" className="px-3.5 py-3">
        <div className="flex flex-wrap items-center gap-2">
          <Icon name="terminal" size={14} className="shrink-0 text-ink-2" />
          <span className="text-[13px] font-semibold text-ink">{t('wizard.import.commit.commandsTitle')}</span>
          <Badge variant="neutral">{t('wizard.import.commit.badgeNoAutoRun')}</Badge>
        </div>
        <ul className="mt-2 flex list-none flex-col gap-1.5 p-0 text-[12.5px] leading-[1.5] text-ink-2">
          <li className="flex items-start gap-1.5">
            <span aria-hidden className="text-ink-3">·</span>
            <span>{t('wizard.import.commit.commandsNeverRun')}</span>
          </li>
          <li className="flex items-start gap-1.5">
            <span aria-hidden className="text-ink-3">·</span>
            <span>{t('wizard.import.commit.commandsIntake')}</span>
          </li>
        </ul>
      </div>
    </section>
  )
}
