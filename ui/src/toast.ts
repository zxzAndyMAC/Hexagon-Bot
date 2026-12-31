// Toast helper facade wrapping the Zustand toast queue (components A18).
import { MEMORY_UNDO_WINDOW_MS } from '@hexagon/protocol-ts'
import type { ProtocolError } from '@hexagon/protocol-ts'
import {
  formatBareProtocolEnumMessage,
  formatProtocolErrorMessage,
  isBareProtocolEnumMessage,
} from './lib/formatProtocolError'
import { normalizeProtocolError, ProtocolErrorException } from './transport/client'
import { useAppStore } from './store'

export function extractErrorMessage(err: unknown): { text: string; code?: string } {
  if (err instanceof ProtocolErrorException) {
    return {
      text: formatProtocolErrorMessage(err.protocolError),
      code: err.protocolError.code,
    }
  }
  if (err && typeof err === 'object') {
    const maybe = err as Partial<ProtocolError> & { message?: string }
    if (typeof maybe.code === 'string') {
      const normalized = normalizeProtocolError(err)
      return { text: formatProtocolErrorMessage(normalized), code: normalized.code }
    }
    if (typeof maybe.message === 'string') {
      return {
        text: isBareProtocolEnumMessage(maybe.message)
          ? formatBareProtocolEnumMessage(maybe.message)
          : maybe.message,
      }
    }
  }
  if (typeof err === 'string') {
    return {
      text: isBareProtocolEnumMessage(err) ? formatBareProtocolEnumMessage(err) : err,
    }
  }
  return { text: formatProtocolErrorMessage(normalizeProtocolError(err)), code: 'internal' }
}

export function toastOk(text: string, action?: { label: string; run: () => unknown | Promise<unknown> }): number {
  return useAppStore.getState().pushToast({ tone: 'ok', text, action })
}

export function toastInfo(text: string, action?: { label: string; run: () => unknown | Promise<unknown> }): number {
  return useAppStore.getState().pushToast({ tone: 'info', text, action })
}

export function toastUndo(text: string, label: string, onUndo: () => unknown | Promise<unknown>, durationMs = MEMORY_UNDO_WINDOW_MS): number {
  return useAppStore.getState().pushToast({
    tone: 'info',
    icon: 'undo',
    text,
    durationMs,
    action: { label, run: onUndo },
  })
}

export function toastError(err: unknown, action?: { label: string; run: () => unknown | Promise<unknown> }): number {
  const { text, code } = extractErrorMessage(err)
  return useAppStore.getState().pushToast({ tone: 'err', text, code, action })
}
