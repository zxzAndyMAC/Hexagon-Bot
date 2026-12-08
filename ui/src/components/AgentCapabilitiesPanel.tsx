import { useEffect, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { api, currentProjectIdentity, errText, sameProjectIdentity } from '../api'
import type { AgentCapabilities } from '../gen/AgentCapabilities'
import type { ModelResolution } from '../gen/ModelResolution'
import { useUiStore } from '../store'
import { fmtTime } from '../usage'
import { McpApplication, McpSavedVersions } from './McpApplication'
import { RoleEditor } from './RoleEditor'
import { Button } from './ui/button'
import { Empty } from './ui/empty'
import { InlineError } from './ui/inline-error'
import { NativeSelect } from './ui/native-select'
import { SkeletonRows } from './ui/skeleton'

function openSettings(section: 'slots' | 'models' | 'mcp' | 'skills') {
  window.dispatchEvent(new CustomEvent('hexagon:open-settings-section', { detail: section }))
}

export function AgentCapabilitiesPanel({ active }: { active: boolean }) {
  const { t } = useTranslation()
  const team = useUiStore(s => s.team)
  const selected = useUiStore(s => s.capabilityAgent)
  const projectKey = useUiStore(s => JSON.stringify([s.projectEpoch, s.projectRoot, s.projectGeneration]))
  const agent = selected ?? team[0]?.id
  const member = team.find(a => a.id === agent)
  return <div data-agent-capabilities className="min-h-0 flex-1 overflow-y-auto px-5 py-4 text-[13px] text-ink">
    <div className="mx-auto flex max-w-[1080px] flex-col gap-3">
      {agent ? <>
        <label className="flex flex-wrap items-center gap-2 font-medium">{t('runtime.agent')}
          <NativeSelect aria-label={t('runtime.agent')} value={agent} onChange={e => useUiStore.setState({ capabilityAgent: e.target.value })} className="w-auto max-w-full">
            {!member && <option value={agent}>{agent}</option>}
            {team.map(a => <option key={a.id} value={a.id}>{a.role} · {a.id}</option>)}
          </NativeSelect>
        </label>
        {member ? <AgentFacts key={projectKey + ':' + agent} agent={agent} active={active} /> : <p role="status">{t('capability.noMember')}</p>}
      </> : <Empty icon="users" title={t('capability.noAgents')} />}
    </div>
  </div>
}

function Group({ title, controls, children }: { title: string; controls?: ReactNode; children: ReactNode }) {
  return <section className="space-y-2 border-t border-line-soft pt-3">
    <header className="flex flex-wrap items-center gap-2"><h2 className="mr-auto text-[14px] font-semibold">{title}</h2>{controls}</header>
    {children}
  </section>
}

function ModelFacts({ model }: { model: ModelResolution }) {
  const { t } = useTranslation()
  const live = model.running
  return <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 break-words">
    <dt>{t('agent.modelSlot')}</dt><dd>{model.requested}</dd>
    <dt>{t('mcp.saved')}</dt><dd>{[model.saved_source, model.saved?.provider_id, model.saved?.model, t('capability.' + model.saved_status)].filter(Boolean).join(' · ')}</dd>
    <dt>{t('mcp.live')}</dt><dd>{live ? <>
      {[live.slot, live.provider, live.model, live.source === 'explicit' ? t('capability.explicit') : t('mcp.origin_global'),
        model.fallback && t('capability.fallback')].filter(Boolean).join(' · ')}
      <div className="text-ink-2">{t('capability.' + live.credential)} · <time dateTime={live.captured_at} title={live.captured_at}>{fmtTime(live.captured_at)}</time></div>
    </> : t('capability.notLoaded')}</dd>
  </dl>
}

function Services({ facts, active, reload }: { facts: AgentCapabilities; active: boolean; reload: () => void }) {
  const { t } = useTranslation()
  const names = [...new Set([...facts.saved_services, ...facts.running_services].map(s => s.name))].sort()
  if (!names.length) return <p>{t('settingsUi.none')}</p>
  return <ul className="divide-y divide-line-soft">{names.map(name => {
    const saved = facts.saved_services.filter(s => s.name === name)
    const winners = saved.filter(s => s.winner)
    const running = facts.running_services.filter(s => s.name === name)
    const complete = facts.unreadable_service_sources.length === 0
    const winner = winners.length === 1 && complete ? winners[0] : undefined
    const granted = facts.grants.some(g => g.kind === 'mcp' && g.name === name)
    const delegated = facts.delegated.some(g => g.kind === 'mcp' && g.name === name)
    return <li key={name} className="space-y-1 break-words py-2" data-service={name}>
      <h3 className="font-semibold">{name}</h3>
      <McpSavedVersions saved={saved} complete={complete} />
      {winner?.disabled && <p>{t('settingsUi.disabledChip')}</p>}
      {winner?.transport === 'remote' && <p>{t('mcp.remoteHint')}</p>}
      {winner && !winner.disabled && winner.transport === 'stdio' && !winner.spawnable && <p>{t('capability.noCommand')}</p>}
      <McpApplication name={name} project={currentProjectIdentity()} saved={saved} running={running}
        complete={complete} active={active} reload={reload} />
      {running.length > 0 && <p>{t('capability.registered')} · {facts.tools.filter(n => n.startsWith('mcp:' + name + ':')).join(', ') || t('settingsUi.none')}</p>}
      <p className="text-ink-2">{[granted && t('capability.grant'), delegated && t('capability.delegated')].filter(Boolean).join(' · ') || t('capability.noServiceGrant')}</p>
    </li>
  })}</ul>
}

function AgentFacts({ agent, active }: { agent: string; active: boolean }) {
  const { t } = useTranslation()
  const [data, setData] = useState<AgentCapabilities | null>(null)
  const [revision, setRevision] = useState(0)
  const [error, setError] = useState('')
  const [loading, setLoading] = useState(true)
  const [editing, setEditing] = useState(false)
  useEffect(() => {
    if (!active) return
    let live = true
    const epoch = useUiStore.getState().projectEpoch
    const project = currentProjectIdentity()
    const current = () => {
      const identity = currentProjectIdentity()
      return live && epoch === useUiStore.getState().projectEpoch &&
        (sameProjectIdentity(project, identity) || (!project && !identity))
    }
    setError('')
    setLoading(true)
    api.agentCapabilities(agent).then(next => {
      if (current() && next.agent === agent) setData(next)
    }).catch(e => { if (current()) setError(errText(e)) })
      .finally(() => { if (current()) setLoading(false) })
    return () => { live = false }
  }, [agent, active, revision])
  // Schedule the next read after completion. A slow read must be allowed to finish.
  useEffect(() => {
    if (!active || loading || error || !data?.running_services.some(s => s.status === 'starting')) return
    const timer = setTimeout(() => setRevision(n => n + 1), 450)
    return () => clearTimeout(timer)
  }, [active, data, loading, error])
  const reload = () => setRevision(n => n + 1)
  const edit = (section: 'mcp' | 'slots' | 'skills' | 'models') =>
    <Button size="xs" onClick={() => openSettings(section)}>{t('settings.nav_' + section)}</Button>
  return <>
    <div className="flex flex-wrap items-center gap-2">
      <p className="mr-auto text-ink-2">{t('capability.context')}</p>
      <Button size="xs" loading={loading} onClick={reload}>{t('usage.refresh')}</Button>
      <Button size="xs" aria-expanded={editing} onClick={() => { if (editing) reload(); setEditing(v => !v) }}>{t('agent.editRole')}</Button>
    </div>
    {editing && <RoleEditor agentId={agent} onRefresh={reload} onClose={() => { setEditing(false); reload() }} />}
    {error && <InlineError title={t(data ? 'runtime.stale' : 'runtime.error')} desc={error} retryLabel={t('usage.refresh')} onRetry={reload} />}
    {loading && !data && <div role="status" aria-label={t('app.loading')}><SkeletonRows /></div>}
    {data && <>
      <p className="text-[12px] text-ink-3"><time dateTime={data.read_at} title={data.read_at}>{t('runtime.readAt', { time: fmtTime(data.read_at) })}</time></p>
      <Group title={t('agentDetail.model')} controls={<>{edit('slots')}{edit('models')}</>}>
        <p className="text-ink-2">{t(data.instance_slot ? 'capability.instanceSlot' : 'capability.defaultSlot')}</p>
        <ModelFacts model={data.model} />
        {data.decision && <><h3>{t('capability.decision')}</h3><ModelFacts model={data.decision} /></>}
        {data.decision_uses_chat && <p>{t('capability.decisionChat')}</p>}
      </Group>
      <Group title={t('settings.nav_mcp')} controls={edit('mcp')}>
        {data.unreadable_service_sources.map(src => <p role="status" key={src}>{t('mcp.origin_' + src)} · {t('capability.readError')}</p>)}
        <Services facts={data} active={active && !error && !loading} reload={reload} /></Group>
      <Group title={t('settings.nav_skills')} controls={edit('skills')}>
        <p className="text-ink-2">{t('capability.preferred')} · {data.role_source ? t('skills.origin_' + data.role_source) : t('capability.unknown')}. {t('capability.skillHint')}</p>
        {!!data.missing_preferences.length && <p>{t('capability.notLoaded')} · {data.missing_preferences.join(', ')}</p>}
        <ul className="divide-y divide-line-soft">{data.skills.map(s => <li key={s.name} className="break-words py-2" data-skill={s.name}>
          <h3 className="font-semibold">{s.name}</h3>
          <p>{s.sources.map(src => [t('skills.origin_' + src.scope), src.directory && src.directory !== s.name && src.directory].filter(Boolean).join(' / ')).join(' → ')} · {t(s.preferred ? 'capability.preferred' : 'capability.otherSkill')} · {t(s.muted ? 'capability.muted' : s.manual_only ? 'capability.manual' : 'capability.discoverable')}</p>
          {s.muted && s.manual_only && <p>{t('capability.manual')}</p>}
        </li>)}</ul>
        {!data.skills.length && <p>{t('settingsUi.none')}</p>}
      </Group>
      <Group title={t('capability.authority')}>
        <p>{t('capability.grant')} · {data.grants.map(g => g.kind + '/' + g.name).join(', ') || t('settingsUi.none')}</p>
        <p>{t(data.delegation.paused ? 'delegation.pillPaused' : data.delegation.enabled ? 'delegation.on' : 'delegation.off')} · #{data.delegation.generation}</p>
        <p>{t('capability.delegated')} · {data.delegated.map(g => g.kind + '/' + g.name).join(', ') || t('settingsUi.none')}</p>
      </Group>
      <Group title={t('capability.registered')}>
        <p>{t('capability.schemaHint')}</p>
        <details><summary className="hx-focus cursor-pointer">{t('capability.schemas')} ({data.tools.length})</summary>
          <ul className="mt-2 flex flex-wrap gap-x-3 gap-y-1">{data.tools.map(n => <li key={n}><code>{n}</code></li>)}</ul>
        </details>
        {!!data.route_dependent_tools.length && <p>{t('capability.byRoute')} · {data.route_dependent_tools.join(', ')}</p>}
      </Group>
    </>}
  </>
}
