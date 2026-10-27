// D1a 拖入提示层（components D1a，ADR 0103，2026-10-26 负责人裁决）。
// 外部文件 / 文件夹拖到对话主区上方时盖层；松开后把绝对路径交给 Composer 分流（addComposerPaths）。
// 走宿主 onDragDropEvent：Tauri 默认接管系统拖放，HTML5 drop 拿不到路径，也拿不到文件夹。
// 坐标是物理像素，除以 devicePixelRatio 后再与主区矩形比对；画布、侧栏、设置不是落点。
// 文件树内部拖动不经宿主（不带系统路径），仍走输入条原有高亮。
import { useEffect, useState, type RefObject } from 'react'
import { useTranslation } from 'react-i18next'
import { isTauri } from '../api'
import { addComposerPaths } from '../composerFill'
import { useUiStore } from '../store'
import { Icon } from './Icon'

type Pos = { x: number; y: number }

/** 物理像素坐标是否落在区域内（导出给测试）。 */
export function hitsZone(zone: Element | null, pos: Pos, ratio: number): boolean {
  if (!zone) return false
  const r = zone.getBoundingClientRect()
  if (r.width === 0 || r.height === 0) return false
  const x = pos.x / ratio
  const y = pos.y / ratio
  return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

export function DropOverlay({ zone }: { zone: RefObject<HTMLElement | null> }) {
  const { t } = useTranslation()
  const [over, setOver] = useState(false)

  useEffect(() => {
    if (!isTauri) return
    let carrying = false
    let unlisten: (() => void) | undefined
    let disposed = false
    const inZone = (pos: Pos) =>
      useUiStore.getState().modalScope === 'workbench' && hitsZone(zone.current, pos, window.devicePixelRatio || 1)
    void import('@tauri-apps/api/webview').then(({ getCurrentWebview }) =>
      getCurrentWebview().onDragDropEvent(({ payload }) => {
        if (payload.type === 'enter') {
          carrying = payload.paths.length > 0
          setOver(carrying && inZone(payload.position))
        } else if (payload.type === 'over') {
          setOver(carrying && inZone(payload.position))
        } else if (payload.type === 'drop') {
          setOver(false)
          carrying = false
          if (payload.paths.length > 0 && inZone(payload.position)) addComposerPaths(payload.paths)
        } else {
          carrying = false
          setOver(false)
        }
      })).then((fn) => { if (disposed) fn(); else unlisten = fn })
    return () => { disposed = true; unlisten?.() }
  }, [zone])

  if (!over) return null
  return (
    <div data-drop-overlay aria-hidden
      className="pointer-events-none absolute inset-3 z-10 grid place-items-center rounded-[18px] bg-accent-tint shadow-[inset_0_0_0_1px_var(--accent)]">
      <div className="flex flex-col items-center gap-1.5 text-center">
        <Icon name="clip" size={20} className="text-accent-ink" />
        <div className="text-[14px] font-medium text-accent-ink">{t('composer.dropHint')}</div>
        <div className="text-[12px] text-ink-2">{t('composer.dropSub')}</div>
      </div>
    </div>
  )
}
