// V38-DELTA-UI-EPOCH: Minimal 3-lever context management policy card (0 native <select>, debounced slider commit).
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { EpochInheritMode, EpochPolicyAction } from '@hexagon/protocol-ts'
import { normalizeEpochPolicyCompat, serializeEpochPolicyForWire, type EpochRotationPolicyCompat } from '@/stores/sessionEpochSlice'
import { Switch } from '@/components/ui/switch'

const COMPACTION_PRESETS: Array<number | null> = [null, 2, 3, 5]
const THRESHOLD_PRESETS: Array<number | null> = [null, 60, 70, 80]
const TURN_PRESETS: Array<number | null> = [null, 20, 30, 50]
const ACTION_OPTIONS: Array<{ id: EpochPolicyAction; labelKey: string }> = [
  { id: 'remind', labelKey: 'contextSegment.policyActionRemind' },
  { id: 'auto_rotate', labelKey: 'contextSegment.policyActionAuto' },
  { id: 'manual_only', labelKey: 'contextSegment.policyActionManual' },
]
const INHERIT_OPTIONS: Array<{ id: EpochInheritMode; labelKey: string }> = [
  { id: 'handoff_capsule', labelKey: 'contextSegment.modeHandoff' },
  { id: 'memory_only', labelKey: 'contextSegment.modeMemory' },
  { id: 'clean_slate', labelKey: 'contextSegment.modeClean' },
]

export interface EpochPolicyCardProps {
  policy: EpochRotationPolicyCompat; mode: 'global' | 'room'; hasRoomOverride?: boolean; saving?: boolean
  onSave: (next: EpochRotationPolicyCompat) => Promise<boolean> | void
  onRestoreGlobalDefault?: () => Promise<boolean> | void
}

export function EpochPolicyCard({ policy, mode, hasRoomOverride = false, saving = false, onSave, onRestoreGlobalDefault }: EpochPolicyCardProps) {
  const { t } = useTranslation()
  const cur = normalizeEpochPolicyCompat(policy)
  const [compactionDraft, setCompactionDraft] = useState<{ base: number | null; val: number } | null>(null)
  const [thresholdDraft, setThresholdDraft] = useState<{ base: number | null; val: number } | null>(null)

  const displayCompaction = compactionDraft && compactionDraft.base === cur.compaction_limit ? compactionDraft.val : cur.compaction_limit
  const displayThreshold = thresholdDraft && thresholdDraft.base === cur.threshold_pct ? thresholdDraft.val : cur.threshold_pct

  const commit = (patch: Partial<EpochRotationPolicyCompat>) => { void onSave(serializeEpochPolicyForWire({ ...cur, ...patch })) }
  const commitCompactionDraft = () => {
    if (!compactionDraft) return
    const next = compactionDraft.val
    setCompactionDraft(null)
    if (next !== cur.compaction_limit) commit({ compaction_limit: next })
  }
  const commitThresholdDraft = () => {
    if (!thresholdDraft) return
    const next = thresholdDraft.val
    setThresholdDraft(null)
    if (next !== cur.threshold_pct) commit({ threshold_pct: next })
  }

  const pillCls = (active: boolean) =>
    ['hx-focus min-w-0 flex-1 cursor-pointer truncate rounded-[6px] px-2 py-1 text-[11.5px] transition-colors disabled:opacity-45',
      active ? 'bg-surface font-medium text-ink shadow-[var(--shadow-xs)] ring-1 ring-line-strong' : 'text-ink-2 hover:text-ink'].join(' ')

  return (
    <div data-slot="epoch-policy-card" data-policy-mode={mode} className="flex min-w-0 flex-col gap-3">
      {mode === 'room' && (
        <div data-slot="epoch-policy-room-status" className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-1.5 text-[11.5px] ring-1 ring-line-soft">
          <span className="min-w-0 truncate text-ink-2">{hasRoomOverride ? t('contextSegment.policyRoomCustom') : t('contextSegment.policyUsingGlobal')}</span>
          {hasRoomOverride && onRestoreGlobalDefault && (
            <button type="button" data-policy-restore-global-btn disabled={saving} onClick={() => void onRestoreGlobalDefault()} className="hx-focus shrink-0 cursor-pointer text-[11px] font-medium text-accent-ink hover:underline disabled:opacity-45">
              {t('contextSegment.policyRestoreGlobal')}
            </button>
          )}
        </div>
      )}

      {/* Lever 1: Trigger timing (compaction count primary default >= 3, usage %, turn limit, milestone) */}
      <div className="flex flex-col gap-2">
        <div className="text-[12px] font-semibold text-ink">{t('contextSegment.policyLeverTrigger')}</div>

        <div className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2 ring-1 ring-line-soft">
          <div className="flex items-center justify-between gap-2 text-[11.5px]">
            <span className="min-w-0 truncate text-ink-2">{t('contextSegment.policyCompactionLabel')}</span>
            <span className="shrink-0 font-mono text-[11px] font-medium text-ink tabular-nums" data-policy-compaction-value>
              {displayCompaction == null ? t('contextSegment.policyOff') : t('contextSegment.policyCompactionCount', { count: displayCompaction })}
            </span>
          </div>
          <div role="group" aria-label={t('contextSegment.policyCompactionLabel')} className="flex items-center gap-1 rounded-[7px] bg-canvas p-0.5">
            {COMPACTION_PRESETS.map((val) => (
              <button key={String(val)} type="button" aria-pressed={displayCompaction === val} data-policy-compaction-pill={val == null ? 'off' : String(val)} disabled={saving} onClick={() => { setCompactionDraft(null); commit({ compaction_limit: val }) }} className={pillCls(displayCompaction === val)}>
                {val == null ? t('contextSegment.policyOff') : t('contextSegment.policyCompactionCount', { count: val })}
              </button>
            ))}
          </div>
          {displayCompaction != null && (
            <input type="range" min={1} max={20} step={1} value={displayCompaction} disabled={saving} aria-label={t('contextSegment.policyCompactionSliderAria')} data-policy-compaction-slider onChange={(e) => setCompactionDraft({ base: cur.compaction_limit ?? null, val: Number(e.target.value) })} onPointerUp={commitCompactionDraft} onTouchEnd={commitCompactionDraft} onKeyUp={commitCompactionDraft} onBlur={commitCompactionDraft} className="w-full accent-[var(--accent-strong)]" />
          )}
        </div>

        <div className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2 ring-1 ring-line-soft">
          <div className="flex items-center justify-between gap-2 text-[11.5px]">
            <span className="min-w-0 truncate text-ink-2">{t('contextSegment.policyThresholdLabel')}</span>
            <span className="shrink-0 font-mono text-[11px] font-medium text-ink tabular-nums" data-policy-threshold-value>
              {displayThreshold == null ? t('contextSegment.policyOff') : `${displayThreshold}%`}
            </span>
          </div>
          <div role="group" aria-label={t('contextSegment.policyThresholdLabel')} className="flex items-center gap-1 rounded-[7px] bg-canvas p-0.5">
            {THRESHOLD_PRESETS.map((val) => (
              <button key={String(val)} type="button" aria-pressed={displayThreshold === val} data-policy-threshold-pill={val == null ? 'off' : String(val)} disabled={saving} onClick={() => { setThresholdDraft(null); commit({ threshold_pct: val }) }} className={pillCls(displayThreshold === val)}>
                {val == null ? t('contextSegment.policyOff') : `${val}%`}
              </button>
            ))}
          </div>
          {displayThreshold != null && (
            <input type="range" min={50} max={90} step={5} value={displayThreshold} disabled={saving} aria-label={t('contextSegment.policyThresholdSliderAria')} data-policy-threshold-slider onChange={(e) => setThresholdDraft({ base: cur.threshold_pct ?? null, val: Number(e.target.value) })} onPointerUp={commitThresholdDraft} onTouchEnd={commitThresholdDraft} onKeyUp={commitThresholdDraft} onBlur={commitThresholdDraft} className="w-full accent-[var(--accent-strong)]" />
          )}
        </div>

        <div className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2 ring-1 ring-line-soft">
          <span className="text-[11.5px] text-ink-2">{t('contextSegment.policyTurnsLabel')}</span>
          <div role="group" aria-label={t('contextSegment.policyTurnsLabel')} className="flex items-center gap-1 rounded-[7px] bg-canvas p-0.5">
            {TURN_PRESETS.map((val) => (
              <button key={String(val)} type="button" aria-pressed={cur.turn_limit === val} data-policy-turn-pill={val == null ? 'off' : String(val)} disabled={saving} onClick={() => commit({ turn_limit: val })} className={pillCls(cur.turn_limit === val)}>
                {val == null ? t('contextSegment.policyOff') : t('contextSegment.policyTurnsCount', { count: val })}
              </button>
            ))}
          </div>
        </div>

        <label className="flex min-h-[38px] items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-1.5 text-[11.5px] text-ink ring-1 ring-line-soft">
          <span className="min-w-0 flex-1 leading-snug text-ink-2">{t('contextSegment.policyMilestoneLabel')}</span>
          <Switch checked={cur.milestone_remind ?? true} disabled={saving} aria-label={t('contextSegment.policyMilestoneLabel')} data-policy-milestone-switch onCheckedChange={(checked) => commit({ milestone_remind: checked })} />
        </label>
      </div>

      {/* Lever 2: Action when triggered */}
      <div className="flex flex-col gap-1.5">
        <div className="text-[12px] font-semibold text-ink">{t('contextSegment.policyLeverAction')}</div>
        <div role="group" aria-label={t('contextSegment.policyLeverAction')} className="flex items-center gap-1 rounded-[7px] bg-inset p-0.5 ring-1 ring-line-soft">
          {ACTION_OPTIONS.map((opt) => (
            <button key={opt.id} type="button" aria-pressed={cur.action === opt.id} data-policy-action-pill={opt.id} disabled={saving} onClick={() => commit({ action: opt.id })} className={pillCls(cur.action === opt.id)}>
              {t(opt.labelKey)}
            </button>
          ))}
        </div>
        <p className="min-h-[28px] text-[11px] leading-snug text-ink-3" data-policy-action-hint>
          {cur.action === 'auto_rotate' ? t('contextSegment.policyActionAutoHint') : cur.action === 'manual_only' ? t('contextSegment.policyActionManualHint') : t('contextSegment.policyActionRemindHint')}
        </p>
      </div>

      {/* Lever 3: Default inheritance */}
      <div className="flex flex-col gap-1.5">
        <div className="text-[12px] font-semibold text-ink">{t('contextSegment.policyLeverInherit')}</div>
        <div role="group" aria-label={t('contextSegment.policyLeverInherit')} className="flex items-center gap-1 rounded-[7px] bg-inset p-0.5 ring-1 ring-line-soft">
          {INHERIT_OPTIONS.map((opt) => (
            <button key={opt.id} type="button" aria-pressed={cur.default_inherit_mode === opt.id} data-policy-inherit-pill={opt.id} disabled={saving} onClick={() => commit({ default_inherit_mode: opt.id })} className={pillCls(cur.default_inherit_mode === opt.id)}>
              {t(opt.labelKey)}
            </button>
          ))}
        </div>
      </div>
    </div>
  )
}
