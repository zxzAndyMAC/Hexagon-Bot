import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useUiStore } from '../store'
import { api, errText } from '../api'
import { ObservedActionTiming } from './ActionTiming'
import type { DetachedActionTiming } from '../gen/DetachedActionTiming'

export function ToolEvidenceLink({ id, label }: { id: number; label?: string }) {
  const { t } = useTranslation()
  const epoch = useUiStore((s) => s.projectEpoch)
  const [reading, setReading] = useState<{ epoch: number; id: number; detail: DetachedActionTiming } | null>(
    null,
  )
  const [error, setError] = useState('')
  const sequence = useRef(0)
  const button = useRef<HTMLButtonElement>(null)
  const returnTo = useRef<{ epoch: number; id: number } | null>(null)
  const runtime = useUiStore((s) => s.runtimeView)
  useEffect(() => {
    if (runtime || !returnTo.current) return
    const target = returnTo.current
    returnTo.current = null
    if (target.epoch === epoch && target.id === id && !button.current?.closest('[hidden]')) {
      button.current?.focus({ preventScroll: true })
    }
  }, [runtime, epoch, id])
  useEffect(
    () => () => {
      sequence.current++
    },
    [id, epoch],
  )
  const open = async () => {
    const request = ++sequence.current
    if (reading) {
      setReading(null)
      return
    }
    setError('')
    try {
      const detail = await api.detachedActionTiming(id)
      if (request !== sequence.current || epoch !== useUiStore.getState().projectEpoch) return
      if (detail) setReading({ epoch, id, detail })
      else {
        returnTo.current = { epoch, id }
        useUiStore.getState().openRuntimeOverview(id)
      }
    } catch (e) {
      if (request === sequence.current && epoch === useUiStore.getState().projectEpoch) setError(errText(e))
    }
  }
  const detail = reading?.id === id && reading.epoch === epoch ? reading.detail : null
  return (
    <>
      <button
        ref={button}
        className="hx-focus text-[12px] text-ink-2 underline"
        type="button"
        onClick={() => void open()}
      >
        {label ?? t('executionEvidence.open')} #{id}
      </button>
      {error && <p role="alert">{error}</p>}
      {detail && (
        <section aria-label={t('actionTiming.title')}>
          <code>{detail.action}</code>
          {detail.truncated && <p>{t('executionEvidence.partial')}</p>}
          <ObservedActionTiming
            root={null}
            turn={null}
            event={id}
            action={detail.action}
            water={0}
            spans={detail.intervals}
            detachedState={detail.state}
            active
          />
        </section>
      )}
    </>
  )
}
