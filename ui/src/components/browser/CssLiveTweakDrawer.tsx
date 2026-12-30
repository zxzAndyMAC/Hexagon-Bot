// ADE-CORE-P2 Wave P2-B: Pure-CDP Inline CSS Live Tweak Drawer.
// Shows compact `before -> after` diff entries, single-property & full Revert, stale-epoch warning,
// and safe CSS property/value validation (no `url(javascript:...)`, `expression(...)`, `@import`).
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle, Paintbrush, RotateCcw } from 'lucide-react'
import type { SessionId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  ALLOWED_CSS_PROPERTIES,
  EMPTY_CSS_DIFF_ENTRIES,
  EMPTY_PICKED_ELEMENTS,
  isSafeCssValue,
  type AllowedCssProperty,
} from '@/stores/visualOverlaySlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ExpandableIconButton } from '@/components/ui/expandable-icon-button'
import { Input } from '@/components/ui/input'
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select'

export function CssLiveTweakDrawer({ sessionId }: { sessionId: SessionId | null }) {
  const { t } = useTranslation()
  const visualDocumentEpoch = useAppStore((s) => s.visualDocumentEpoch)
  const pickedElements = useAppStore((s) => s.pickedElements ?? EMPTY_PICKED_ELEMENTS)
  const cssDiffPatch = useAppStore((s) => s.cssDiffPatch)
  const cssStaleEpochWarning = useAppStore((s) => s.cssStaleEpochWarning)
  const visualBusy = useAppStore((s) => s.visualBusy)
  const previewBrowserCssEdits = useAppStore((s) => s.previewBrowserCssEdits)
  const revertBrowserCssEdits = useAppStore((s) => s.revertBrowserCssEdits)

  const [selectedRefIdx, setSelectedRefIdx] = useState<number>(1)
  const [property, setProperty] = useState<AllowedCssProperty>('background-color')
  const [valueDraft, setValueDraft] = useState('#2563eb')
  const [validationError, setValidationError] = useState<string | null>(null)

  const entries = cssDiffPatch?.entries ?? EMPTY_CSS_DIFF_ENTRIES
  const clampedRef =
    pickedElements.length > 0 ? Math.min(selectedRefIdx, pickedElements.length) : 1
  const activeElement = pickedElements[clampedRef - 1] ?? null

  const handleApply = async () => {
    if (!sessionId || visualDocumentEpoch === null || !activeElement) return
    if (!isSafeCssValue(valueDraft)) {
      setValidationError(t('p2b.cssUnsafeValue'))
      return
    }
    setValidationError(null)
    await previewBrowserCssEdits(sessionId, visualDocumentEpoch, [
      {
        ref_index: clampedRef,
        selector: activeElement.css_selector,
        style_sheet_id: activeElement.style_sheet_id ?? null,
        property,
        value: valueDraft.trim(),
      },
    ])
  }

  const handleRevertAll = async () => {
    if (!sessionId || visualDocumentEpoch === null) return
    await revertBrowserCssEdits(sessionId, visualDocumentEpoch, { kind: 'all' })
  }

  return (
    <section
      data-slot="css-live-tweak-drawer"
      aria-label={t('p2b.cssDrawerTitle')}
      className="@container flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <Paintbrush className="size-3.5 text-ink-2" />
          <h4 className="text-[13px] font-semibold text-ink">{t('p2b.cssDrawerTitle')}</h4>
        </div>
        {entries.length > 0 && (
          <ExpandableIconButton
            size="xs"
            variant="ghost"
            label={t('p2b.cssRevertAll')}
            icon={<RotateCcw className="size-[13px]" />}
            disabled={!sessionId || visualDocumentEpoch === null || visualBusy}
            data-css-revert-all-btn
            onClick={() => void handleRevertAll()}
          />
        )}
      </div>

      {cssStaleEpochWarning && (
        <div
          role="alert"
          data-css-stale-epoch-warning
          className="flex items-center gap-1.5 rounded-[var(--r-sm)] bg-orange-tint px-2.5 py-1.5 text-[11.5px] text-orange-ink"
        >
          <AlertTriangle className="size-3.5 shrink-0" />
          <span>{t('p2b.cssStaleEpochWarning')}</span>
        </div>
      )}

      <div className="grid grid-cols-2 gap-2 @[600px]:grid-cols-[minmax(0,1fr)_minmax(0,1fr)_minmax(0,1.4fr)]">
        <Select
          value={String(clampedRef)}
          onValueChange={(v) => setSelectedRefIdx(Number(v) || 1)}
          disabled={pickedElements.length === 0}
        >
          <SelectTrigger aria-label={t('p2b.cssTargetElement')} data-css-element-select className="w-full min-w-0">
            <SelectValue placeholder={t('p2b.cssNoElementPicked')} />
          </SelectTrigger>
          <SelectContent>
            {pickedElements.map((el, idx) => (
              <SelectItem key={`ref-${idx}`} value={String(idx + 1)}>
                #{idx + 1} {el.css_selector}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>

        <Select
          value={property}
          onValueChange={(v) => setProperty(v as AllowedCssProperty)}
        >
          <SelectTrigger aria-label={t('p2b.cssPropertyLabel')} data-css-property-select className="w-full min-w-0">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {ALLOWED_CSS_PROPERTIES.map((prop) => (
              <SelectItem key={prop} value={prop}>
                {prop}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>

        <div className="col-span-2 flex min-w-0 items-center gap-1.5 @[600px]:col-span-1">
          <Input
            value={valueDraft}
            onChange={(e) => {
              setValueDraft(e.target.value)
              setValidationError(null)
            }}
            placeholder={t('p2b.cssValuePlaceholder')}
            aria-label={t('p2b.cssValuePlaceholder')}
            data-css-value-input
            className="h-[34px] min-w-0 flex-1 font-mono text-[12px]"
          />
          <Button
            size="sm"
            variant="primary"
            loading={visualBusy}
            disabled={!sessionId || !activeElement || visualDocumentEpoch === null}
            data-css-apply-btn
            className="shrink-0"
            onClick={() => void handleApply()}
          >
            {t('p2b.cssApply')}
          </Button>
        </div>
      </div>

      {validationError && (
        <p role="alert" data-css-validation-error className="text-[11.5px] text-red-ink">
          {validationError}
        </p>
      )}

      {entries.length > 0 && (
        <div className="flex flex-col gap-1.5" data-css-diff-list>
          {entries.map((entry) => (
            <div
              key={`${entry.ref_index}-${entry.property}`}
              data-css-diff-row={`${entry.ref_index}:${entry.property}`}
              className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-1.5 text-[11.5px]"
            >
              <div className="flex min-w-0 flex-wrap items-center gap-1.5 font-mono">
                <Badge variant="info" shape="sq">
                  #{entry.ref_index}
                </Badge>
                <span className="font-medium text-ink">{entry.property}:</span>
                <span className="text-ink-3 line-through">{entry.before}</span>
                <span aria-hidden="true" className="text-ink-3">→</span>
                <span className="font-medium text-green-ink">{entry.after}</span>
              </div>
              <ExpandableIconButton
                size="xs"
                variant="ghost"
                label={t('p2b.cssRevertOne')}
                icon={<RotateCcw className="size-[13px]" />}
                disabled={!sessionId || visualDocumentEpoch === null || visualBusy}
                data-css-revert-single={`${entry.ref_index}:${entry.property}`}
                onClick={() => {
                  if (sessionId && visualDocumentEpoch !== null) {
                    void revertBrowserCssEdits(sessionId, visualDocumentEpoch, {
                      kind: 'single',
                      ref_index: entry.ref_index,
                      property: entry.property,
                    })
                  }
                }}
              />
            </div>
          ))}
        </div>
      )}
    </section>
  )
}
