// I10: both editors show the MCP owner's version, health and explicit control.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { api, currentProjectIdentity, errText, sameProjectIdentity } from '../api'
import type { ProjectIdentity } from '../gen/ProjectIdentity'
import type { RunningService } from '../gen/RunningService'
import type { SavedService } from '../gen/SavedService'
import { bindingFor, formatBinding, matches } from '../keymap'
import { fmtTime } from '../usage'
import { Button } from './ui/button'

type Props = {
  name: string
  project: ProjectIdentity | null
  saved: SavedService[]
  running: RunningService[]
  complete: boolean
  active: boolean
  reload: () => void
}

export function McpSavedVersions({ saved, complete }: Pick<Props, 'saved' | 'complete'>) {
  const { t } = useTranslation()
  const multiple = saved.filter(s => s.winner).length > 1
  return <>{saved.map((s, i) => {
    const status = !s.winner ? 'shadowed' : !complete ? 'unknown' : multiple ? 'duplicate' : 'winner'
    return <div key={i}>{t('mcp.saved')} · {t('mcp.origin_' + s.source)} · {s.transport === 'remote' ? t('settingsUi.transportRemote') : s.transport} · <code>{s.version}</code> · {t('capability.' + status)}</div>
  })}</>
}

export function McpApplication({ name, project, saved, running, complete, active, reload }: Props) {
  const { t } = useTranslation()
  const [feedback, setFeedback] = useState('')
  const [sending, setSending] = useState(false)
  const mounted = useRef(true)
  const winners = saved.filter(s => s.winner)
  const unique = complete && winners.length <= 1
  const winner = unique ? winners[0] : undefined
  const starting = running.some(r => r.status === 'starting')
  const live = running.length === 1 ? running[0] : undefined
  const drift = unique && live?.status === 'up' && live.running_version !== winner?.version
  const enabled = !!project && unique && !starting && (!!winner?.spawnable && live?.status !== 'up' || drift ||
    !winner?.spawnable && running.length > 0)
  const binding = bindingFor('applyMcpService')
  const label = t(live?.status === 'down' && winner?.spawnable ? 'mcpApply.retry' : 'mcpApply.apply')
  useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  const apply = async () => {
    if (!enabled || sending || !active || !sameProjectIdentity(project, currentProjectIdentity())) return
    setSending(true)
    setFeedback('')
    try {
      const outcome = await api.applyMcpService(name, winner?.version ?? null, project)
      if (mounted.current && sameProjectIdentity(project, currentProjectIdentity())) {
        if (outcome !== 'applying') setFeedback(t(outcome === 'missingCommand' ? 'capability.noCommand' : outcome === 'invalidName' ? 'capability.invalidName' : 'mcpApply.' + outcome))
        reload()
      }
    } catch (e) {
      if (mounted.current) setFeedback(errText(e))
    } finally { if (mounted.current) setSending(false) }
  }
  return <>
    {running.map((row, i) => <p key={i}>{t('mcp.live')} · {t('capability.' + row.status)}
      {row.running_version && <> · <code>{row.running_version}</code></>}
      {' · '}<time dateTime={row.captured_at} title={row.captured_at}>{fmtTime(row.captured_at)}</time>
      {row.reason && <> · {t('capability.' + row.reason)}</>}</p>)}
    {!running.length && <p>{t('mcp.live')} · {t('capability.notLoaded')}</p>}
    {drift && <p>{t('capability.drift')}</p>}
    {(enabled || starting) && <Button size="xs" disabled={!active || !enabled || sending}
      title={[label, formatBinding(binding)].filter(Boolean).join(' · ')}
      onKeyDown={e => { if (binding && matches(e, binding)) { e.preventDefault(); e.stopPropagation(); void apply() } }}
      onClick={() => void apply()}>{starting ? t('mcpApply.applying') : label}</Button>}
    {feedback && <p role="status">{feedback}</p>}
  </>
}
