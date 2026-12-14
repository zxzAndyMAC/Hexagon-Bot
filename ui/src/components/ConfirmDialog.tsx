// In-app confirmation modal built on shared A17 AlertDialog (feedback#confirm).
// Danger confirmations focus Cancel by default; safe confirmations focus Confirm.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useUiStore, type ConfirmReq } from '../store'
import { toastError } from '../toast'
import { bindingFor, matches, type ActionId } from '../keymap'
import {
  AlertDialog, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogTitle,
} from '@/components/ui/alert-dialog'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Kbd, ShortcutKbd } from '@/components/ui/kbd'

export function ConfirmDialog({
  title,
  body,
  danger,
  confirmLabel,
  input,
  onConfirm,
  onCancel,
  alternate,
  confirmAction,
  cancelAction,
}: {
  title: string
  body?: string
  danger?: boolean
  confirmLabel?: string
  input?: { placeholder?: string; required?: boolean }
  onConfirm: (inputValue: string) => unknown | Promise<unknown>
  onCancel: () => void
  alternate?: ConfirmReq['alternate']
  confirmAction?: ActionId
  cancelAction?: ActionId
}) {
  const { t } = useTranslation()
  const [busy, setBusy] = useState<'confirm' | 'alternate' | null>(null)
  const [inputVal, setInputVal] = useState('')
  const confirmRef = useRef<HTMLButtonElement>(null)
  const cancelRef = useRef<HTMLButtonElement>(null)
  const alternateRef = useRef<HTMLButtonElement>(null)
  const inputRef = useRef<HTMLInputElement>(null)
  const kbd = (action?: ActionId) => (action && bindingFor(action) ? <ShortcutKbd binding={bindingFor(action)} /> : null)

  useEffect(() => {
    const h = (e: KeyboardEvent) => {
      if (document.querySelector('dialog[open]')) return
      if (busy) return
      if (cancelAction ? matches(e, bindingFor(cancelAction)) : e.key === 'Escape') {
        e.preventDefault(); e.stopImmediatePropagation(); onCancel()
      } else if (confirmAction && matches(e, bindingFor(confirmAction))) {
        e.preventDefault(); e.stopImmediatePropagation(); confirmRef.current?.click()
      } else if (alternate?.action && matches(e, bindingFor(alternate.action))) {
        e.preventDefault(); e.stopImmediatePropagation(); alternateRef.current?.click()
      }
    }
    window.addEventListener('keydown', h, true)
    return () => window.removeEventListener('keydown', h, true)
  }, [onCancel, busy, cancelAction, confirmAction, alternate])

  const confirm = async () => {
    if (busy) return
    if (input?.required && !inputVal.trim()) return
    setBusy('confirm')
    try {
      await onConfirm(inputVal.trim())
    } finally {
      setBusy(null)
    }
  }
  const runAlternate = async () => {
    if (busy || !alternate) return
    setBusy('alternate')
    try { await alternate.run() } finally { setBusy(null) }
  }
  const enterConfirms = !danger && !input

  return (
    <AlertDialog open onOpenChange={(open) => { if (!open && !busy) onCancel() }}>
      <AlertDialogContent
        busy={busy != null}
        data-confirm-dialog
        className="w-[min(430px,calc(100vw-48px))] gap-0 px-5 pt-5 pb-3.5"
        onOpenAutoFocus={(e) => {
          e.preventDefault()
          const first = input ? inputRef : danger ? cancelRef : confirmRef
          first.current?.focus()
        }}
        onEscapeKeyDown={(e) => e.preventDefault()}
      >
        <AlertDialogTitle>{title}</AlertDialogTitle>
        {body
          ? <AlertDialogDescription className="mt-1 whitespace-pre-wrap">{body}</AlertDialogDescription>
          : <AlertDialogDescription className="sr-only">{title}</AlertDialogDescription>}
        {input && (
          <Input
            ref={inputRef}
            value={inputVal}
            onChange={(e) => setInputVal(e.target.value)}
            placeholder={input.placeholder}
            className="mt-3 font-mono"
            onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); void confirm() } }}
          />
        )}
        <AlertDialogFooter className="mt-5">
          <Button ref={cancelRef} size="sm" data-confirm="cancel" disabled={busy != null} onClick={onCancel}>
            {t('common.cancel')}{kbd(cancelAction) ?? <Kbd>Esc</Kbd>}
          </Button>
          {alternate && (
            <Button ref={alternateRef} size="sm" data-confirm="alternate" loading={busy === 'alternate'}
              disabled={busy === 'confirm'} onClick={() => void runAlternate()}>
              {alternate.label}{kbd(alternate.action)}
            </Button>
          )}
          <Button
            ref={confirmRef}
            size="sm"
            data-confirm="confirm"
            variant={danger ? 'danger' : 'primary'}
            loading={busy === 'confirm'}
            disabled={busy === 'alternate' || Boolean(input?.required && !inputVal.trim())}
            onClick={() => void confirm()}
          >
            {confirmLabel ?? t('common.confirm')}{kbd(confirmAction) ?? (enterConfirms ? <Kbd>↵</Kbd> : null)}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

export function ConfirmHost() {
  const req = useUiStore((s) => s.confirmReq)
  const clear = useUiStore((s) => s.clearConfirm)
  if (!req) return null
  const run = async (action: () => unknown | Promise<unknown>) => {
    let succeeded = false
    try {
      await action()
      succeeded = true
    } catch (e) {
      toastError(e)
    } finally {
      if (useUiStore.getState().confirmReq === req) clear(succeeded)
    }
  }
  return (
    <ConfirmDialog
      title={req.title}
      body={req.body}
      danger={req.danger}
      confirmLabel={req.confirmLabel}
      confirmAction={req.confirmAction}
      cancelAction={req.cancelAction}
      input={req.input}
      onCancel={() => clear()}
      alternate={req.alternate && { ...req.alternate, run: () => run(req.alternate!.run) }}
      onConfirm={(v) => run(() => req.run(v))}
    />
  )
}
