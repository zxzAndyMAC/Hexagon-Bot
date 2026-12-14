// Toast host built on Sonner + ToastPill (components A18).
// Supports configurable durationMs (e.g. 5s MEMORY_UNDO_WINDOW_MS for memory delete undo)
// and F6 (focusToasts) keyboard focus jump.
import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { toast } from 'sonner'
import { toastError } from '../toast'
import { useUiStore, type Toast } from '../store'
import { bindingFor, matches } from '../keymap'
import { TOAST_MIN_OFFSET, Toaster, ToastPill } from '@/components/ui/sonner'

export function ToastHost() {
  const { t } = useTranslation()
  const toasts = useUiStore((s) => s.toasts)
  const shown = useRef(new Set<number>())
  const [offset, setOffset] = useState(TOAST_MIN_OFFSET)

  useLayoutEffect(() => {
    if (!toasts.length) return
    const tops = [...document.querySelectorAll('.composer-box, [data-composer]')]
      .map((el) => el.getBoundingClientRect().top).filter((v) => v > 0)
    const top = tops.length ? Math.min(...tops) : 0
    setOffset(top > 0 ? Math.max(TOAST_MIN_OFFSET, Math.round(window.innerHeight - top + 8)) : TOAST_MIN_OFFSET)
  }, [toasts])

  useEffect(() => {
    const live = new Set(toasts.map((x) => x.id))
    for (const x of toasts) {
      if (shown.current.has(x.id)) continue
      shown.current.add(x.id)
      show(x)
    }
    for (const id of [...shown.current]) {
      if (!live.has(id)) { shown.current.delete(id); toast.dismiss(id) }
    }
  }, [toasts])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!matches(e, bindingFor('focusToasts'))) return
      const target = document.querySelector<HTMLElement>('[data-slot="toast"] [data-toast-action]')
      if (!target) return
      e.preventDefault()
      target.focus()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  return <Toaster offset={offset} hotkey={[]} containerAriaLabel={t('feedback.region')} />
}

function show(t: Toast) {
  const dismiss = () => useUiStore.getState().dismissToast(t.id)
  toast.custom(
    (id) => (
      <ToastPill
        tone={t.tone}
        icon={t.icon}
        text={t.text}
        code={t.code}
        action={t.action?.label}
        onAction={t.action && (() => {
          toast.dismiss(id)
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
