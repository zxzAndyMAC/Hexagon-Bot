// Toast host built on Sonner + ToastPill (components A18).
// Plan B1 top-right placement with dynamic CuaStatusCapsule avoidance,
// configurable durationMs (e.g. 5s MEMORY_UNDO_WINDOW_MS for memory delete undo),
// manual × dismiss, and F6 (focusToasts) keyboard focus jump.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import { toastError } from '../toast'
import { useUiStore, type Toast } from '../store'
import { bindingFor, matches } from '../keymap'
import {
  TOAST_CUA_TOP_OFFSET,
  TOAST_RIGHT_OFFSET,
  TOAST_TOP_OFFSET,
  Toaster,
  ToastPill,
} from '@/components/ui/sonner'

export function ToastHost() {
  const { t } = useTranslation()
  const toasts = useUiStore((s) => s.toasts)
  const sidecarOpen = useUiStore((s) => s.sidecarOpen)
  const cuaSnapshot = useUiStore((s) => s.cuaSnapshot)
  const cuaError = useUiStore((s) => s.cuaError)
  const lastCuaStopAck = useUiStore((s) => s.lastCuaStopAck)
  const shown = useRef(new Set<number>())
  const [measuredCuaTop, setMeasuredCuaTop] = useState(TOAST_CUA_TOP_OFFSET)
  const closeLabel = t('common.close')
  const closeLabelRef = useRef(closeLabel)

  const cuaCapsuleVisible =
    !sidecarOpen &&
    (Boolean(cuaSnapshot && cuaSnapshot.state !== 'idle') ||
      Boolean(lastCuaStopAck) ||
      Boolean(cuaError))

  const topOffset = cuaCapsuleVisible ? measuredCuaTop : TOAST_TOP_OFFSET

  useEffect(() => {
    closeLabelRef.current = closeLabel
  }, [closeLabel])

  useLayoutEffect(() => {
    if (!cuaCapsuleVisible) return
    let ro: ResizeObserver | null = null
    let rafId: number | null = null

    const attachAndMeasure = (): boolean => {
      const el = document.querySelector<HTMLElement>('[data-slot="cua-capsule"]')
      const bottom = el ? el.getBoundingClientRect().bottom : 0
      setMeasuredCuaTop(
        bottom > 0 ? Math.max(TOAST_CUA_TOP_OFFSET, Math.ceil(bottom + 8)) : TOAST_CUA_TOP_OFFSET,
      )
      if (!el) return false
      if (typeof ResizeObserver !== 'undefined') {
        ro = new ResizeObserver(() => {
          const nextBottom = el.getBoundingClientRect().bottom
          setMeasuredCuaTop(
            nextBottom > 0
              ? Math.max(TOAST_CUA_TOP_OFFSET, Math.ceil(nextBottom + 8))
              : TOAST_CUA_TOP_OFFSET,
          )
        })
        ro.observe(el)
      }
      return true
    }

    if (!attachAndMeasure() && typeof requestAnimationFrame !== 'undefined') {
      rafId = requestAnimationFrame(() => {
        rafId = null
        attachAndMeasure()
      })
    }

    return () => {
      if (rafId !== null) cancelAnimationFrame(rafId)
      ro?.disconnect()
    }
  }, [cuaCapsuleVisible, cuaSnapshot, cuaError, lastCuaStopAck])

  useEffect(() => {
    const live = new Set(toasts.map((x) => x.id))
    for (const id of [...shown.current]) {
      if (!live.has(id)) {
        shown.current.delete(id)
        toast.dismiss(id)
      }
    }
    for (const x of toasts) {
      if (shown.current.has(x.id)) continue
      shown.current.add(x.id)
      show(x, closeLabelRef.current)
    }
  }, [toasts])

  useEffect(() => {
    const activeShown = shown.current
    return () => {
      for (const id of [...activeShown]) {
        toast.dismiss(id)
      }
      activeShown.clear()
    }
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!matches(e, bindingFor('focusToasts'))) return
      const target = document.querySelector<HTMLElement>(
        '[data-slot="toast"] [data-toast-action], [data-slot="toast"] [data-toast-close]',
      )
      if (!target) return
      e.preventDefault()
      target.focus()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  const toastOffset = useMemo(
    () => ({ top: topOffset, right: TOAST_RIGHT_OFFSET }),
    [topOffset],
  )

  return (
    <Toaster
      offset={toastOffset}
      mobileOffset={toastOffset}
      hotkey={[]}
      containerAriaLabel={t('feedback.region')}
    />
  )
}

function show(t: Toast, closeLabel: string) {
  const dismiss = () => useUiStore.getState().dismissToast(t.id)
  toast.custom(
    (id) => (
      <ToastPill
        tone={t.tone}
        icon={t.icon}
        text={t.text}
        code={t.code}
        action={t.action?.label}
        dismissLabel={closeLabel}
        onDismiss={() => {
          toast.dismiss(id)
          useUiStore.getState().dismissToast(t.id)
        }}
        onAction={t.action && (() => {
          toast.dismiss(id)
          useUiStore.getState().dismissToast(t.id)
          void Promise.resolve().then(t.action!.run).catch((e) => toastError(e))
        })}
      />
    ),
    {
      id: t.id,
      duration: t.durationMs,
      onDismiss: dismiss,
      onAutoClose: dismiss,
    },
  )
}
