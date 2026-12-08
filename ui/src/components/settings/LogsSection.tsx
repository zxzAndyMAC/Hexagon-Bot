// 设置「日志」分区（diagnostic-records 票 01；ui-redesign 票 11 换皮：settings#logs，components E8 / A21）。
// 诊断开关在这里（通用页不放）；A7 四类筛选 + 刷新；A21 表格（时间等宽 / 分类 chip / 分支 · 原因码 / 耗时）；
// 行可展开看项目 / Agent / 激活 / 轨迹 id；脚注「记录不离开本机」。只有表体滚动，标题与筛选钉住。
// projectless：只出宿主记录；选中非宿主分类时提示先进入一个项目——这类记录按项目归，提示比空列表诚实。
import { Fragment, useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { api, asCmdError, errText, type DiagRecord, type DiagReference } from '../../api'
import { TIMELINE_JUMP_EVENT } from '../../timelineJump'
import { localLogTime } from '../../diagTime'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { IconButton } from '@/components/ui/icon-button'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Switch } from '@/components/ui/switch'
import { Button } from '@/components/ui/button'
import { Icon } from '../Icon'
import { cn } from '@/lib/utils'
import { Empty } from './kit'
import { tableCls } from './styles'
import { useUiStore } from '@/store'

/// 诊断分类四档（词表定名，core diag.rs 同源）。显示走 i18n，
/// 发往 core 的 class 参数是字面量本身——记录里存的就是这四个词。
const DIAG_CLASSES = ['判定', '拒绝', '槽位', '宿主'] as const
const diagClassKey = (c: string): string =>
  c === '判定' ? 'judge' : c === '拒绝' ? 'reject' : c === '槽位' ? 'slot' : 'host'
const ALL = 'all'

/// 行身份：全字段合成。ts 只到秒，同秒同分支的两条会在合成里仍撞上
/// trace/activation；真正全同的两行内容可互换，共享展开态无害。
const rowKey = (r: DiagRecord): string =>
  `${r.ts}|${r.class}|${r.branch}|${r.code}|${r.project ?? ''}|${r.agent ?? ''}|${r.activation ?? ''}|${r.trace ?? ''}|${r.reference ? JSON.stringify(r.reference) : ''}|${r.ms}`

function referenceEventId(reference: DiagReference | null): number | null {
  if (!reference) return null
  if (reference.kind === 'event' && typeof reference.id === 'number') return reference.id
  if (reference.kind === 'action' && typeof reference.id.event_id === 'number') return reference.id.event_id
  return null
}

/** 分类 chip（诊断记录约定）：拒绝 err、槽位上的失败 warn「槽位失败」、其余 neutral。 */
function ClassChip({ r }: { r: DiagRecord }) {
  const { t } = useTranslation()
  if (r.class === '拒绝') return <Badge variant="err">{t('settings.logs_class_reject')}</Badge>
  if (r.class === '槽位' && r.level === 'warn') return <Badge variant="warn">{t('settingsUi.logsSlotFailed')}</Badge>
  return <Badge variant={r.level === 'warn' ? 'warn' : 'neutral'}>{t(`settings.logs_class_${diagClassKey(r.class)}`)}</Badge>
}

// I01 AC4: the localized "File operation failed" label hid EISDIR and
// permission-denied details returned by the real host. Keep both on failure.
function logFailure(error: unknown) {
  const { message } = asCmdError(error)
  const label = errText(error)
  return label === message ? label : `${label} · ${message}`
}

export function LogsSection({ projectless = false }: { projectless?: boolean }) {
  const { t } = useTranslation()
  const [logOn, setLogOn] = useState(true)
  const [cls, setCls] = useState<string | null>(null)
  const [rows, setRows] = useState<DiagRecord[]>([])
  const [readError, setReadError] = useState<string | null>(null)
  const [loading, setLoading] = useState(false)
  const [readState, setReadState] = useState<string | null>(null)
  const [droppedLines, setDroppedLines] = useState(0)
  const [truncated, setTruncated] = useState(false)
  const [unknownCount, setUnknownCount] = useState(0)
  const [appliedIdentity, setAppliedIdentity] = useState<string | null>(null)
  const requestSeq = useState({ value: 0 })[0]
  const [open, setOpen] = useState<string | null>(null)
  // core 项目 id 恒为 PROJECT_ID('p1')；无项目上下文传 null → 只剩宿主。
  const project = projectless ? null : 'p1'
  const projectRoot = useUiStore(s => s.projectRoot)
  const projectGeneration = useUiStore(s => s.projectGeneration)
  // p1 is only an IPC routing id; root + generation are the cache identity.
  const identityKey = `${projectless ? 'host' : (projectRoot ?? 'unknown')}:${projectless ? '-' : (projectGeneration ?? 'unknown')}:${cls ?? 'all'}`
  const identityReady = projectless || (projectRoot !== null && projectGeneration !== null)

  const refresh = useCallback(() => {
    const seq = ++requestSeq.value
    if (!identityReady) {
      setRows([]); setAppliedIdentity(null); setReadState('identity_missing'); setLoading(false); setReadError(null)
      return
    }
    const requestRoot = useUiStore.getState().projectRoot
    const requestGeneration = useUiStore.getState().projectGeneration
    const requestIdentity = `${projectless ? 'host' : (requestRoot ?? 'unknown')}:${projectless ? '-' : (requestGeneration ?? 'unknown')}:${cls ?? 'all'}`
    setLoading(true)
    api.diagnosticRecords(project, cls).then(result => {
      const current = useUiStore.getState()
      const currentIdentity = `${projectless ? 'host' : (current.projectRoot ?? 'unknown')}:${projectless ? '-' : (current.projectGeneration ?? 'unknown')}:${cls ?? 'all'}`
      if (seq !== requestSeq.value || requestIdentity !== currentIdentity) return
      setRows(result.records); setAppliedIdentity(requestIdentity); setReadState(result.state); setDroppedLines(result.dropped_lines); setTruncated(result.truncated); setUnknownCount(result.unknown_count); setReadError(null)
    }).catch(error => {
      const current = useUiStore.getState()
      const currentIdentity = `${projectless ? 'host' : (current.projectRoot ?? 'unknown')}:${projectless ? '-' : (current.projectGeneration ?? 'unknown')}:${cls ?? 'all'}`
      if (seq !== requestSeq.value || requestIdentity !== currentIdentity) return
      setReadError(logFailure(error))
    }).finally(() => {
      const current = useUiStore.getState()
      const currentIdentity = `${projectless ? 'host' : (current.projectRoot ?? 'unknown')}:${projectless ? '-' : (current.projectGeneration ?? 'unknown')}:${cls ?? 'all'}`
      if (seq === requestSeq.value && requestIdentity === currentIdentity) setLoading(false)
    })
  }, [project, cls, projectless, identityKey, identityReady, requestSeq])

  useEffect(() => { api.logEnabled().then(setLogOn).catch(() => {}) }, [])
  useEffect(() => { refresh() }, [refresh])

  const needProject = projectless && cls !== null && cls !== '宿主'
  const lang = document.documentElement.lang || navigator.language
  const visibleRows = appliedIdentity === identityKey ? rows : []

  return (
    <div data-logs className="mx-auto flex h-full w-full max-w-[860px] min-h-0 flex-col px-8 pt-9 pb-6">
      <div className="mb-1 flex flex-none items-center gap-3">
        <h2 className="min-w-0 flex-1 text-[20px] font-semibold tracking-[-.01em] text-ink">{t('settings.nav_logs')}</h2>
      </div>
      <div className="mb-4 flex flex-none items-center gap-3.5 rounded-[12px] bg-[var(--app-card)] px-4 py-[13px] shadow-[var(--shadow-card)]">
        <div className="min-w-0 flex-1">
          <div className="text-[13.5px] font-medium text-ink">{t('settings.logging')}</div>
          <div className="text-[12.5px] text-ink-3">{t('settings.loggingHint')}</div>
        </div>
        <Switch
          aria-label={t('settings.logging')}
          checked={logOn}
          onCheckedChange={async (on) => {
            try { await api.setLogEnabled(on); setLogOn(on); refresh() }
            catch (error) { setReadError(logFailure(error)); setLogOn(await api.logEnabled().catch(() => !on)); }
          }}
        />
      </div>
      <div className="mb-3 flex flex-none items-center gap-1.5">
        <Segmented aria-label={t('settingsUi.logsFilter')} value={cls ?? ALL} onValueChange={(v) => { setCls(v === ALL ? null : v); setOpen(null) }}>
          <SegmentedItem value={ALL}>
            {t('settings.logs_all')}
            {cls === null && <span className="text-ink-3 tabular-nums">{visibleRows.length}</span>}
          </SegmentedItem>
          {DIAG_CLASSES.map((c) => (
            <SegmentedItem key={c} value={c}>
              {c === '判定' && <Dot tone="info" />}
              {c === '拒绝' && <Dot tone="err" />}
              {t(`settings.logs_class_${diagClassKey(c)}`)}
            </SegmentedItem>
          ))}
        </Segmented>
        <span className="flex-1" />
        <IconButton size="sm" label={t('settings.logs_refresh')} onClick={refresh}>
          <Icon name="refresh" size={12} />
        </IconButton>
      </div>
      <div data-logs-scroll className="min-h-0 flex-1 overflow-y-auto rounded-[var(--r-card)] bg-[var(--app-card)] shadow-[var(--shadow-card)]">
        {loading && visibleRows.length === 0 ? (
          <Empty icon="logs" title={t('settings.logs_loading')} desc={t('settings.logs_loading')} />
        ) : readError && visibleRows.length === 0 ? (
          <Empty icon="logs" title={t('settings.logs_readFailed')} desc={readError}
            action={<Button size="sm" onClick={refresh}>{t('settings.logs_refresh')}</Button>} />
        ) : !identityReady ? (
          <Empty icon="lock" title={t('settings.logs_identityMissing')} desc={t('settings.logs_identityMissingHint')} />
        ) : needProject ? (
          <Empty icon="lock" title={t('settingsUi.needsProjectTitle')} desc={t('settings.logs_needProject')} />
        ) : visibleRows.length === 0 ? (
          <Empty icon="logs" title={readState === 'missing' ? t('settings.logs_notCreated') : t('settings.logs_empty')} desc={t('settingsUi.logsEmptyHint')}
            action={<Button size="sm" onClick={refresh}>{t('settings.logs_refresh')}</Button>} />
        ) : (
          <>
          {readError && <div role="status" className="border-b border-line-soft px-4 py-2 text-[12px] text-ink-3">{t('settings.logs_stale')}: {readError}</div>}
          {(truncated || droppedLines > 0 || unknownCount > 0) && <div role="status" className="border-b border-line-soft px-4 py-2 text-[12px] text-ink-3">
            {truncated && <span>{t('settings.logs_truncated')}</span>}
            {droppedLines > 0 && <span>{truncated ? ' · ' : ''}{t('settings.logs_malformed', { count: droppedLines })}</span>}
            {unknownCount > 0 && <span>{(truncated || droppedLines > 0) ? ' · ' : ''}{t('settings.logs_unknownCount', { count: unknownCount })}</span>}
          </div>}
          <table className={tableCls.table}>
            <thead className="sticky top-0 bg-[var(--app-card)]">
              <tr>
                <th className={tableCls.th}>{t('settingsUi.colTime')}</th>
                <th className={tableCls.th}>{t('settingsUi.colClass')}</th>
                <th className={tableCls.th}>{t('settingsUi.colBranch')}</th>
                <th className={cn(tableCls.th, 'text-right')}>{t('settingsUi.colMs')}</th>
              </tr>
            </thead>
            <tbody>
              {visibleRows.map((r) => {
                // 行身份 = 全字段合成，不用序号——刷新后新记录顶到前面时，序号身份会把展开态挂到别行头上。
                const k = rowKey(r)
                const expanded = open === k
                return (
                  <Fragment key={k}>
                    <tr className={tableCls.tr}>
                      <td className={cn(tableCls.td, 'w-[88px] font-mono text-[12px] text-ink-2')}>{localLogTime(r.ts, lang)}</td>
                      <td className={cn(tableCls.td, 'w-[110px]')}><ClassChip r={r} /></td>
                      <td className={cn(tableCls.td, 'max-w-0')}>
                        <button type="button" aria-expanded={expanded} onClick={() => setOpen(expanded ? null : k)}
                          className="hx-focus flex w-full min-w-0 cursor-pointer items-center gap-1.5 rounded-[var(--r-xs)] text-left font-mono text-[12px] text-ink">
                          <Icon name={expanded ? 'chevron-down' : 'chevron-right'} size={12} className="flex-none text-ink-3" />
                          <span className="truncate">{r.branch} · {r.code}</span>
                        </button>
                      </td>
                      <td className={cn(tableCls.td, 'w-[64px] text-right font-mono text-[12px] text-ink-2 tabular-nums')}>{r.ms}ms</td>
                    </tr>
                    {expanded && (
                      <tr>
                        <td colSpan={4} className={cn(tableCls.td, 'bg-inset font-mono text-[12px] leading-[1.8] text-ink-3')}>
                          <div>{r.ts}</div>
                          <div>{t('settings.logs_f_scope')}: {r.class === '宿主' ? t('settings.logs_scope_host') : r.project ? t('settings.logs_scope_current') : t('settings.logs_scope_unknown')}</div>
                          <div>{t('settings.logs_f_project')}: {r.project ?? '—'}</div>
                          <div>{t('settings.logs_f_agent')}: {r.agent ?? '—'}</div>
                          <div>{t('settings.logs_f_activation')}: {r.activation ?? '—'}</div>
                          <div>{t('settings.logs_f_trace')}: {r.trace ?? '—'}</div>
                          <div className="flex items-center gap-2">
                            <span>{t('settings.logs_f_reference')}: {r.reference ? `${r.reference.kind}:${r.reference.kind === 'action' ? r.reference.id.id : r.reference.id}` : '—'}</span>
                            {referenceEventId(r.reference) !== null && (
                              <button type="button" className="hx-focus rounded-[var(--r-xs)] text-link underline" aria-label={t('settings.logs_jumpReference')}
                                onClick={() => window.dispatchEvent(new CustomEvent(TIMELINE_JUMP_EVENT, { detail: referenceEventId(r.reference) }))}>
                                {t('settings.logs_jumpReference')}
                              </button>
                            )}
                          </div>
                        </td>
                      </tr>
                    )}
                  </Fragment>
                )
              })}
            </tbody>
          </table>
          </>
        )}
      </div>
      <div className="mt-2 flex-none text-[12px] text-ink-3">{t('settingsUi.logsLocal')}</div>
    </div>
  )
}
