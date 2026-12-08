import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { api, currentProjectIdentity, sameProjectIdentity } from '../api'
import type { SupportPreview } from '../gen/SupportPreview'
import type { ProjectIdentity } from '../gen/ProjectIdentity'
import { bindingFor, formatBinding, matches } from '../keymap'
import { useUiStore } from '../store'
import i18n from '../i18n'
import { Button } from './ui/button'
import { Dialog, DialogContent, DialogTitle, DialogDescription } from './ui/dialog'

type Draft = { project: ProjectIdentity; epoch: number; preview?: SupportPreview; publishing?: boolean; cancelRequested?: boolean }

// I11: the host keeps one preview per incarnation. If a dismissed slow read
// arrives after a newer read, it can replace the newer ticket before revocation.
// Serialize just acquisition and stale-ticket cleanup across detail remounts.
const previewReads = new Map<string, Promise<void>>()

async function queuePreview(project: ProjectIdentity, read: () => Promise<void>) {
  const key = JSON.stringify([project.project_root, project.generation])
  const preceding = previewReads.get(key) ?? Promise.resolve()
  const next = preceding.then(read, read)
  previewReads.set(key, next)
  try {
    await next
  } finally {
    if (previewReads.get(key) === next) previewReads.delete(key)
  }
}

export function SupportBundleExport({ root, water }: { root: number; water: number }) {
  const { t } = useTranslation()
  const [preview, setPreview] = useState<SupportPreview | null>(null)
  const [phase, setPhase] = useState<'idle'|'loading'|'ready'|'saving'>('idle')
  const [feedback, setFeedback] = useState('')
  const draft = useRef<Draft | null>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const current = (d: Draft) => draft.current === d && sameProjectIdentity(currentProjectIdentity(), d.project) && useUiStore.getState().projectEpoch === d.epoch
  const revoke = (d: Draft) => d.preview ? api.cancelSupportBundle(d.preview.ticket, d.project) : Promise.resolve(true)

  useEffect(() => () => {
    const d = draft.current
    draft.current = null
    if (d) {
      void revoke(d).catch(() => {})
      if (!d.publishing && useUiStore.getState().projectEpoch !== d.epoch) useUiStore.getState().pushToast(i18n.t('supportBundle.changed'), 'info')
    }
  }, [])

  const finish = (message: string) => {
    draft.current = null
    setPreview(null)
    setPhase('idle')
    setFeedback(message)
  }
  const cancel = async () => {
    const d = draft.current
    if (!d) return
    // During a write, the host resolves cancel versus atomic publication.
    // A save that already won must retain its successful outcome.
    if (!d.publishing) {
      finish(t('supportBundle.cancelled'))
      void revoke(d).catch(() => {})
      return
    }
    try {
      d.cancelRequested = true
      const revoked = await revoke(d)
      if (current(d) && (revoked || !d.publishing)) finish(t('supportBundle.cancelled'))
    } catch {
      if (current(d)) setFeedback(t('supportBundle.failed'))
    }
  }
  const open = async () => {
    if (draft.current) return
    const project = currentProjectIdentity()
    if (!project) { setFeedback(t('supportBundle.changed')); return }
    const d: Draft = { project, epoch: useUiStore.getState().projectEpoch }
    draft.current = d
    setPhase('loading')
    setFeedback('')
    await queuePreview(project, async () => {
      if (!current(d)) return
      try {
        d.preview = await api.previewSupportBundle(root, water, project)
        if (!current(d)) {
          await revoke(d)
          return
        }
        setPreview(d.preview)
        setPhase('ready')
      } catch {
        if (current(d)) finish(t('supportBundle.previewFailed'))
      }
    })
  }
  const write = async () => {
    const d = draft.current
    if (!d?.preview || !current(d) || phase !== 'ready') return
    setPhase('saving')
    setFeedback('')
    try {
      const { save } = await import('@tauri-apps/plugin-dialog')
      if (!current(d)) return
      const path = await save({defaultPath: 'hexagon-run-' + root + '.json', filters:[{name:'JSON',extensions:['json']}]})
      if (!current(d)) return
      if (!path) { await cancel(); return }
      d.publishing = true
      await api.saveSupportBundle(d.preview.ticket, path, d.project)
      if (current(d)) finish(t('supportBundle.saved'))
      else useUiStore.getState().pushToast(i18n.t('supportBundle.saved'), 'ok')
    } catch {
      if (current(d)) {
        if (d.cancelRequested) finish(t('supportBundle.cancelled'))
        else {setFeedback(t('supportBundle.failed')); setPhase('ready')}
      } else if (d.publishing && !sameProjectIdentity(d.project,currentProjectIdentity())) useUiStore.getState().pushToast(i18n.t('supportBundle.changed'), 'info')
    } finally {
      d.publishing = false
    }
  }
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const bound = bindingFor('exportSupportBundle')
      if (event.defaultPrevented || event.repeat || !bound || !matches(event,bound) ||
        useUiStore.getState().modalScope !== 'runtime' || draft.current ||
        document.querySelector('[role="dialog"]') || (event.target instanceof HTMLElement &&
        event.target.closest('input,textarea,select,[contenteditable="true"]'))) return
      event.preventDefault()
      event.stopPropagation()
      trigger.current?.click()
    }
    window.addEventListener('keydown',onKey,true)
    return () => window.removeEventListener('keydown',onKey,true)
  }, [])
  const label = t('supportBundle.open')
  const binding = bindingFor('exportSupportBundle')
  return <>
    <Button ref={trigger} size="xs" onClick={() => void open()} title={[label,formatBinding(binding)].filter(Boolean).join(' · ')}
      >{label}</Button>
    {phase === 'idle' && feedback && <span role="status">{feedback}</span>}
    <Dialog open={phase !== 'idle'} onOpenChange={show => {if (!show) void cancel()}}>
      <DialogContent onCloseAutoFocus={e => {e.preventDefault(); trigger.current?.focus()}}
        onKeyDown={e => {if(e.key === 'Escape') e.stopPropagation()}}>
        <DialogTitle>{label}</DialogTitle>
        <DialogDescription>{t('supportBundle.description')}</DialogDescription>
        {preview ? <>
          <p>{t('supportBundle.scope', {root, water, project:preview.scope.project_alias, gen:preview.scope.generation})}</p>
          <p>{t('supportBundle.counts', {events:preview.scope.event_count, requests:preview.scope.request_count, limit:preview.scope.page_limit, time:preview.scope.state_read_at})}</p>
          {(preview.scope.event_page_limited || preview.scope.request_page_limited) && <p>{t('supportBundle.partial')}</p>}
          <p>{t('supportBundle.omitted')}</p>
          {!!preview.gaps.length && <ul className="max-h-36 list-disc overflow-auto pl-5">{preview.gaps.map(gap => <li key={gap}>{t('supportBundle.gaps.' + gap)}</li>)}</ul>}
        </> : <p role="status">{t('app.loading')}</p>}
        {feedback && <p role="alert">{feedback}</p>}
        {phase === 'saving' && <p role="status">{t('supportBundle.saving')}</p>}
        <div className="flex flex-wrap justify-end gap-2">
          <Button size="sm" onClick={() => void cancel()}>{t('supportBundle.cancel')}</Button>
          <Button size="sm" variant="default" disabled={phase !== 'ready'} onClick={() => void write()}>{t('supportBundle.save')}</Button>
        </div>
      </DialogContent>
    </Dialog>
  </>
}
