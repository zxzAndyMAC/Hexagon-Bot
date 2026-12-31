// Pure React + Zustand controlled ToastHost (components A18, zero Sonner runtime).
// - Zero requestAnimationFrame, zero transitionend, zero 200ms exit delay: dismissToast(id) unmounts
//   DOM & AX nodes synchronously in 1 React render cycle (100% immune to macOS WKWebView 0 FPS occlusion).
// - Centered over the main content stage (`top-center`), spanning `[mainLeft, right: 0]`.
// - Dynamically avoids CuaStatusCapsule when horizontally overlapping the centered toast band.
// - Supports hover pause on normal timer (never blocking hard TTL), manual × dismiss, and F6 keyboard focus.
import { useEffect, useLayoutEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { toastError } from '../toast'
import { formatBareProtocolEnumMessage, isBareProtocolEnumMessage } from '../lib/formatProtocolError'
import { useUiStore } from '../store'
import { bindingFor, matches } from '../keymap'
import { SIDEBAR_COLLAPSED_WIDTH } from '../layout'
import {
  TOAST_CUA_TOP_OFFSET,
  TOAST_TOP_OFFSET,
  ToastPill,
} from '@/components/ui/sonner'

const TOAST_BAND_HALF_WIDTH_PX = 280

function measureMainLeft(sidebarCollapsed: boolean, sidebarWidth: number): number {
  if (typeof document === 'undefined') return 0
  const sidebarEl = document.querySelector<HTMLElement>('[data-slot="sidebar"]')
  if (!sidebarEl) return 0
  const rect = sidebarEl.getBoundingClientRect()
  if (rect.width > 0) {
    return Math.max(0, Math.round(rect.right))
  }
  return sidebarCollapsed ? SIDEBAR_COLLAPSED_WIDTH : sidebarWidth
}

function measureCuaTopOffset(
  capsuleEl: HTMLElement | null,
  sidebarCollapsed: boolean,
  sidebarWidth: number,
): number {
  if (!capsuleEl) return TOAST_CUA_TOP_OFFSET
  const rect = capsuleEl.getBoundingClientRect()
  if (rect.width > 0 && rect.bottom > 0) {
    const mainLeft = measureMainLeft(sidebarCollapsed, sidebarWidth)
    const viewportWidth = typeof window !== 'undefined' ? window.innerWidth : 0
    const mainCenterX = mainLeft + Math.max(0, viewportWidth - mainLeft) / 2
    const overlapsToastBand =
      rect.left < mainCenterX + TOAST_BAND_HALF_WIDTH_PX &&
      rect.right > mainCenterX - TOAST_BAND_HALF_WIDTH_PX
    if (!overlapsToastBand) return TOAST_TOP_OFFSET
    return Math.max(TOAST_CUA_TOP_OFFSET, Math.ceil(rect.bottom + 8))
  }
  // In jsdom (rect.bottom === 0), conservatively shift so unit tests stay deterministic.
  return TOAST_CUA_TOP_OFFSET
}

export function ToastHost() {
  const { t } = useTranslation()
  const toasts = useUiStore((s) => s.toasts)
  const dismissToast = useUiStore((s) => s.dismissToast)
  const setToastHoverPaused = useUiStore((s) => s.setToastHoverPaused)
  const sidecarOpen = useUiStore((s) => s.sidecarOpen)
  const cuaSnapshot = useUiStore((s) => s.cuaSnapshot)
  const cuaError = useUiStore((s) => s.cuaError)
  const lastCuaStopAck = useUiStore((s) => s.lastCuaStopAck)
  const sidebarCollapsed = useUiStore((s) => s.sidebarCollapsed)
  const sidebarWidth = useUiStore((s) => s.sidebarWidth)

  const [mainLeft, setMainLeft] = useState(() => measureMainLeft(sidebarCollapsed, sidebarWidth))
  const [measuredCuaTop, setMeasuredCuaTop] = useState(TOAST_CUA_TOP_OFFSET)
  const closeLabel = t('common.close')

  const hasActiveCua = Boolean(cuaSnapshot && cuaSnapshot.state !== 'idle')
  const cuaCapsuleVisible =
    !sidecarOpen && (hasActiveCua || Boolean(lastCuaStopAck) || Boolean(cuaError))

  const topOffset = cuaCapsuleVisible ? measuredCuaTop : TOAST_TOP_OFFSET
  const visibleToasts = toasts.slice(-2)

  // Measure sidebar right edge so top-center aligns over the main content stage.
  useLayoutEffect(() => {
    let ro: ResizeObserver | null = null
    let rafId: number | null = null

    const updateMainLeft = () => {
      setMainLeft(measureMainLeft(sidebarCollapsed, sidebarWidth))
    }

    const attach = (): boolean => {
      updateMainLeft()
      const sidebarEl = document.querySelector<HTMLElement>('[data-slot="sidebar"]')
      if (!sidebarEl) return false
      if (typeof ResizeObserver !== 'undefined') {
        ro = new ResizeObserver(updateMainLeft)
        ro.observe(sidebarEl)
      }
      return true
    }

    if (!attach() && typeof requestAnimationFrame !== 'undefined') {
      rafId = requestAnimationFrame(() => {
        rafId = null
        attach()
      })
    }

    window.addEventListener('resize', updateMainLeft)
    return () => {
      window.removeEventListener('resize', updateMainLeft)
      if (rafId !== null) cancelAnimationFrame(rafId)
      ro?.disconnect()
    }
  }, [sidebarCollapsed, sidebarWidth])

  // Dynamic CuaStatusCapsule horizontal-intersection avoidance.
  useLayoutEffect(() => {
    if (!cuaCapsuleVisible) return
    let ro: ResizeObserver | null = null
    let rafId: number | null = null

    const updateCuaOffset = () => {
      const el = document.querySelector<HTMLElement>('[data-slot="cua-capsule"]')
      setMeasuredCuaTop(measureCuaTopOffset(el, sidebarCollapsed, sidebarWidth))
    }

    const attachAndMeasure = (): boolean => {
      const el = document.querySelector<HTMLElement>('[data-slot="cua-capsule"]')
      setMeasuredCuaTop(measureCuaTopOffset(el, sidebarCollapsed, sidebarWidth))
      if (!el) return false
      if (typeof ResizeObserver !== 'undefined') {
        ro = new ResizeObserver(updateCuaOffset)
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

    window.addEventListener('resize', updateCuaOffset)
    return () => {
      window.removeEventListener('resize', updateCuaOffset)
      if (rafId !== null) cancelAnimationFrame(rafId)
      ro?.disconnect()
    }
  }, [cuaCapsuleVisible, cuaSnapshot, cuaError, lastCuaStopAck, sidebarCollapsed, sidebarWidth])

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

  return (
    <section
      data-slot="toast-host"
      data-toast-position="top-center"
      data-toast-top-offset={topOffset}
      role="region"
      aria-live="polite"
      aria-label={t('feedback.region')}
      style={{ top: `${topOffset}px`, left: `${mainLeft}px`, right: 0 }}
      className="pointer-events-none fixed z-[90] flex flex-col items-center gap-2 px-4"
    >
      {visibleToasts.map((item) => {
        const displayText =
          item.tone === 'err' && isBareProtocolEnumMessage(item.text)
            ? formatBareProtocolEnumMessage(item.text, item.code)
            : item.text
        return (
        <ToastPill
          key={item.id}
          tone={item.tone}
          icon={item.icon}
          text={displayText}
          code={item.code}
          action={item.action?.label}
          dismissLabel={closeLabel}
          onPointerEnter={() => setToastHoverPaused(item.id, true)}
          onPointerLeave={() => setToastHoverPaused(item.id, false)}
          onDismiss={() => dismissToast(item.id)}
          onAction={
            item.action
              ? () => {
                  const run = item.action!.run
                  dismissToast(item.id)
                  void Promise.resolve().then(run).catch((e) => toastError(e))
                }
              : undefined
          }
        />
        )
      })}
    </section>
  )
}
